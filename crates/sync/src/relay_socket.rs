use crate::Pin;
use anyhow::{Result, bail};
use async_channel::{Receiver, Sender};
use async_io::{Async, Timer, WritableOwned};
use async_net::TcpStream;
use duplex_core::Uuid;
use duplex_governance::Signer;
use duplex_relay::{Frame, auth_message, read_frame, write_frame};
use event_listener::Event;
use futures_lite::future;
use quinn::{
    AsyncUdpSocket, UdpPoller,
    udp::{RecvMeta, Transmit, UdpSocketState},
};
use std::{
    collections::HashMap,
    io::{self, IoSliceMut},
    net::{Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    pin::Pin as StdPin,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker, ready},
    time::Duration,
};

const VIRTUAL_V6_PREFIX: [u8; 4] = [0xfd, 0x44, 0x55, 0x50]; // fd44:5550::/32 ("DUP")
const VIRTUAL_V4_PREFIX: [u8; 2] = [198, 18]; // RFC 2544 198.18.0.0/16 non-routable virtual range
const VIRTUAL_PORT: u16 = 47838;
const QUEUE_CAP: usize = 256;
const PING_INTERVAL: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

pub fn is_virtual_addr(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V6(v6) => v6.ip().octets()[..4] == VIRTUAL_V6_PREFIX,
        SocketAddr::V4(v4) => v4.ip().octets()[..2] == VIRTUAL_V4_PREFIX,
    }
}

fn make_virtual_addr(pin: Pin, ipv6: bool, salt: u16) -> SocketAddr {
    if ipv6 {
        let mut octets = [0u8; 16];
        octets[..4].copy_from_slice(&VIRTUAL_V6_PREFIX);
        octets[4..16].copy_from_slice(&pin.as_bytes()[..12]);
        if salt != 0 {
            let tail = u16::from_be_bytes([octets[14], octets[15]]).wrapping_add(salt);
            octets[14..16].copy_from_slice(&tail.to_be_bytes());
        }
        SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::from(octets),
            VIRTUAL_PORT,
            0,
            0,
        ))
    } else {
        let base = u16::from_be_bytes([pin.as_bytes()[0], pin.as_bytes()[1]]);
        let val = base.wrapping_add(salt);
        let hi = (val >> 8) as u8;
        let lo = ((val & 0xff) as u8).max(1);
        SocketAddr::V4(std::net::SocketAddrV4::new(
            std::net::Ipv4Addr::new(VIRTUAL_V4_PREFIX[0], VIRTUAL_V4_PREFIX[1], hi, lo),
            VIRTUAL_PORT,
        ))
    }
}

#[derive(Default)]
struct AddrBook {
    ipv6: bool,
    pin_to_addr: HashMap<Pin, SocketAddr>,
    addr_to_pin: HashMap<SocketAddr, Pin>,
}

impl AddrBook {
    fn new(ipv6: bool) -> Self {
        Self {
            ipv6,
            pin_to_addr: HashMap::new(),
            addr_to_pin: HashMap::new(),
        }
    }

    fn addr_for(&mut self, pin: Pin) -> SocketAddr {
        if let Some(&addr) = self.pin_to_addr.get(&pin) {
            return addr;
        }
        for salt in 0u16..=65534 {
            let candidate = make_virtual_addr(pin, self.ipv6, salt);
            if !self.addr_to_pin.contains_key(&candidate) {
                self.pin_to_addr.insert(pin, candidate);
                self.addr_to_pin.insert(candidate, pin);
                return candidate;
            }
        }
        make_virtual_addr(pin, self.ipv6, 0)
    }

    fn pin_for(&self, addr: SocketAddr) -> Option<Pin> {
        self.addr_to_pin.get(&addr).copied()
    }
}

/// Shared router between the Quinn `AsyncUdpSocket` and the background TCP relay client.
pub struct RelayRouter {
    pub(crate) paths: crate::punch::Paths,
    book: RwLock<AddrBook>,
    out_tx: Sender<(Pin, Vec<u8>)>,
    out_rx: Receiver<(Pin, Vec<u8>)>,
    in_tx: Sender<(Pin, Vec<u8>)>,
    in_rx: Receiver<(Pin, Vec<u8>)>,
    ctrl_tx: Sender<Frame>,
    ctrl_rx: Receiver<Frame>,
    recv_waker: Mutex<Option<Waker>>,
    relay_url: RwLock<String>,
    workspace_info: RwLock<(Option<Uuid>, bool)>,
    connected: AtomicBool,
    connected_event: Event,
    reconnect_event: Event,
    approver_waiter: Mutex<Option<Sender<Vec<Pin>>>>,
}

impl RelayRouter {
    pub fn new(
        relay_url: String,
        workspace: Option<Uuid>,
        can_accept: bool,
        ipv6: bool,
        socket: Arc<Async<UdpSocket>>,
    ) -> Arc<Self> {
        let (out_tx, out_rx) = async_channel::bounded(QUEUE_CAP);
        let (in_tx, in_rx) = async_channel::bounded(QUEUE_CAP);
        let (ctrl_tx, ctrl_rx) = async_channel::bounded(32);
        Arc::new(Self {
            paths: crate::punch::Paths::new(socket),
            book: RwLock::new(AddrBook::new(ipv6)),
            out_tx,
            out_rx,
            in_tx,
            in_rx,
            ctrl_tx,
            ctrl_rx,
            recv_waker: Mutex::new(None),
            relay_url: RwLock::new(relay_url.trim().to_owned()),
            workspace_info: RwLock::new((workspace, can_accept)),
            connected: AtomicBool::new(false),
            connected_event: Event::new(),
            reconnect_event: Event::new(),
            approver_waiter: Mutex::new(None),
        })
    }

    pub fn virtual_addr(&self, pin: Pin) -> SocketAddr {
        self.book.write().unwrap().addr_for(pin)
    }

    pub fn pin_for(&self, addr: SocketAddr) -> Option<Pin> {
        self.book.read().unwrap().pin_for(addr)
    }

    pub fn relay_url(&self) -> String {
        self.relay_url.read().unwrap().clone()
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn set_relay_url(&self, url: String) {
        let trimmed = url.trim().to_owned();
        let changed = {
            let mut cur = self.relay_url.write().unwrap();
            if *cur == trimmed {
                false
            } else {
                *cur = trimmed;
                true
            }
        };
        if changed {
            self.connected.store(false, Ordering::Relaxed);
            self.reconnect_event.notify(usize::MAX);
        }
    }

    pub fn update_workspace(&self, workspace: Option<Uuid>, can_accept: bool) {
        *self.workspace_info.write().unwrap() = (workspace, can_accept);
        let _ = self.ctrl_tx.try_send(Frame::UpdateWorkspace {
            workspace,
            can_accept,
        });
    }

    pub async fn wait_connected(&self, timeout: Duration) -> bool {
        if self.is_connected() {
            return true;
        }
        let listen = self.connected_event.listen();
        if self.is_connected() {
            return true;
        }
        future::race(
            async {
                listen.await;
                self.is_connected()
            },
            async {
                Timer::after(timeout).await;
                self.is_connected()
            },
        )
        .await
    }

    pub async fn query_approvers(&self, workspace: Uuid, timeout: Duration) -> Vec<Pin> {
        if !self.is_connected() {
            return Vec::new();
        }
        let (tx, rx) = async_channel::bounded(1);
        *self.approver_waiter.lock().unwrap() = Some(tx);
        if self
            .ctrl_tx
            .try_send(Frame::QueryApprovers { workspace })
            .is_err()
        {
            *self.approver_waiter.lock().unwrap() = None;
            return Vec::new();
        }
        let res = future::race(
            async { rx.recv().await.unwrap_or_default() },
            async {
                Timer::after(timeout).await;
                Vec::new()
            },
        )
        .await;
        *self.approver_waiter.lock().unwrap() = None;
        res
    }

    fn push_incoming(&self, src: Pin, payload: Vec<u8>) {
        if self.in_tx.try_send((src, payload)).is_ok()
            && let Some(w) = self.recv_waker.lock().unwrap().take()
        {
            w.wake();
        }
    }

    /// Background task that keeps the authenticated TCP relay link alive.
    pub async fn run_client(
        self: Arc<Self>,
        signer: Arc<Signer>,
        on_status: Arc<dyn Fn() + Send + Sync>,
    ) {
        let mut backoff = Duration::from_millis(500);
        loop {
            let url = self.relay_url();
            if url.is_empty() {
                let wake = self.reconnect_event.listen();
                if self.relay_url().is_empty() {
                    wake.await;
                }
                backoff = Duration::from_millis(500);
                continue;
            }
            let normalized = normalize_relay_addr(&url);
            let reconnect = self.reconnect_event.listen();
            let result = future::race(
                self.run_once(&normalized, &signer, &on_status),
                async {
                    reconnect.await;
                    Ok(())
                },
            )
            .await;

            let was_connected = self.connected.swap(false, Ordering::Relaxed);
            if was_connected {
                backoff = Duration::from_millis(500);
                on_status();
            }
            if let Err(e) = result {
                eprintln!("Relay ({normalized}): {e:#}");
            }
            // If URL changed, reconnect immediately; otherwise back off.
            if self.relay_url() != url {
                backoff = Duration::from_millis(500);
                continue;
            }
            let wake = self.reconnect_event.listen();
            future::race(wake, async {
                Timer::after(backoff).await;
            })
            .await;
            backoff = (backoff * 2).min(Duration::from_secs(10));
        }
    }

    async fn run_once(
        &self,
        addr: &str,
        signer: &Signer,
        on_status: &Arc<dyn Fn() + Send + Sync>,
    ) -> Result<()> {
        let stream = future::race(
            async { Ok::<TcpStream, anyhow::Error>(TcpStream::connect(addr).await?) },
            async {
                Timer::after(CONNECT_TIMEOUT).await;
                bail!("Relay connect timed out")
            },
        )
        .await?;
        let _ = stream.set_nodelay(true);
        let interface = stream.local_addr()?.ip();
        let server = stream.peer_addr()?;
        let mut reader = stream.clone();
        let mut writer = stream;
        let mut rbuf = Vec::with_capacity(2048);
        let mut wbuf = Vec::with_capacity(2048);

        // Authenticate with Ed25519 challenge-response.
        let Frame::Challenge(challenge) = read_frame(&mut reader, &mut rbuf).await? else {
            bail!("Expected relay challenge");
        };
        let sig_vec = signer.sign(&auth_message(&challenge));
        let mut signature = [0u8; 64];
        signature.copy_from_slice(&sig_vec);
        let (workspace, can_accept) = *self.workspace_info.read().unwrap();
        write_frame(
            &mut writer,
            &Frame::Register {
                pubkey: signer.public_key(),
                signature,
                workspace,
                can_accept,
            },
            &mut wbuf,
        )
        .await?;
        match read_frame(&mut reader, &mut rbuf).await? {
            Frame::Registered => {}
            _ => bail!("Relay rejected registration"),
        }

        self.connected.store(true, Ordering::Relaxed);
        self.connected_event.notify(usize::MAX);
        on_status();

        let read_loop = async {
            loop {
                match read_frame(&mut reader, &mut rbuf).await? {
                    Frame::RecvDatagram { src, payload } => {
                        self.push_incoming(src, payload);
                    }
                    Frame::Approvers { pins } => {
                        if let Some(waiter) = self.approver_waiter.lock().unwrap().take() {
                            let _ = waiter.try_send(pins);
                        }
                    }
                    Frame::Ping => {
                        let _ = self.ctrl_tx.try_send(Frame::Pong);
                    }
                    Frame::Pong => {}
                    _ => bail!("Unexpected relay frame"),
                }
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };

        let write_loop = async {
            loop {
                enum Next {
                    Data(Pin, Vec<u8>),
                    Ctrl(Frame),
                    Tick,
                }
                let next = future::race(
                    future::race(
                        async {
                            let (dst, payload) = self.out_rx.recv().await?;
                            Ok::<Next, anyhow::Error>(Next::Data(dst, payload))
                        },
                        async {
                            let frame = self.ctrl_rx.recv().await?;
                            Ok::<Next, anyhow::Error>(Next::Ctrl(frame))
                        },
                    ),
                    async {
                        Timer::after(PING_INTERVAL).await;
                        Ok::<Next, anyhow::Error>(Next::Tick)
                    },
                )
                .await?;
                let frame = match next {
                    Next::Data(dst, payload) => Frame::SendDatagram { dst, payload },
                    Next::Ctrl(f) => f,
                    Next::Tick => Frame::Ping,
                };
                write_frame(&mut writer, &frame, &mut wbuf).await?;
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };

        future::race(future::race(read_loop, write_loop), async {
            self.paths.discover(interface, server).await;
            std::future::pending().await
        }).await
    }
}

fn normalize_relay_addr(raw: &str) -> String {
    let s = raw.trim();
    let s = s
        .strip_prefix("duplex-relay://")
        .or_else(|| s.strip_prefix("relay://"))
        .or_else(|| s.strip_prefix("tcp://"))
        .unwrap_or(s);
    let s = s.split('/').next().unwrap_or(s);
    if s.contains(':') {
        s.to_owned()
    } else {
        format!("{s}:47840")
    }
}

#[derive(Debug)]
struct MuxSocket {
    socket: Arc<Async<UdpSocket>>,
    state: UdpSocketState,
    router: Arc<RelayRouter>,
}

impl std::fmt::Debug for RelayRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RelayRouter")
    }
}

pub fn wrap_mux_socket(
    router: Arc<RelayRouter>,
) -> io::Result<Arc<dyn AsyncUdpSocket>> {
    let socket = router.paths.socket.clone();
    let state = UdpSocketState::new(socket.get_ref().into())?;
    Ok(Arc::new(MuxSocket {
        state,
        socket,
        router,
    }))
}

struct MuxWritable {
    socket: Arc<Async<UdpSocket>>,
    wait: WritableOwned<UdpSocket>,
}

impl std::fmt::Debug for MuxWritable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MuxWritable")
    }
}

impl UdpPoller for MuxWritable {
    fn poll_writable(
        mut self: StdPin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        let result = ready!(StdPin::new(&mut self.wait).poll(cx));
        self.wait = self.socket.clone().writable_owned();
        Poll::Ready(result)
    }
}

impl AsyncUdpSocket for MuxSocket {
    fn create_io_poller(self: Arc<Self>) -> StdPin<Box<dyn UdpPoller>> {
        Box::pin(MuxWritable {
            socket: self.socket.clone(),
            wait: self.socket.clone().writable_owned(),
        })
    }

    fn try_send(&self, packet: &Transmit) -> io::Result<()> {
        if is_virtual_addr(packet.destination) {
            if let Some(dst) = self.router.pin_for(packet.destination) {
                if self.router.paths.try_direct(dst, packet) { return Ok(()); }
                if let Some(seg) = packet.segment_size {
                    for chunk in packet.contents.chunks(seg) {
                        let _ = self.router.out_tx.try_send((dst, chunk.to_vec()));
                    }
                } else {
                    let _ = self
                        .router
                        .out_tx
                        .try_send((dst, packet.contents.to_vec()));
                }
            }
            return Ok(());
        }
        self.state.send(self.socket.get_ref().into(), packet)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        for _ in 0..32 {
            // 1. Drain any ready relayed datagram first.
            if let Some(n) = self.try_recv_relay(bufs, meta) {
                return Poll::Ready(Ok(n));
            }
            // Arm relay waker, then re-check to prevent lost wakeup.
            *self.router.recv_waker.lock().unwrap() = Some(cx.waker().clone());
            if let Some(n) = self.try_recv_relay(bufs, meta) {
                return Poll::Ready(Ok(n));
            }
            // 2. Poll the underlying real UDP socket for direct packets.
            match self.state.recv(self.socket.get_ref().into(), bufs, meta) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    ready!(self.socket.poll_readable(cx))?;
                }
                Ok(n) => {
                    let kept = self.router.paths.filter(bufs, meta, n);
                    if kept != 0 { return Poll::Ready(Ok(kept)); }
                }
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
        // Yield even under a continuous stream of discovery or ICE packets.
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.get_ref().local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        1
    }

    fn max_receive_segments(&self) -> usize {
        self.state.gro_segments()
    }

    fn may_fragment(&self) -> bool {
        self.state.may_fragment()
    }
}

impl MuxSocket {
    fn try_recv_relay(&self, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Option<usize> {
        let mut count = 0;
        let cap = bufs.len().min(meta.len());
        while count < cap {
            let Ok((src, payload)) = self.router.in_rx.try_recv() else {
                break;
            };
            if payload.len() > bufs[count].len() {
                continue;
            }
            bufs[count][..payload.len()].copy_from_slice(&payload);
            meta[count] = RecvMeta {
                addr: self.router.virtual_addr(src),
                len: payload.len(),
                stride: payload.len(),
                ecn: None,
                dst_ip: None,
            };
            count += 1;
        }
        (count > 0).then_some(count)
    }
}
