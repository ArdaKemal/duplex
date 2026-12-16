//! One scheduler per workspace. A fixed ring keeps the graph connected,
//! and a rotating matching crosses offline gaps without an all-peer dial loop.
use super::*;
use session::Peers;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

const SIDE: usize = 4;
pub(super) const FULL_MESH_LIMIT: usize = 2 * SIDE + 1;
const PERIOD: i64 = 60;
pub(super) const MAX_SESSIONS: usize = 16;

#[derive(Default)]
pub(super) struct Mesh {
    dialing: Mutex<HashSet<Pin>>,
    leases: Mutex<HashMap<PeerId, usize>>,
    stopped: AtomicBool,
    pub presence: presence::Directory,
}

pub(super) struct Lease(Arc<Peers>, PeerId);
impl Drop for Lease {
    fn drop(&mut self) {
        let mut leases = self.0.mesh.leases.lock().unwrap();
        if let Some(n) = leases.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                leases.remove(&self.1);
            }
        }
        drop(leases);
        self.0.schedule.notify(usize::MAX);
    }
}

impl Peers {
    pub fn lease(self: &Arc<Self>, peer: PeerId) -> Lease {
        *self.mesh.leases.lock().unwrap().entry(peer).or_default() += 1;
        self.schedule.notify(usize::MAX);
        Lease(self.clone(), peer)
    }

    pub fn stop(&self) {
        self.mesh.stopped.store(true, Ordering::Release);
        self.schedule.notify(usize::MAX);
    }
}

fn neighbors(sorted: &[Pin], me: Pin, round: usize) -> HashSet<Pin> {
    let n = sorted.len();
    let mut targets = HashSet::new();
    let Ok(i) = sorted.binary_search_by_key(&me.as_bytes(), |p| p.as_bytes()) else {
        return targets;
    };
    for step in 1..=SIDE.min(n - 1) {
        targets.insert(sorted[(i + step) % n]);
        targets.insert(sorted[(i + n - step) % n]);
    }
    // Circle method. A phantom device gets the bye for odd membership.
    if n > FULL_MESH_LIMIT {
        let pivot = n.next_multiple_of(2) - 1;
        let center = round % pivot;
        let j = if i == pivot {
            center
        } else if i == center {
            pivot
        } else {
            (2 * center + pivot - i) % pivot
        };
        if j < n {
            targets.insert(sorted[j]);
        }
    }
    targets
}

impl Node {
    pub(super) fn schedule_peers(&self) {
        self.changes.peers.schedule.notify(usize::MAX);
    }

    fn reconcile_mesh(self: &Arc<Self>, retry: &mut HashMap<Pin, Instant>) {
        if !self.router.is_connected() {
            return;
        }
        let me = self.identity.fingerprint();
        let mut devices = self.gov.ledger.read().unwrap().state().active_device_pins();
        devices.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        if !devices.contains(&me) {
            return;
        }
        let mut targets = neighbors(
            &devices,
            me,
            (duplex_governance::unix_now() / PERIOD) as usize,
        );
        let peers = &self.changes.peers;
        let requests: HashSet<_> = peers.mesh.leases.lock().unwrap().keys().copied().collect();
        if let Some(file) = presence::topic(&self.changes.local_activity()) {
            targets.extend(peers.mesh.presence.editors(file).into_iter().filter(|pin| {
                devices
                    .binary_search_by_key(&pin.as_bytes(), |p| p.as_bytes())
                    .is_ok()
            }));
        }
        targets.extend(
            devices
                .iter()
                .copied()
                .filter(|p| *p != me && requests.contains(&peer_id(p))),
        );
        let now = Instant::now();
        retry.retain(|pin, at| targets.contains(pin) && *at > now);
        let mut launch = Vec::new();
        let mut dialing = peers.mesh.dialing.lock().unwrap();
        for &pin in dialing.iter() {
            if !targets.contains(&pin)
                && let Some(conn) = self.changes.connection(peer_id(&pin))
            {
                conn.close(0u8.into(), b"rotated");
            }
        }
        for pin in targets {
            let peer = peer_id(&pin);
            if dialing.len() >= MAX_SESSIONS
                || retry.contains_key(&pin)
                || self.changes.online(peer)
                || (me.as_bytes() > pin.as_bytes() && !requests.contains(&peer))
                || !dialing.insert(pin)
            {
                continue;
            }
            retry.insert(pin, now + Duration::from_secs(3));
            launch.push(pin);
        }
        drop(dialing);
        for pin in launch {
            let node = self.clone();
            self.runtime.spawn(Box::pin(async move {
                let addr = node.router.virtual_addr(pin);
                let _ = node.connect(addr, pin).await;
                node.changes.peers.mesh.dialing.lock().unwrap().remove(&pin);
                node.schedule_peers();
            }));
        }
    }
}

pub(super) async fn run(node: Weak<Node>, peers: Arc<Peers>) {
    let mut retry = HashMap::new();
    loop {
        let wake = peers.schedule.listen();
        if peers.mesh.stopped.load(Ordering::Acquire) {
            return;
        }
        let Some(current) = node.upgrade() else {
            return;
        };
        current.maintain_presence();
        current.reconcile_mesh(&mut retry);
        drop(current);
        future::race(wake, async {
            Timer::after(Duration::from_secs(3)).await;
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_symmetric_topology_reaches_all_pairs() {
        for n in [1usize, 2, 9, 10, 31, 100] {
            let mut devices: Vec<_> = (0..n).map(|i| blake3::hash(&i.to_be_bytes())).collect();
            devices.sort_by_key(|pin| *pin.as_bytes());
            let me = devices[0];
            let mut seen = HashSet::new();
            for round in 0..n {
                let targets = neighbors(&devices, me, round);
                assert!(targets.len() <= 2 * SIDE + 1 && !targets.contains(&me));
                for peer in targets {
                    assert!(neighbors(&devices, peer, round).contains(&me));
                    seen.insert(peer);
                }
            }
            assert_eq!(seen.len(), n - 1);
        }
    }
}
