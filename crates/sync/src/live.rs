use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, RwLock},
};

pub(super) const TAG_TYPING: u8 = 1;
pub(super) const TAG_ACTIVITY: u8 = 2;
pub(super) const TAG_LIVE_EDIT: u8 = 3;
const TAG_SHARED: u8 = 5;
const MAX_LIVE_FRAME: usize = MAX_DOCUMENT_BYTES * 2;
const MAX_INBOX: usize = 256;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerActivity {
    pub project: Option<String>,
    pub open_file: Option<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum EditPayload {
    Delta {
        start: usize,
        end: usize,
        insert: String,
    },
    Snapshot(String),
    Shared(SessionMessage),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveEdit {
    pub project: String,
    pub path: String,
    pub revision: u64,
    pub base_hash: [u8; 32],
    pub payload: EditPayload,
}

#[derive(Debug, Clone)]
pub struct IncomingEdit {
    pub peer: PeerId,
    pub edit: LiveEdit,
}

/// Computes a minimal UTF-8 char-boundary delta between `old` and `new` in O(n) time.
pub fn compute_edit(old: &str, new: &str) -> EditPayload {
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());
    let mut prefix = 0;
    while prefix < min_len && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let mut old_end = old_bytes.len();
    let mut new_end = new_bytes.len();
    while old_end > prefix && new_end > prefix && old_bytes[old_end - 1] == new_bytes[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    while old_end < old.len() && !old.is_char_boundary(old_end) {
        old_end += 1;
    }
    while new_end < new.len() && !new.is_char_boundary(new_end) {
        new_end += 1;
    }
    if new_end < prefix {
        return EditPayload::Snapshot(new.to_owned());
    }
    EditPayload::Delta {
        start: prefix,
        end: old_end.max(prefix),
        insert: new[prefix..new_end].to_owned(),
    }
}

/// Applies a received `LiveEdit` safely to `current`. Returns `None` if a delta's
/// `base_hash` does not match `current` (e.g., missed packet or divergence).
pub fn apply_edit(current: &str, edit: &LiveEdit) -> Option<String> {
    match &edit.payload {
        EditPayload::Shared(_) => None,
        EditPayload::Snapshot(full) => {
            (*blake3::hash(current.as_bytes()).as_bytes() == edit.base_hash).then(|| full.clone())
        }
        EditPayload::Delta { start, end, insert } => {
            if *blake3::hash(current.as_bytes()).as_bytes() != edit.base_hash {
                return None;
            }
            if *start > *end
                || *end > current.len()
                || !current.is_char_boundary(*start)
                || !current.is_char_boundary(*end)
            {
                return None;
            }
            let mut out = String::with_capacity(current.len() - (*end - *start) + insert.len());
            out.push_str(&current[..*start]);
            out.push_str(insert);
            out.push_str(&current[*end..]);
            Some(out)
        }
    }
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
    send_frame(conn, tag, &body).await
}

async fn send_edit(conn: &Connection, edit: &LiveEdit) -> Result<()> {
    if matches!(edit.payload, EditPayload::Shared(_)) {
        let body = postcard::to_allocvec(edit)?;
        ensure!(body.len() <= MAX_LIVE_FRAME, "Live operation too large");
        send_frame(conn, TAG_SHARED, &body).await
    } else {
        send_tagged_json(conn, TAG_LIVE_EDIT, edit).await
    }
}

pub(super) async fn send_frame(conn: &Connection, tag: u8, body: &[u8]) -> Result<()> {
    let mut send = conn.open_uni().await?;
    send.write_all(&[tag]).await?;
    send.write_all(&(body.len() as u32).to_be_bytes()).await?;
    send.write_all(body).await?;
    send.finish()?;
    Ok(())
}

impl Changes {
    pub fn local_activity(&self) -> PeerActivity {
        self.live.local.read().unwrap().clone()
    }

    pub async fn set_activity(&self, activity: PeerActivity) {
        *self.live.local.write().unwrap() = activity.clone();
        self.peers.mesh.presence.changed();
        self.peers.schedule.notify(usize::MAX);
        let peers: Vec<Connection> = self
            .peers
            .connections
            .read()
            .unwrap()
            .values()
            .filter_map(|list| list.last().cloned())
            .collect();
        for conn in peers {
            let _ = send_tagged_json(&conn, TAG_ACTIVITY, &activity).await;
        }
    }

    /// Connected peers currently working in `project` (viewing it or editing a file in it).
    pub fn project_peers(&self, project: &str) -> Vec<PeerId> {
        let map = self.live.peers.read().unwrap();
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
        let map = self.live.peers.read().unwrap();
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
            let map = self.peers.connections.read().unwrap();
            targets
                .iter()
                .filter_map(|peer| map.get(peer)?.last().cloned())
                .collect()
        };
        let mut sent = 0;
        for conn in conns {
            if send_edit(&conn, edit).await.is_ok() {
                sent += 1;
            }
        }
        sent
    }

    pub async fn send_live_edit_to(&self, peer: PeerId, edit: &LiveEdit) -> bool {
        if !self.file_peers(&edit.project, &edit.path).contains(&peer) {
            return false;
        }
        let conn = self
            .peers
            .connections
            .read()
            .unwrap()
            .get(&peer)
            .and_then(|v| v.last().cloned());
        let Some(conn) = conn else { return false };
        send_edit(&conn, edit).await.is_ok()
    }

    pub fn drain_live_edits(&self) -> Vec<IncomingEdit> {
        self.live.inbox.lock().unwrap().drain(..).collect()
    }

    pub(super) fn clear_activity(&self, peer: PeerId) {
        self.live.peers.write().unwrap().remove(&peer);
    }
}

impl Node {
    pub(super) async fn send_initial_activity(&self, c: &Connection) {
        let activity = self.changes.local_activity();
        if activity.project.is_some() || activity.open_file.is_some() {
            let _ = send_tagged_json(c, TAG_ACTIVITY, &activity).await;
        }
    }

    pub(super) async fn receive_uni(self: &Arc<Self>, c: &Connection, peer: PeerId) -> Result<()> {
        loop {
            let mut recv = c.accept_uni().await?;
            let mut tag = [0u8; 1];
            if recv.read_exact(&mut tag).await.is_err() {
                continue;
            }
            match tag[0] {
                presence::TAG => {
                    if let Some(bytes) = read_framed(&mut recv, 512).await {
                        self.receive_presence(peer, bytes);
                    }
                }
                TAG_TYPING => {
                    self.handle_typing_stream(&mut recv, peer).await;
                }
                TAG_ACTIVITY => {
                    let Some(buf) = read_framed(&mut recv, 64 * 1024).await else {
                        continue;
                    };
                    if let Ok(activity) = serde_json::from_slice::<PeerActivity>(&buf) {
                        self.changes
                            .live
                            .peers
                            .write()
                            .unwrap()
                            .insert(peer, activity);
                        (self.received)(Update::Presence);
                    }
                }
                TAG_LIVE_EDIT | TAG_SHARED => {
                    let shared = tag[0] == TAG_SHARED;
                    let limit = if shared { MAX_LIVE_FRAME } else { MAX_FRAME };
                    let Some(buf) = read_framed(&mut recv, limit).await else {
                        continue;
                    };
                    let edit: Option<LiveEdit> = if shared {
                        postcard::from_bytes(&buf).ok()
                    } else {
                        serde_json::from_slice(&buf).ok()
                    };
                    if let Some(edit) = edit
                        && self
                            .changes
                            .local_activity()
                            .open_file
                            .is_some_and(|(project, path)| {
                                project.eq_ignore_ascii_case(&edit.project) && path == edit.path
                            })
                    {
                        let mut inbox = self.changes.live.inbox.lock().unwrap();
                        if inbox.len() >= MAX_INBOX {
                            inbox.pop_front();
                        }
                        inbox.push_back(IncomingEdit { peer, edit });
                        drop(inbox);
                        (self.received)(Update::LiveEdit);
                    }
                }
                _ => {}
            }
        }
    }
}

async fn read_framed(recv: &mut RecvStream, limit: usize) -> Option<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await.ok()?;
    let n = u32::from_be_bytes(len_buf) as usize;
    if n == 0 || n > limit {
        return None;
    }
    let mut buf = vec![0u8; n];
    recv.read_exact(&mut buf).await.ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_and_apply_utf8_deltas() {
        let old = "fn main() {\n    println!(\"hello 🌍\");\n}\n";
        let new = "fn main() {\n    println!(\"hello Duplex 🚀\");\n}\n";
        let payload = compute_edit(old, new);
        let edit = LiveEdit {
            project: "Core".into(),
            path: "src/main.rs".into(),
            revision: 1,
            base_hash: *blake3::hash(old.as_bytes()).as_bytes(),
            payload,
        };
        assert_eq!(apply_edit(old, &edit).as_deref(), Some(new));
        // Wrong base hash returns None instead of corrupting buffer
        assert_eq!(apply_edit("diverged", &edit), None);
    }
}
