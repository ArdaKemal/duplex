use crate::protocol::{Frame, auth_message, read_frame, write_frame};
use anyhow::{Result, bail};
use async_channel::{Receiver, Sender};
use async_net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use duplex_core::Uuid;
use futures_lite::future;
use std::{
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

const PEER_QUEUE_CAP: usize = 256;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

struct PeerSlot {
    conn_id: u64,
    tx: Sender<Frame>,
    workspace: Option<Uuid>,
    can_accept: bool,
}

#[derive(Default)]
struct State {
    next_id: AtomicU64,
    peers: RwLock<HashMap<blake3::Hash, PeerSlot>>,
}

impl State {
    fn register(
        &self,
        pin: blake3::Hash,
        tx: Sender<Frame>,
        workspace: Option<Uuid>,
        can_accept: bool,
    ) -> u64 {
        let conn_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut peers = self.peers.write().unwrap();
        peers.insert(
            pin,
            PeerSlot {
                conn_id,
                tx,
                workspace,
                can_accept,
            },
        );
        conn_id
    }

    fn update_workspace(
        &self,
        pin: blake3::Hash,
        conn_id: u64,
        workspace: Option<Uuid>,
        can_accept: bool,
    ) {
        let mut peers = self.peers.write().unwrap();
        if let Some(slot) = peers.get_mut(&pin)
            && slot.conn_id == conn_id
        {
            slot.workspace = workspace;
            slot.can_accept = can_accept;
        }
    }

    fn unregister(&self, pin: blake3::Hash, conn_id: u64) {
        let mut peers = self.peers.write().unwrap();
        if peers.get(&pin).is_some_and(|s| s.conn_id == conn_id) {
            peers.remove(&pin);
        }
    }

    fn forward(&self, src: blake3::Hash, dst: blake3::Hash, payload: Vec<u8>) {
        if src == dst {
            return;
        }
        let tx = {
            let peers = self.peers.read().unwrap();
            peers.get(&dst).map(|slot| slot.tx.clone())
        };
        if let Some(tx) = tx {
            // Bounded non-blocking send: drop on congestion (QUIC handles packet loss natively).
            let _ = tx.try_send(Frame::RecvDatagram { src, payload });
        }
    }

    fn approvers(&self, workspace: Uuid, exclude: blake3::Hash) -> Vec<blake3::Hash> {
        let peers = self.peers.read().unwrap();
        peers
            .iter()
            .filter(|(pin, slot)| {
                **pin != exclude && slot.can_accept && slot.workspace == Some(workspace)
            })
            .map(|(pin, _)| *pin)
            .take(32)
            .collect()
    }
}

/// Stateless-ish, zero-trust opaque datagram relay for Duplex peers behind CGNAT.
pub struct RelayServer {
    listener: TcpListener,
    discovery: Option<UdpSocket>,
    addr: SocketAddr,
    state: Arc<State>,
}

impl RelayServer {
    pub async fn bind(addr: SocketAddr) -> Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let discovery = match UdpSocket::bind(addr).await {
            Ok(socket) => Some(socket),
            Err(e) => {
                eprintln!("UDP discovery unavailable on {addr}: {e}; TCP relay remains available");
                None
            }
        };
        Ok(Self {
            listener,
            discovery,
            addr,
            state: Arc::new(State::default()),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Runs the accept loop, delegating each client task to `spawn`.
    pub async fn serve<F>(self, spawn: F) -> Result<()>
    where
        F: Fn(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) + Send + Sync + 'static,
    {
        let tcp = async {
            loop {
                let (stream, _) = self.listener.accept().await?;
                let _ = stream.set_nodelay(true);
                let state = self.state.clone();
                spawn(Box::pin(async move {
                    let _ = handle_client(stream, state).await;
                }));
            }
        };
        if let Some(socket) = self.discovery {
            future::race(tcp, async {
                crate::stun::serve(socket).await;
                Ok(())
            }).await
        } else {
            tcp.await
        }
    }
}

async fn handle_client(stream: TcpStream, state: Arc<State>) -> Result<()> {
    let mut reader = stream.clone();
    let mut writer = stream;
    let mut rbuf = Vec::with_capacity(2048);
    let mut wbuf = Vec::with_capacity(2048);

    // 1. Ed25519 challenge-response authentication so nobody can spoof another peer's Pin.
    let mut challenge = [0u8; 32];
    aws_lc_rs::rand::fill(&mut challenge).map_err(|_| anyhow::anyhow!("RNG failed"))?;
    let auth = async {
        write_frame(&mut writer, &Frame::Challenge(challenge), &mut wbuf).await?;
        match read_frame(&mut reader, &mut rbuf).await? {
            Frame::Register {
                pubkey,
                signature,
                workspace,
                can_accept,
            } => {
                let msg = auth_message(&challenge);
                pubkey.verify(&msg, &signature)?;
                write_frame(&mut writer, &Frame::Registered, &mut wbuf).await?;
                Ok((pubkey.pin(), workspace, can_accept))
            }
            _ => bail!("Expected Register frame"),
        }
    };
    let (pin, workspace, can_accept) = future::race(auth, async {
        async_io::Timer::after(AUTH_TIMEOUT).await;
        bail!("Relay authentication timed out")
    })
    .await?;

    // 2. Register peer with bounded outbound queue.
    let (tx, rx): (Sender<Frame>, Receiver<Frame>) = async_channel::bounded(PEER_QUEUE_CAP);
    let conn_id = state.register(pin, tx.clone(), workspace, can_accept);

    struct Guard {
        state: Arc<State>,
        pin: blake3::Hash,
        conn_id: u64,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            self.state.unregister(self.pin, self.conn_id);
        }
    }
    let _guard = Guard {
        state: state.clone(),
        pin,
        conn_id,
    };

    let read_loop = async {
        loop {
            match read_frame(&mut reader, &mut rbuf).await? {
                Frame::SendDatagram { dst, payload } => {
                    state.forward(pin, dst, payload);
                }
                Frame::UpdateWorkspace {
                    workspace,
                    can_accept,
                } => {
                    state.update_workspace(pin, conn_id, workspace, can_accept);
                }
                Frame::QueryApprovers { workspace } => {
                    let pins = state.approvers(workspace, pin);
                    let _ = tx.try_send(Frame::Approvers { pins });
                }
                Frame::Ping => {
                    let _ = tx.try_send(Frame::Pong);
                }
                Frame::Pong => {}
                _ => bail!("Unexpected frame after registration"),
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };

    let write_loop = async {
        while let Ok(frame) = rx.recv().await {
            write_frame(&mut writer, &frame, &mut wbuf).await?;
        }
        Ok::<(), anyhow::Error>(())
    };

    future::race(read_loop, write_loop).await
}
