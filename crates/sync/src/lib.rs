#[cfg(test)]
extern crate self as duplex_sync;

mod channel;
mod document;
mod governance;
mod live;
mod mesh;
mod punch;
mod relay_socket;
mod rendezvous;
mod replication;
mod screen;
mod session;
mod tls;
mod transfer;
mod typing;
mod voice;
mod wire;

pub use async_io::Timer;
pub use document::{
    Anchors, LiveDocument, MAX_DOCUMENT_BYTES, Operation, Received, Replacement, Selection,
    SessionMessage,
};
pub use duplex_governance::{
    DeviceInfo, InviteCode, InviteRecord, LinkCode, MemberInfo, Permissions, PublicKey, Role,
    UserId, WorkspaceState,
};
pub use duplex_storage::PendingJoinRequest;
pub use governance::{JoinStatus, PendingLinkRequest};
pub use live::{IncomingEdit, LiveEdit, PeerActivity};
pub use screen::{IncomingScreenFrame, ScreenOut, ScreenOutEvent};
pub use quinn::{AsyncTimer, AsyncUdpSocket, Runtime};
pub use relay_socket::wrap_udp_socket;
pub use tls::{Identity, Pin};
pub use transfer::Progress;
pub use typing::typing_topic;
pub use voice::{IncomingVoiceControl, IncomingVoiceFrame, VoiceControl, voice_call_id};

use anyhow::{Context, Result, ensure};
use duplex_core::{PeerId, Uuid};
use duplex_storage::WorkspaceStore;
use event_listener::Event;
use futures_lite::future;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use relay_socket::{RelayRouter, wrap_mux_socket};
use rustls::pki_types::CertificateDer;
use std::{
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

const MAX_FRAME: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRoute {
    Direct,
    Relay,
}

#[derive(Clone, Default)]
pub struct Changes {
    revisions: Arc<Event>,
    peers: Arc<session::Peers>,
    typing: typing::TypingMap,
    live: live::SharedLive,
    voice: voice::SharedVoice,
    screen: Arc<screen::ScreenState>,
    governance: governance::GovHandle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Update {
    Presence,
    Chat,
    LiveEdit,
    Voice,
    Governance,
    Relay,
}

impl Changes {
    pub fn wake(&self) {
        self.revisions.notify(usize::MAX);
    }
}

pub struct Node {
    endpoint: Endpoint,
    identity: Identity,
    path: PathBuf,
    changes: Changes,
    received: Arc<dyn Fn(Update) + Send + Sync>,
    runtime: Arc<dyn Runtime>,
    router: Arc<RelayRouter>,
    gov: Arc<governance::GovernanceHub>,
}

fn peer_id(pin: &Pin) -> PeerId {
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&pin.as_bytes()[..16]);
    PeerId(Uuid::from_bytes(bytes))
}

impl Node {
    pub fn bind(
        addr: SocketAddr,
        identity: Identity,
        path: PathBuf,
        runtime: Arc<dyn Runtime>,
        received: impl Fn(Update) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        Self::bind_with_options(addr, identity, None, None, path, runtime, received)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn bind_with_options(
        addr: SocketAddr,
        identity: Identity,
        relay_override: Option<String>,
        default_owner_name: Option<String>,
        path: PathBuf,
        runtime: Arc<dyn Runtime>,
        received: impl Fn(Update) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        let mut db = WorkspaceStore::open(&path)?;
        let owner_name = default_owner_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("USERNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| std::env::var("USER").ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| "Owner".to_owned());
        let device_name = governance::default_local_device_name();
        let mut ledger = db.ensure_governance(identity.signer(), &owner_name, &device_name)?;
        let route_key = rendezvous::RouteKey::new(db.rendezvous_seed(rendezvous::random_seed()?)?)?;
        if ledger.state().is_active_pin(&identity.fingerprint())
            && ledger.state().route_key(&identity.fingerprint()) != Some(route_key.public)
        {
            let binding = ledger.append(
                identity.signer(),
                duplex_governance::Action::BindRoute {
                    device: identity.public_key(),
                    key: route_key.public,
                },
            )?;
            db.save_governance_events(&[binding])?;
        }
        let pending = db.pending_join_requests()?;
        let relay_url = match relay_override {
            Some(url) if !url.trim().is_empty() => {
                let trimmed = url.trim().to_owned();
                db.set_relay_url(&trimmed)?;
                trimmed
            }
            _ => db.relay_url()?,
        };
        let socket = UdpSocket::bind(addr)?;
        let ipv6 = socket.local_addr()?.is_ipv6();
        let router = RelayRouter::new(relay_url, ipv6, Arc::new(async_io::Async::new(socket)?));
        let mux = wrap_mux_socket(router.clone())?;
        let server = identity.server_dynamic()?;
        let endpoint = Endpoint::new_with_abstract_socket(
            Default::default(),
            Some(server),
            mux,
            runtime.clone(),
        )?;

        let received: Arc<dyn Fn(Update) + Send + Sync> = Arc::new(received);
        let gov = governance::GovernanceHub::new(
            ledger,
            identity.public_key(),
            route_key,
            pending,
        );
        let changes = Changes::default();
        let node = Arc::new(Self {
            endpoint,
            identity,
            path,
            changes: changes.clone(),
            received: received.clone(),
            runtime: runtime.clone(),
            router: router.clone(),
            gov,
        });
        changes.governance.attach(&node);

        // Start relay client loop on the shared runtime.
        let peers = changes.peers.clone();
        let notify_relay = Arc::new(move || {
            peers.schedule.notify(usize::MAX);
            (received)(Update::Relay);
        });
        runtime.spawn(Box::pin(router.run_client(
            node.gov.clone(),
            node.identity.public_key(),
            notify_relay,
        )));
        runtime.spawn(Box::pin(mesh::run(
            Arc::downgrade(&node),
            changes.peers.clone(),
        )));

        Ok(node)
    }

    pub fn address(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn changes(&self) -> Changes {
        self.changes.clone()
    }

    pub fn close(&self) {
        self.changes.peers.stop();
        self.endpoint.close(0u8.into(), b"shutdown");
    }

    /// Closes at once and waits until everyone was told, so that they do not have to
    /// find out by themselves that this device is gone.
    pub fn shutdown(self: Arc<Self>) -> impl Future<Output = ()> {
        self.close();
        async move { self.endpoint.wait_idle().await }
    }
}
