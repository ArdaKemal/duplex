use super::*;
use std::{
    collections::{HashMap, HashSet},
    sync::RwLock,
};

#[derive(Default)]
pub(super) struct Peers {
    pub connections: RwLock<HashMap<PeerId, Vec<Connection>>>,
    pub sources: RwLock<HashMap<PeerId, HashSet<blake3::Hash>>>,
    pub changed: Event,
    pub schedule: Event,
    pub mesh: mesh::Mesh,
}

impl Changes {
    pub(super) fn connection(&self, peer: PeerId) -> Option<Connection> {
        self.peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&peer)?
            .last()
            .cloned()
    }

    pub fn online(&self, peer: PeerId) -> bool {
        self.connection(peer).is_some()
    }

    pub fn online_peers(&self) -> Vec<PeerId> {
        self.peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }
}

pub(super) struct Online<'a> {
    node: &'a Node,
    peer: PeerId,
    session: usize,
}
impl Drop for Online<'_> {
    fn drop(&mut self) {
        let mut map = self
            .node
            .changes
            .peers
            .connections
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entries) = map.get_mut(&self.peer) {
            entries.retain(|c| c.stable_id() != self.session);
            if entries.is_empty() {
                map.remove(&self.peer);
            }
        }
        if map.contains_key(&self.peer) {
            return;
        }
        // Under the lock, so a reconnecting peer's new activity is not cleared.
        self.node.changes.clear_activity(self.peer);
        drop(map);
        self.node.schedule_peers();
        self.node
            .changes
            .peers
            .sources
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.peer);
        self.node.changes.clear_typing(self.peer);
        (self.node.received)(Update::Presence);
    }
}

impl Node {
    fn register(&self, peer: PeerId, c: &Connection, managed: bool) -> Result<Online<'_>> {
        let mut connections = self
            .changes
            .peers
            .connections
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if managed {
            ensure!(
                connections.len() < mesh::MAX_SESSIONS,
                "Workspace session limit reached"
            );
            ensure!(!connections.contains_key(&peer), "Peer already connected");
        }
        connections.entry(peer).or_default().push(c.clone());
        drop(connections);
        self.changes.peers.changed.notify(usize::MAX);
        self.schedule_peers();
        (self.received)(Update::Presence);
        Ok(Online {
            node: self,
            peer,
            session: c.stable_id(),
        })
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
                        node.session_ended("Peer session", &connection, &e);
                    }
                    return;
                }
                if relay_socket::is_virtual_addr(connection.remote_address()) {
                    connection.close(403u32.into(), b"rendezvous required");
                    return;
                }
                let pin = pubkey.pin();
                if !node.gov.is_trusted(&pin) {
                    connection.close(403u32.into(), b"untrusted");
                    return;
                }
                if let Err(e) = node.session(&connection, false).await {
                    node.session_ended("Inbound sync", &connection, &e);
                }
            }));
        }
    }

    /// Warns about a session that broke, but not when one side simply quit.
    fn session_ended(&self, what: &str, connection: &Connection, error: &anyhow::Error) {
        let goodbye = matches!(
            connection.close_reason(),
            Some(quinn::ConnectionError::ApplicationClosed(close)) if close.error_code == 0u8.into()
        );
        if !goodbye && !self.changes.peers.stopped() {
            duplex_core::log_warn!("session", "{what} ended: {error:#}");
        }
    }

    pub async fn connect(self: &Arc<Self>, addr: SocketAddr, pin: Pin) -> Result<()> {
        let virtual_peer = relay_socket::is_virtual_addr(addr);
        ensure!(self.gov.is_trusted(&pin), "Unknown peer");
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

    pub(super) async fn session(
        self: &Arc<Self>,
        connection: &Connection,
        initiator: bool,
    ) -> Result<()> {
        // Relay-routed connections get their datagram reader from
        // `prefer_direct`, where the punch task consumes the offers.
        if !relay_socket::is_virtual_addr(connection.remote_address()) {
            self.spawn_datagram_demux(connection, None);
        }
        let identity = connection
            .peer_identity()
            .and_then(|x| x.downcast::<Vec<CertificateDer<'static>>>().ok())
            .context("Missing peer key")?;
        let key = identity.first().context("Empty peer key")?;
        let pin = blake3::hash(key);
        ensure!(self.gov.is_trusted(&pin), "Peer authentication failed");
        let peer = peer_id(&pin);
        let me = peer_id(&self.identity.fingerprint());
        let mut reader = WorkspaceStore::open_existing(&self.path)?.known_as(me);
        let mut writer = WorkspaceStore::open_existing(&self.path)?.known_as(me);
        ensure!(peer != reader.peer(), "Local identity collision");
        let handshake = async {
            let (mut send, mut recv) = if initiator {
                connection.open_bi().await?
            } else {
                connection.accept_bi().await?
            };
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
            let cursor = self.exchange_checkpoints(&mut send, &mut recv, pin).await?;
            let mut output = connection.open_uni().await?;
            output.write_all(&[channel::GOVERNANCE]).await?;
            let mut input = connection.accept_uni().await?;
            let mut tag = [0; 1];
            input.read_exact(&mut tag).await?;
            ensure!(tag == [channel::GOVERNANCE], "Missing governance stream");
            let replication = self
                .exchange_cursors(&mut reader, &mut send, &mut recv)
                .await?;
            anyhow::Ok((send, recv, after, (cursor, output, input, replication)))
        };
        let (send, recv, after, governance) = crate::wire::with_timeout(
            Duration::from_secs(10),
            "Sync handshake timed out",
            handshake,
        )
        .await?;
        let _online = self.register(peer, connection, true)?;
        ensure!(self.gov.is_trusted(&pin), "Revoked before registration");
        self.send_initial_activity(connection).await;
        let (cursor, output, input, frontier) = governance;
        let replication =
            self.replicate(&mut writer, &mut reader, send, recv, pin, after, frontier);
        let sync = future::race(
            future::race(
                self.serve_bi(connection, peer),
                self.receive_uni(connection, peer),
            ),
            replication,
        );
        let result = future::race(
            sync,
            self.sync_governance(connection, pin, cursor, output, input),
        )
        .await;
        if !self.gov.is_trusted(&pin) {
            connection.close(403u32.into(), b"removed");
        }
        result
    }
}
