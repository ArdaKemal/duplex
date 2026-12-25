//! Workspace peer dialer. Connects active workspace devices via the relay,
//! using fingerprint order so only one side dials each pair.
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

pub(super) const MAX_SESSIONS: usize = 64;

#[derive(Default)]
pub(super) struct Mesh {
    /// Peers with an active outbound `connect()` task (held for the session's lifetime).
    outbound: Mutex<HashSet<Pin>>,
    stopped: AtomicBool,
}

impl Peers {
    pub fn stop(&self) {
        self.mesh.stopped.store(true, Ordering::Release);
        self.schedule.notify(usize::MAX);
    }

    pub fn stopped(&self) -> bool {
        self.mesh.stopped.load(Ordering::Acquire)
    }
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
        let devices = self
            .gov
            .ledger
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            .active_device_pins();
        if !devices.contains(&me) {
            return;
        }
        let now = Instant::now();
        retry.retain(|pin, at| devices.contains(pin) && *at > now);
        let mut launch = Vec::new();
        let mut outbound = self
            .changes
            .peers
            .mesh
            .outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for pin in devices {
            let peer = peer_id(&pin);
            if pin == me
                || me.as_bytes() > pin.as_bytes()
                || outbound.len() >= MAX_SESSIONS
                || retry.contains_key(&pin)
                || self.changes.online(peer)
                || !outbound.insert(pin)
            {
                continue;
            }
            retry.insert(pin, now + Duration::from_secs(3));
            launch.push(pin);
        }
        drop(outbound);
        for pin in launch {
            let node = self.clone();
            self.runtime.spawn(Box::pin(async move {
                let addr = node.router.virtual_addr(pin);
                let _ = node.connect(addr, pin).await;
                node.changes
                    .peers
                    .mesh
                    .outbound
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&pin);
                node.schedule_peers();
            }));
        }
    }
}

pub(super) async fn run(node: Weak<Node>, peers: Arc<Peers>) {
    let mut retry = HashMap::new();
    loop {
        let wake = peers.schedule.listen();
        if peers.stopped() {
            return;
        }
        let Some(current) = node.upgrade() else {
            return;
        };
        current.reconcile_mesh(&mut retry);
        drop(current);
        future::race(wake, async {
            Timer::after(Duration::from_secs(3)).await;
        })
        .await;
    }
}
