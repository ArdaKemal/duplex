mod live;
mod socket;
mod tls;
mod transfer;
mod typing;
pub use async_io::Timer;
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
use rustls::pki_types::CertificateDer;
use std::{
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

const MAX_FRAME: usize = 4 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct Changes(
    Arc<Event>,
    transfer::Connections,
    Arc<Event>,
    typing::TypingMap,
    live::SharedLive,
);
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Update {
    Presence,
    Chat,
    LiveEdit,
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
    received: Box<dyn Fn(Update) + Send + Sync>,
    runtime: Arc<dyn Runtime>,
    trusted: Vec<Pin>,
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
        let server = identity.server(trusted.clone())?;
        let endpoint = Endpoint::new(
            Default::default(),
            Some(server),
            UdpSocket::bind(addr)?,
            runtime.clone(),
        )?;
        Ok(Arc::new(Self {
            endpoint,
            identity,
            path,
            changes: Changes::default(),
            received: Box::new(received),
            runtime,
            trusted,
        }))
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
                if let Ok(connection) = incoming.await
                    && let Err(e) = node.session(connection, false).await
                {
                    eprintln!("Inbound sync ended: {e:#}");
                }
            }));
        }
    }

    pub async fn connect(&self, addr: SocketAddr, pin: Pin) -> Result<()> {
        ensure!(self.trusted.contains(&pin), "Unknown peer");
        let connection = self
            .endpoint
            .connect_with(self.identity.client(pin)?, addr, "duplex.local")?
            .await?;
        self.session(connection, true).await
    }

    async fn session(&self, connection: Connection, initiator: bool) -> Result<()> {
        let identity = connection
            .peer_identity()
            .and_then(|x| x.downcast::<Vec<CertificateDer<'static>>>().ok())
            .context("Missing peer key")?;
        let key = identity.first().context("Empty peer key")?;
        let pin = blake3::hash(key);
        ensure!(self.trusted.contains(&pin), "Peer authentication failed");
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
            send.write_all(reader.workspace().0.as_bytes()).await?;
            send.write_all(&reader.cursor(peer)?.to_be_bytes()).await?;
            let mut remote = [0; 16];
            let mut cursor = [0; 8];
            recv.read_exact(&mut remote).await?;
            recv.read_exact(&mut cursor).await?;
            reader.bind_workspace(peer, Uuid::from_bytes(remote))?;
            let after = i64::from_be_bytes(cursor);
            ensure!(after >= 0, "Invalid revision");
            anyhow::Ok((send, recv, after))
        };
        let (send, recv, after) = future::race(handshake, async {
            async_io::Timer::after(Duration::from_secs(10)).await;
            anyhow::bail!("Sync handshake timed out")
        })
        .await?;
        let _online = self.register(peer, &connection);
        self.send_initial_activity(&connection).await;
        future::race(
            future::race(
                self.serve_files(&connection),
                self.receive_uni(&connection, peer),
            ),
            future::race(
                self.send_loop(&mut writer, send, after),
                self.receive_loop(&mut reader, recv, peer),
            ),
        )
        .await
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
