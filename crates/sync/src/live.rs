use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, RwLock},
};

const MAX_LIVE_FRAME: usize = MAX_DOCUMENT_BYTES * 2;
const MAX_INBOX: usize = 256;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerActivity {
    pub project: Option<String>,
    pub open_file: Option<(String, String)>,
}

/// An activity as sent. Each one travels on its own stream and streams overtake
/// each other, so the count tells the receiver which is newest. Peers from
/// before it existed send none, which reads as 0.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ActivityFrame {
    #[serde(flatten)]
    activity: PeerActivity,
    #[serde(default)]
    revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveEdit {
    pub project: String,
    pub path: String,
    pub revision: u64,
    pub base_hash: [u8; 32],
    pub message: SessionMessage,
}

#[derive(Debug, Clone)]
pub struct IncomingEdit {
    pub peer: PeerId,
    pub edit: LiveEdit,
}

#[derive(Default)]
pub(super) struct LiveState {
    local: RwLock<ActivityFrame>,
    peers: RwLock<HashMap<PeerId, ActivityFrame>>,
    inbox: Mutex<VecDeque<IncomingEdit>>,
}

impl LiveState {
    /// Keeps what `peer` sent unless something newer arrived first. Returns
    /// whether it changed what the peer is doing.
    fn receive(&self, peer: PeerId, frame: ActivityFrame) -> bool {
        let mut peers = self.peers.write().unwrap_or_else(|e| e.into_inner());
        let known = peers.entry(peer).or_default();
        if frame.revision != 0 && frame.revision < known.revision {
            return false;
        }
        let changed = known.activity != frame.activity;
        *known = frame;
        changed
    }
}

pub(super) type SharedLive = Arc<LiveState>;

async fn send_tagged_json<T: Serialize>(conn: &Connection, tag: u8, value: &T) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    ensure!(body.len() <= MAX_FRAME, "Live frame exceeds 4 MiB");
    channel::open_tagged(conn, tag, &body, MAX_FRAME).await
}

async fn send_edit(conn: &Connection, edit: &LiveEdit) -> Result<()> {
    let body = postcard::to_allocvec(edit)?;
    ensure!(body.len() <= MAX_LIVE_FRAME, "Live operation too large");
    channel::open_tagged(conn, channel::LIVE_EDIT, &body, MAX_LIVE_FRAME).await
}

impl Changes {
    pub fn local_activity(&self) -> PeerActivity {
        self.live
            .local
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .activity
            .clone()
    }

    /// Whether this is already the local activity, without building one to ask.
    pub fn is_activity(&self, project: Option<&str>, open_file: Option<(&str, &str)>) -> bool {
        let local = self.live.local.read().unwrap_or_else(|e| e.into_inner());
        let file = local.activity.open_file.as_ref();
        local.activity.project.as_deref() == project
            && file.map(|(project, path)| (project.as_str(), path.as_str())) == open_file
    }

    /// Takes effect in the order of the calls; the returned future only tells the peers.
    pub fn set_activity(&self, activity: PeerActivity) -> impl Future<Output = ()> + Send + use<> {
        let frame = {
            let mut local = self.live.local.write().unwrap_or_else(|e| e.into_inner());
            (local.activity != activity).then(|| {
                *local = ActivityFrame {
                    activity,
                    revision: local.revision + 1,
                };
                local.clone()
            })
        };
        let changes = self.clone();
        async move {
            if let Some(frame) = frame {
                changes.send_activity(&frame).await;
            }
        }
    }

    async fn send_activity(&self, frame: &ActivityFrame) {
        let peers: Vec<Connection> = self
            .peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter_map(|list| list.last().cloned())
            .collect();
        // Send concurrently so one stalled peer cannot delay the rest.
        crate::wire::join_all(
            peers
                .iter()
                .map(|conn| send_tagged_json(conn, channel::ACTIVITY, frame))
                .collect(),
        )
        .await;
    }

    /// Connected peers currently in `project`. A file they merely left open in
    /// the background does not count, see [`Self::file_peers`].
    pub fn project_peers(&self, project: &str) -> Vec<PeerId> {
        let map = self.live.peers.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter_map(|(&peer, frame)| {
                frame
                    .activity
                    .project
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(project))
                    .then_some(peer)
            })
            .collect()
    }

    /// Connected peers who currently have `(project, path)` open in their live editor.
    pub fn file_peers(&self, project: &str, path: &str) -> Vec<PeerId> {
        let map = self.live.peers.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter_map(|(&peer, frame)| {
                frame
                    .activity
                    .open_file
                    .as_ref()
                    .is_some_and(|(p, f)| p.eq_ignore_ascii_case(project) && f == path)
                    .then_some(peer)
            })
            .collect()
    }

    /// Sends a live editor edit ONLY to peers who currently have that exact file open.
    /// Peers without the file open receive nothing here (they sync lazily).
    pub async fn send_live_edit(&self, edit: &LiveEdit) -> usize {
        let targets = self.file_peers(&edit.project, &edit.path);
        if targets.is_empty() {
            return 0;
        }
        let conns: Vec<Connection> = {
            let map = self
                .peers
                .connections
                .read()
                .unwrap_or_else(|e| e.into_inner());
            targets
                .iter()
                .filter_map(|peer| map.get(peer)?.last().cloned())
                .collect()
        };
        // Send concurrently so one stalled peer cannot delay the rest.
        let results =
            crate::wire::join_all(conns.iter().map(|conn| send_edit(conn, edit)).collect()).await;
        results.iter().filter(|r| r.is_ok()).count()
    }

    pub async fn send_live_edit_to(&self, peer: PeerId, edit: &LiveEdit) -> bool {
        if !self.file_peers(&edit.project, &edit.path).contains(&peer) {
            return false;
        }
        let conn = self
            .peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&peer)
            .and_then(|v| v.last().cloned());
        let Some(conn) = conn else { return false };
        send_edit(&conn, edit).await.is_ok()
    }

    pub fn drain_live_edits(&self) -> Vec<IncomingEdit> {
        self.live
            .inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    pub(super) fn clear_activity(&self, peer: PeerId) {
        self.live
            .peers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&peer);
    }
}

impl Node {
    pub(super) async fn send_initial_activity(&self, c: &Connection) {
        let frame = self
            .changes
            .live
            .local
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if frame.revision > 0 {
            let _ = send_tagged_json(c, channel::ACTIVITY, &frame).await;
        }
    }

    pub(super) async fn receive_uni(self: &Arc<Self>, c: &Connection, peer: PeerId) -> Result<()> {
        loop {
            let mut recv = c.accept_uni().await?;
            let mut tag = [0u8; 1];
            if recv.read_exact(&mut tag).await.is_err() {
                continue;
            }
            if self
                .gov
                .ledger
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .state()
                .member_by_peer(peer)
                .is_none()
            {
                continue;
            }
            match tag[0] {
                channel::TYPING => {
                    self.handle_typing_stream(&mut recv, peer).await;
                }
                channel::ACTIVITY => {
                    let Some(buf) = crate::wire::read_frame(&mut recv, 64 * 1024).await.ok() else {
                        continue;
                    };
                    if let Ok(frame) = serde_json::from_slice::<ActivityFrame>(&buf)
                        && self.changes.live.receive(peer, frame)
                    {
                        (self.received)(Update::Presence);
                    }
                }
                channel::LIVE_EDIT => {
                    let Some(buf) = crate::wire::read_frame(&mut recv, MAX_LIVE_FRAME)
                        .await
                        .ok()
                    else {
                        continue;
                    };
                    let edit: Option<LiveEdit> = postcard::from_bytes(&buf).ok();
                    if let Some(edit) = edit
                        && self
                            .changes
                            .local_activity()
                            .open_file
                            .is_some_and(|(project, path)| {
                                project.eq_ignore_ascii_case(&edit.project) && path == edit.path
                            })
                    {
                        let mut inbox = self
                            .changes
                            .live
                            .inbox
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if inbox.len() >= MAX_INBOX {
                            inbox.pop_front();
                        }
                        inbox.push_back(IncomingEdit { peer, edit });
                        drop(inbox);
                        (self.received)(Update::LiveEdit);
                    }
                }
                channel::VOICE => {
                    let Some(buf) = crate::wire::read_frame(&mut recv, 64 * 1024).await.ok() else {
                        continue;
                    };
                    if let Ok(control) = postcard::from_bytes::<VoiceControl>(&buf) {
                        self.changes.push_voice_control(peer, control);
                        (self.received)(Update::Voice);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(project: &str, revision: u64) -> ActivityFrame {
        ActivityFrame {
            activity: PeerActivity {
                project: Some(project.into()),
                open_file: None,
            },
            revision,
        }
    }

    #[test]
    fn an_overtaken_activity_never_replaces_a_newer_one() {
        let live = LiveState::default();
        let peer = PeerId::generate();
        let project = || live.peers.read().unwrap()[&peer].activity.project.clone();
        assert!(live.receive(peer, frame("New", 2)));
        assert!(!live.receive(peer, frame("Old", 1)));
        assert_eq!(project().as_deref(), Some("New"));
        assert!(!live.receive(peer, frame("New", 3)));
        // Peers without revisions are taken at their word.
        let old: ActivityFrame =
            serde_json::from_str(r#"{"project":"Legacy","open_file":null}"#).unwrap();
        assert!(live.receive(peer, old));
        assert_eq!(project().as_deref(), Some("Legacy"));
    }

    #[test]
    fn a_file_left_open_does_not_put_a_peer_in_its_project() {
        let changes = Changes::default();
        let peer = PeerId::generate();
        let mut frame = frame("Shown", 1);
        frame.activity.open_file = Some(("Hidden".into(), "main.rs".into()));
        changes.live.receive(peer, frame);
        assert_eq!(changes.project_peers("shown"), [peer]);
        assert!(changes.project_peers("Hidden").is_empty());
        assert_eq!(changes.file_peers("Hidden", "main.rs"), [peer]);
    }

    #[test]
    fn activity_applies_in_call_order_even_if_never_sent() {
        let changes = Changes::default();
        let set = |name: &str| changes.set_activity(frame(name, 0).activity);
        let (first, second) = (set("A"), set("B"));
        drop((second, first));
        assert!(changes.is_activity(Some("B"), None));
        assert!(!changes.is_activity(Some("A"), None));
    }
}
