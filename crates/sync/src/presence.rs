//! Short-lived authenticated hints. File contents and editor operations
//! always use a session with a source or collaborating device.
use super::*;
use duplex_core::ChannelId;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const TAG: u8 = 6;
const HEARTBEAT: u64 = 15_000;
const TTL: u64 = 45_000;
type Topic = [u8; 32];

pub(super) fn topic(activity: &PeerActivity) -> Option<Topic> {
    let (project, path) = activity.open_file.as_ref()?;
    let mut h = blake3::Hasher::new_derive_key("duplex/editor/topic/v1");
    h.update(project.to_ascii_lowercase().as_bytes());
    h.update(&[0]);
    h.update(path.as_bytes());
    Some(*h.finalize().as_bytes())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Serialize, Deserialize)]
pub(super) enum Signal {
    Alive(Option<Topic>),
    Typing([u8; 16], bool),
}

#[derive(Serialize, Deserialize)]
struct Notice {
    author: PublicKey,
    at: u64,
    signal: Signal,
}

#[derive(Default)]
struct Seen {
    last_alive: u64,
    last_typing: u64,
    topic: Option<Topic>,
    pin: Option<Pin>,
}

#[derive(Default)]
pub(super) struct Directory {
    seen: Mutex<HashMap<PeerId, Seen>>,
    sent: AtomicU64,
    last: AtomicU64,
}

impl Directory {
    pub fn changed(&self) {
        self.sent.store(0, Ordering::Relaxed);
    }
    pub fn editors(&self, file: Topic) -> Vec<Pin> {
        let t = now();
        self.seen
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.topic == Some(file) && t.saturating_sub(e.last_alive) < TTL)
            .filter_map(|e| e.pin)
            .collect()
    }
}

impl Changes {
    pub fn reachable_peers(&self) -> std::collections::HashSet<PeerId> {
        let mut peers: std::collections::HashSet<_> = self.online_peers().into_iter().collect();
        if let Some(node) = self.governance.node()
            && node.router.is_connected()
        {
            let t = now();
            let ledger = node.gov.ledger.read().unwrap();
            for (&peer, hint) in self.peers.mesh.presence.seen.lock().unwrap().iter() {
                if t.saturating_sub(hint.last_alive) < TTL
                    && ledger.state().member_by_peer(peer).is_some()
                {
                    peers.insert(peer);
                }
            }
        }
        peers
    }

    pub fn reachable(&self, peer: PeerId) -> bool {
        if self.online(peer) {
            return true;
        }
        let seen = self
            .peers
            .mesh
            .presence
            .seen
            .lock()
            .unwrap()
            .get(&peer)
            .is_some_and(|e| e.last_alive != 0 && now().saturating_sub(e.last_alive) < TTL);
        seen && self
            .governance
            .node()
            .is_some_and(|n| n.router.is_connected() && n.active_author(peer).is_some())
    }
}

fn digest(root: [u8; 32], data: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key("duplex/mesh/presence/v1");
    h.update(&root);
    h.update(data);
    *h.finalize().as_bytes()
}

impl Node {
    pub(super) fn sparse(&self) -> bool {
        self.gov
            .ledger
            .read()
            .unwrap()
            .state()
            .active_device_count()
            > mesh::FULL_MESH_LIMIT
    }

    pub(super) fn maintain_presence(&self) {
        let directory = &self.changes.peers.mesh.presence;
        let t = now();
        let expired = {
            let mut seen = directory.seen.lock().unwrap();
            let count = seen.len();
            seen.retain(|_, e| t.saturating_sub(e.last_alive.max(e.last_typing)) < TTL);
            count != seen.len()
        };
        if expired {
            (self.received)(Update::Presence);
        }
        if self.sparse() && t.saturating_sub(directory.sent.load(Ordering::Relaxed)) >= HEARTBEAT {
            directory.sent.store(t, Ordering::Relaxed);
            self.announce(Signal::Alive(topic(&self.changes.local_activity())));
        }
    }

    pub(super) fn announce(&self, signal: Signal) {
        let clock = &self.changes.peers.mesh.presence.last;
        let time = now();
        let old = clock
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |previous| {
                Some(time.max(previous + 1))
            })
            .unwrap();
        let at = time.max(old + 1);
        let notice = Notice {
            author: self.identity.public_key(),
            at,
            signal,
        };
        let Ok(mut bytes) = postcard::to_allocvec(&notice) else {
            return;
        };
        let root = self.gov.ledger.read().unwrap().events()[0].hash;
        bytes.extend(self.identity.signer().sign(&digest(root, &bytes)));
        self.forward_notice(None, bytes);
    }

    pub(super) fn receive_presence(&self, via: PeerId, bytes: Vec<u8>) {
        if bytes.len() <= 64 {
            return;
        }
        let (data, sig) = bytes.split_at(bytes.len() - 64);
        let Ok(notice) = postcard::from_bytes::<Notice>(data) else {
            return;
        };
        let author = notice.author;
        let peer = author.peer_id();
        let t = now();
        let ttl = if matches!(notice.signal, Signal::Typing(..)) {
            4000
        } else {
            TTL
        };
        if author == self.identity.public_key()
            || t.saturating_sub(notice.at) > ttl
            || notice.at > t + 3000
        {
            return;
        }
        let root = {
            let ledger = self.gov.ledger.read().unwrap();
            if !ledger.state().is_active_pin(&author.pin()) {
                return;
            }
            ledger.events()[0].hash
        };
        if author.verify(&digest(root, data), sig).is_err() {
            return;
        }
        let mut changed = false;
        {
            let mut seen = self.changes.peers.mesh.presence.seen.lock().unwrap();
            let entry = seen.entry(peer).or_default();
            match &notice.signal {
                Signal::Alive(file) if notice.at > entry.last_alive => {
                    changed = entry.topic != *file || t.saturating_sub(entry.last_alive) >= TTL;
                    entry.last_alive = notice.at;
                    entry.topic = *file;
                    entry.pin = Some(author.pin());
                }
                Signal::Typing(..) if notice.at > entry.last_typing => {
                    entry.last_typing = notice.at
                }
                _ => return,
            }
        }
        match notice.signal {
            Signal::Alive(_) if changed => {
                self.schedule_peers();
                (self.received)(Update::Presence);
            }
            Signal::Alive(_) => {}
            Signal::Typing(channel, on) => {
                self.apply_typing(peer, ChannelId(Uuid::from_bytes(channel)), on)
            }
        }
        self.forward_notice(Some(via), bytes);
    }

    fn forward_notice(&self, via: Option<PeerId>, bytes: Vec<u8>) {
        let targets: Vec<_> = self
            .changes
            .peers
            .connections
            .read()
            .unwrap()
            .iter()
            .filter_map(|(id, list)| (Some(*id) != via).then(|| list.last().cloned()).flatten())
            .collect();
        self.runtime.spawn(Box::pin(async move {
            for conn in targets {
                let _ = future::race(live::send_frame(&conn, TAG, &bytes), async {
                    Timer::after(Duration::from_secs(2)).await;
                    anyhow::bail!("Presence send timed out")
                })
                .await;
            }
        }));
    }
}
