mod document;
mod governance;
mod live;
mod punch;
mod relay_socket;
mod rendezvous;
mod socket;
mod tls;
mod transfer;
mod typing;

pub use async_io::Timer;
pub use document::{
    Anchors, LiveDocument, MAX_DOCUMENT_BYTES, Operation, Received, Replacement, Selection,
    SessionMessage,
};
pub use duplex_chat::PendingJoinRequest;
pub use duplex_governance::{
    DeviceInfo, InviteCode, InviteRecord, LinkCode, MemberInfo, Permissions, PublicKey, Role,
    UserId, WorkspaceState,
};
pub use governance::{JoinStatus, PendingLinkRequest};
pub use live::{EditPayload, IncomingEdit, LiveEdit, PeerActivity, apply_edit, compute_edit};
pub use quinn::{AsyncTimer, AsyncUdpSocket, Runtime};
pub use socket::wrap_socket;
pub use tls::{Identity, Pin};
pub use transfer::Progress;

use anyhow::{Context, Result, ensure};
use duplex_chat::Chat;
use duplex_core::{PeerId, Uuid};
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
pub struct Changes(
    Arc<Event>,
    transfer::Connections,
    Arc<Event>,
    typing::TypingMap,
    live::SharedLive,
    governance::GovHandle,
    transfer::Sources,
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Update {
    Presence,
    Chat,
    LiveEdit,
    Governance,
    Relay,
}

impl Changes {
    pub fn wake(&self) {
        self.0.notify(usize::MAX);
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
        trusted: Vec<Pin>,
        path: PathBuf,
        runtime: Arc<dyn Runtime>,
        received: impl Fn(Update) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        Self::bind_with_options(addr, identity, trusted, None, None, path, runtime, received)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn bind_with_options(
        addr: SocketAddr,
        identity: Identity,
        trusted: Vec<Pin>,
        relay_override: Option<String>,
        default_owner_name: Option<String>,
        path: PathBuf,
        runtime: Arc<dyn Runtime>,
        received: impl Fn(Update) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        ensure!(
            !trusted.contains(&identity.fingerprint()),
            "Cannot pair with this device"
        );
        let mut db = Chat::open(&path)?;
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
            trusted,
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
        changes.5.attach(&node);

        // Start relay client loop on the shared runtime.
        let notify_relay = Arc::new(move || (received)(Update::Relay));
        runtime.spawn(Box::pin(router.run_client(
            node.gov.clone(),
            node.identity.public_key(),
            notify_relay,
        )));
        node.ensure_member_dialers();

        Ok(node)
    }

    pub fn address(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn changes(&self) -> Changes {
        self.changes.clone()
    }

    pub fn close(&self) {
        self.endpoint.close(0u8.into(), b"shutdown");
    }

    pub async fn listen(self: Arc<Self>) {
        while let Some(incoming) = self.endpoint.accept().await {
            let node = self.clone();
            self.runtime.spawn(Box::pin(async move {
                let Ok(connection) = incoming.await else {
                    return;
                };
                let alpn = connection
                    .handshake_data()
                    .and_then(|d| d.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
                    .and_then(|h| h.protocol);
                let Some(key_der) = connection
                    .peer_identity()
                    .and_then(|x| x.downcast::<Vec<CertificateDer<'static>>>().ok())
                    .and_then(|mut v| (!v.is_empty()).then(|| v.remove(0)))
                else {
                    connection.close(401u32.into(), b"missing key");
                    return;
                };
                let Ok(pubkey) = PublicKey::from_spki(&key_der) else {
                    connection.close(401u32.into(), b"invalid key");
                    return;
                };
                if alpn.as_deref() == Some(tls::PEER_ALPN) {
                    if let Err(e) = node.accept_rendezvous(&connection, pubkey).await {
                        eprintln!("Peer session ended: {e:#}");
                    }
                    return;
                }
                if relay_socket::is_virtual_addr(connection.remote_address()) {
                    connection.close(403u32.into(), b"rendezvous required");
                    return;
                }
                let pin = pubkey.pin();
                if !node.gov.is_trusted(&pin) && !node.gov.can_bootstrap(&pin) {
                    connection.close(403u32.into(), b"untrusted");
                    return;
                }
                if let Err(e) = node.session(&connection, false).await {
                    eprintln!("Inbound sync ended: {e:#}");
                }
            }));
        }
    }

    pub async fn connect(self: &Arc<Self>, addr: SocketAddr, pin: Pin) -> Result<()> {
        let virtual_peer = relay_socket::is_virtual_addr(addr);
        ensure!(
            self.gov.is_trusted(&pin) || (!virtual_peer && self.gov.can_bootstrap(&pin)),
            "Unknown peer"
        );
        let config = if virtual_peer {
            self.identity.client_peer(pin)?
        } else {
            self.identity.client(pin)?
        };
        let connection = self
            .endpoint
            .connect_with(config, addr, "duplex.local")?
            .await?;
        if virtual_peer {
            self.start_rendezvous(
                &connection,
                governance::Admission::Member,
                self.session(&connection, true),
            )
            .await
        } else {
            self.session(&connection, true).await
        }
    }

    async fn session(self: &Arc<Self>, connection: &Connection, initiator: bool) -> Result<()> {
        let identity = connection
            .peer_identity()
            .and_then(|x| x.downcast::<Vec<CertificateDer<'static>>>().ok())
            .context("Missing peer key")?;
        let key = identity.first().context("Empty peer key")?;
        let pin = blake3::hash(key);
        let local_pair = !relay_socket::is_virtual_addr(connection.remote_address())
            && self.gov.can_bootstrap(&pin);
        ensure!(
            local_pair || self.gov.is_trusted(&pin),
            "Peer authentication failed"
        );
        let remote_key = PublicKey::from_spki(key)?;
        let peer = peer_id(&pin);
        let me = peer_id(&self.identity.fingerprint());
        let mut reader = Chat::open(&self.path)?.known_as(me);
        let mut writer = Chat::open(&self.path)?.known_as(me);
        ensure!(peer != reader.peer(), "Local identity collision");
        let handshake = async {
            let (mut send, mut recv) = if initiator {
                connection.open_bi().await?
            } else {
                connection.accept_bi().await?
            };
            send.write_all(&self.gov.route_key.public).await?;
            let mut route_key = [0; 32];
            recv.read_exact(&mut route_key).await?;
            if local_pair {
                self.pair_device(remote_key, route_key)?;
            }
            ensure!(self.gov.is_trusted(&pin), "Peer authorization changed");
            send.write_all(reader.workspace().0.as_bytes()).await?;
            send.write_all(&reader.cursor(peer)?.to_be_bytes()).await?;
            let mut remote = [0; 16];
            let mut cursor = [0; 8];
            recv.read_exact(&mut remote).await?;
            recv.read_exact(&mut cursor).await?;
            reader.bind_workspace(peer, Uuid::from_bytes(remote))?;
            let after = i64::from_be_bytes(cursor);
            ensure!(after >= 0, "Invalid revision");
            let checkpoint = self.exchange_checkpoints(&mut send, &mut recv, pin).await?;
            let governance = if let Some(cursor) = checkpoint {
                let mut output = connection.open_uni().await?;
                output.write_all(&[0x47]).await?;
                let mut input = connection.accept_uni().await?;
                let mut tag = [0; 1];
                input.read_exact(&mut tag).await?;
                ensure!(tag == [0x47], "Missing governance stream");
                Some((cursor, output, input))
            } else {
                None
            };
            anyhow::Ok((send, recv, after, governance))
        };
        let (send, recv, after, governance) = future::race(handshake, async {
            async_io::Timer::after(Duration::from_secs(10)).await;
            anyhow::bail!("Sync handshake timed out")
        })
        .await?;
        let _online = self.register(peer, connection);
        ensure!(self.gov.is_trusted(&pin), "Revoked before registration");
        self.send_initial_activity(connection).await;
        let sync = future::race(
            future::race(
                self.serve_files(connection),
                self.receive_uni(connection, peer),
            ),
            future::race(
                self.send_loop(&mut writer, send, after),
                self.receive_loop(&mut reader, recv, peer),
            ),
        );
        if let Some((cursor, output, input)) = governance {
            future::race(sync, self.sync_governance(pin, cursor, output, input)).await
        } else {
            sync.await
        }
    }

    async fn send_loop(&self, db: &mut Chat, mut send: SendStream, mut after: i64) -> Result<()> {
        loop {
            let wake = self.changes.0.listen();
            if let Some(change) = db.next_change(after)? {
                let data = serde_json::to_vec(&change)?;
                ensure!(data.len() <= MAX_FRAME, "Change exceeds 4 MiB");
                send.write_all(&(data.len() as u32).to_be_bytes()).await?;
                send.write_all(&data).await?;
                after = change.revision;
            } else {
                wake.await;
            }
        }
    }

    async fn receive_loop(&self, db: &mut Chat, mut recv: RecvStream, peer: PeerId) -> Result<()> {
        let mut frame = Vec::new();
        loop {
            let mut size = [0; 4];
            recv.read_exact(&mut size).await?;
            let n = u32::from_be_bytes(size) as usize;
            ensure!((1..=MAX_FRAME).contains(&n), "Invalid frame size");
            frame.resize(n, 0);
            recv.read_exact(&mut frame).await?;
            if db.apply(peer, serde_json::from_slice(&frame)?)? {
                (self.received)(Update::Chat);
                self.changes.wake();
            }
        }
    }
}
