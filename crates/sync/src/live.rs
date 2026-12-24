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
    local: RwLock<PeerActivity>,
    peers: RwLock<HashMap<PeerId, PeerActivity>>,
    inbox: Mutex<VecDeque<IncomingEdit>>,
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
            .clone()
    }

    pub async fn set_activity(&self, activity: PeerActivity) {
        {
            let mut local = self.live.local.write().unwrap_or_else(|e| e.into_inner());
            if *local == activity {
                return;
            }
            *local = activity.clone();
        }
        let peers: Vec<Connection> = self
            .peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter_map(|list| list.last().cloned())
            .collect();
        for conn in peers {
            let _ = send_tagged_json(&conn, channel::ACTIVITY, &activity).await;
        }
    }

    /// Connected peers currently working in `project` (viewing it or editing a file in it).
    pub fn project_peers(&self, project: &str) -> Vec<PeerId> {
        let map = self.live.peers.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter_map(|(&peer, act)| {
                let in_proj = act
                    .project
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(project));
                let in_file = act
                    .open_file
                    .as_ref()
                    .is_some_and(|(p, _)| p.eq_ignore_ascii_case(project));
                (in_proj || in_file).then_some(peer)
            })
            .collect()
    }

    /// Connected peers who currently have `(project, path)` open in their live editor.
    pub fn file_peers(&self, project: &str, path: &str) -> Vec<PeerId> {
        let map = self.live.peers.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter_map(|(&peer, act)| {
                act.open_file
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
        let activity = self.changes.local_activity();
        if activity.project.is_some() || activity.open_file.is_some() {
            let _ = send_tagged_json(c, channel::ACTIVITY, &activity).await;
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
                    if let Ok(activity) = serde_json::from_slice::<PeerActivity>(&buf) {
                        let changed = {
                            let mut peers = self
                                .changes
                                .live
                                .peers
                                .write()
                                .unwrap_or_else(|e| e.into_inner());
                            if peers.get(&peer) == Some(&activity) {
                                false
                            } else {
                                peers.insert(peer, activity);
                                true
                            }
                        };
                        if changed {
                            (self.received)(Update::Presence);
                        }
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
