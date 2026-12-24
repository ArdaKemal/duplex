use super::{discovery::Candidates, *};
use crate::{Node, Update};
use async_channel::Receiver;
use async_io::Timer;
use bytes::Bytes;
use futures_lite::future;
use ice::{
    Candidate, IceAgent, IceAgentEvent, IceCreds, Protocol,
    stun::{StunMessage, StunPacket},
};
use quinn::Connection;
use std::{
    fmt::Write,
    time::{Duration, Instant},
};

const OFFER: [u8; 4] = *b"ICE1";
const RETRY: Duration = Duration::from_secs(10);
const MAX_SILENCE: Duration = Duration::from_secs(8);

struct Keys {
    tag: Tag,
    local: IceCreds,
    peer: IceCreds,
}

impl Keys {
    // The TLS exporter binds ICE integrity checks to this exact authenticated
    // connection. Only addresses travel in QUIC DATAGRAMs, never passwords.
    fn new(conn: &Connection, initiator: bool) -> Option<Self> {
        let mut tag = [0; 12];
        conn.export_keying_material(&mut tag, b"EXPORTER-Duplex-UDP-tag-v1", &[])
            .ok()?;
        let credentials = |client: bool| {
            let mut secret = [0; 32];
            conn.export_keying_material(&mut secret, b"EXPORTER-Duplex-ICE-v1", &[client as u8])
                .ok()?;
            let mut pass = String::with_capacity(64);
            for byte in secret {
                write!(pass, "{byte:02x}").ok()?;
            }
            let ufrag = pass.split_off(pass.len().saturating_sub(16));
            Some(IceCreds { ufrag, pass })
        };
        Some(Self {
            tag,
            local: credentials(initiator)?,
            peer: credentials(!initiator)?,
        })
    }

    fn agent(&self, controlling: bool, local: Candidates, remote: Candidates) -> IceAgent {
        let mut agent = IceAgent::new(self.local.clone());
        agent.set_controlling(controlling);
        agent.set_remote_credentials(self.peer.clone());
        agent.set_max_candidate_pairs(8);
        agent.set_initial_stun_rto(Duration::from_millis(200));
        agent.set_max_stun_rto(Duration::from_secs(1));
        agent.set_max_stun_retransmits(7);
        if let Ok(c) = Candidate::host(local.host, Protocol::Udp) {
            agent.add_local_candidate(c);
        }
        if let Some(addr) = local.mapped
            && let Ok(c) = Candidate::server_reflexive(addr, local.host, Protocol::Udp)
        {
            agent.add_local_candidate(c);
        }
        if usable(local.host, remote.host)
            && let Ok(c) = Candidate::host(remote.host, Protocol::Udp)
        {
            agent.add_remote_candidate(c);
        }
        if let Some(addr) = remote.mapped
            && usable(local.host, addr)
            && addr != remote.host
            && let Ok(c) = Candidate::server_reflexive(addr, remote.host, Protocol::Udp)
        {
            agent.add_remote_candidate(c);
        }
        agent
    }
}

struct Probe {
    ice: IceAgent,
    host: SocketAddr,
    next_tick: Instant,
    nominated: Option<SocketAddr>,
    last_response: Instant,
    last_ack: Instant,
    acks: u64,
}

impl Probe {
    fn new(ice: IceAgent, host: SocketAddr, now: Instant) -> Self {
        Self {
            ice,
            host,
            next_tick: now,
            nominated: None,
            last_response: now,
            last_ack: now,
            acks: 0,
        }
    }

    fn receive(&mut self, (source, data): Check, now: Instant) {
        if !usable(self.host, source) {
            return;
        }
        let Ok(message) = StunMessage::parse(&data) else {
            return;
        };
        let response = message.is_successful_binding_response();
        let accepted = self.ice.handle_packet(
            now,
            StunPacket {
                proto: Protocol::Udp,
                source,
                destination: self.host,
                message,
            },
        );
        if accepted && response && self.nominated == Some(source) {
            self.last_response = now;
        }
    }

    fn drive(&mut self, now: Instant, registration: &Registration<'_>) {
        if now >= self.next_tick {
            self.ice.handle_timeout(now);
        }
        while let Some(tx) = self.ice.poll_transmit() {
            if usable(tx.source, tx.destination) && tx.contents.len() <= MAX_CHECK {
                let _ =
                    registration
                        .paths
                        .send(CHECK, registration.tag, tx.destination, &tx.contents);
            }
        }
        while let Some(event) = self.ice.poll_event() {
            if let IceAgentEvent::NominatedSend {
                source,
                destination,
                ..
            } = event
                && usable(source, destination)
                && self.nominated != Some(destination)
            {
                self.nominated = Some(destination);
                self.last_response = now;
                self.last_ack = now;
            }
        }
        self.next_tick = self
            .ice
            .poll_timeout()
            .unwrap_or(now + Duration::from_secs(1));
    }

    fn route(&self) -> Option<SocketAddr> {
        self.nominated
            .filter(|addr| self.ice.has_viable_remote_candidate(*addr))
    }

    fn expired(&mut self, conn: &Connection, now: Instant) -> bool {
        if self.nominated.is_none() {
            return false;
        }
        // ICE probes run at most one second apart. QUIC also needs to acknowledge
        // our packets, even on networks where only small STUN messages get through.
        let acks = conn.stats().frame_rx.acks;
        if acks != self.acks {
            self.acks = acks;
            self.last_ack = now;
        }
        now.duration_since(self.last_response) >= Duration::from_secs(6)
            || now.duration_since(self.last_ack) >= MAX_SILENCE
    }
}

enum Input {
    Tick,
    Check(Check),
    Offer(u64, Candidates),
    Skip,
    Closed,
}

async fn next_input(
    checks: &async_channel::Receiver<Check>,
    offers: &Receiver<Bytes>,
    wake: Instant,
) -> Input {
    future::race(
        async {
            Timer::at(wake).await;
            Input::Tick
        },
        future::race(
            async {
                checks
                    .recv()
                    .await
                    .map(Input::Check)
                    .unwrap_or(Input::Closed)
            },
            async {
                let Ok(bytes) = offers.recv().await else {
                    return Input::Closed;
                };
                if let Ok(((OFFER, n, offer), [])) =
                    postcard::take_from_bytes::<([u8; 4], u64, Candidates)>(&bytes)
                {
                    return Input::Offer(n, offer);
                }
                Input::Skip
            },
        ),
    )
    .await
}

impl Node {
    /// Keep ICE alive for the lifetime of the application streams. No application
    /// future is polled until nomination or the initial direct-path deadline.
    pub(crate) async fn prefer_direct<T>(
        &self,
        conn: &Connection,
        initiator: bool,
        work: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        let pin = self
            .router
            .pin_for(conn.remote_address())
            .ok_or_else(|| anyhow::anyhow!("Missing rendezvous route"))?;
        // One datagram reader per connection, shared with the voice channel.
        let (offers_tx, offers) = async_channel::bounded::<Bytes>(32);
        self.spawn_datagram_demux(conn, Some(offers_tx));
        let (tx, rx) = async_channel::bounded(1);
        let session = async {
            future::race(
                async {
                    let _ = rx.recv().await;
                },
                async {
                    Timer::after(Duration::from_secs(2)).await;
                },
            )
            .await;
            work.await
        };
        future::race(session, async {
            self.punch(conn, pin, initiator, tx, offers).await;
            std::future::pending().await
        })
        .await
    }

    async fn punch(
        &self,
        conn: &Connection,
        pin: Pin,
        initiator: bool,
        ready: Sender<()>,
        offers: Receiver<Bytes>,
    ) {
        let virtual_addr = conn.remote_address();
        if conn.max_datagram_size().is_none() {
            return;
        }
        let Some(keys) = Keys::new(conn, initiator) else {
            return;
        };
        let paths = &self.router.paths;
        let (registration, incoming) = paths.register(pin, virtual_addr, keys.tag);
        let mut local = None;
        let mut remote = None;
        let mut selected = None;
        let mut probe = None;
        let mut next_offer = Instant::now();
        let mut retry_at = next_offer;
        let mut accept_change = next_offer;
        let mut seq = 0u64;
        let mut peer_seq = 0;

        loop {
            let now = Instant::now();
            if now >= next_offer {
                let current = *paths.local.read().unwrap_or_else(|e| e.into_inner());
                if local != current {
                    local = current;
                    retry_at = now;
                    if selected.is_none() {
                        probe = None;
                    }
                }
                if let Some(candidates) = local {
                    seq += 1;
                    if let Ok(bytes) = postcard::to_allocvec(&(OFFER, seq, candidates)) {
                        let _ = conn.send_datagram(bytes.into());
                    }
                }
                let interval = match seq {
                    0 => 100,
                    1 => 250,
                    2 => 750,
                    3 => 2000,
                    _ => 5000,
                };
                next_offer = now + Duration::from_millis(interval);
            }

            if let (Some(ours), Some(theirs)) = (local, remote)
                && now >= retry_at
                && (probe.is_none() || selected.is_none())
            {
                probe = Some(Probe::new(
                    keys.agent(initiator, ours, theirs),
                    ours.host,
                    now,
                ));
                retry_at = now + RETRY;
            }

            if let Some(active) = &mut probe {
                active.drive(now, &registration);
                if active.expired(conn, now) {
                    duplex_core::log_warn!(
                        "punch",
                        "Direct path expired for {virtual_addr} (nominated={:?})",
                        active.nominated
                    );
                    probe = None;
                    retry_at = now + RETRY;
                }
            }
            let route = probe.as_ref().and_then(Probe::route);
            if route != selected {
                selected = route;
                registration.select(route);
                match route {
                    Some(addr) => {
                        duplex_core::log_info!(
                            "punch",
                            "Route -> Direct ({addr}) for {virtual_addr}"
                        );
                        let _ = ready.try_send(());
                    }
                    None => {
                        duplex_core::log_warn!("punch", "Route -> Relay for {virtual_addr}");
                    }
                }
                (self.received)(Update::Relay);
                // Prompt an ACK on the new path even if Quinn is backing off.
                next_offer = now;
            }

            let wake = match &probe {
                Some(p) => next_offer.min(p.next_tick),
                None => next_offer,
            };
            match next_input(&incoming, &offers, wake).await {
                Input::Offer(n, offer) if n > peer_seq => {
                    peer_seq = n;
                    let now = Instant::now();
                    // Bound the rate at which a peer can restart candidate checks.
                    if remote != Some(offer) && now >= accept_change {
                        remote = Some(offer);
                        accept_change = now + Duration::from_millis(250);
                        retry_at = now;
                        if selected.is_none() {
                            probe = None;
                        }
                    }
                }
                Input::Check(check) => {
                    if let Some(active) = &mut probe {
                        active.receive(check, Instant::now());
                    }
                }
                Input::Closed => return,
                _ => {}
            }
        }
    }
}
