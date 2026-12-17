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
            .unwrap()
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
            .unwrap()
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
        let mut map = self.node.changes.peers.connections.write().unwrap();
        if let Some(entries) = map.get_mut(&self.peer) {
            entries.retain(|c| c.stable_id() != self.session);
            if entries.is_empty() {
                map.remove(&self.peer);
            }
        }
        if map.contains_key(&self.peer) {
            return;
        }
        drop(map);
        self.node.schedule_peers();
        self.node
            .changes
            .peers
            .sources
            .write()
            .unwrap()
            .remove(&self.peer);
        self.node.changes.clear_typing(self.peer);
        self.node.changes.clear_activity(self.peer);
        (self.node.received)(Update::Presence);
    }
}

impl Node {
    fn register(&self, peer: PeerId, c: &Connection, managed: bool) -> Result<Online<'_>> {
        let mut connections = self.changes.peers.connections.write().unwrap();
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
                        duplex_core::log_warn!("session", "Peer session ended: {e:#}");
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
                    duplex_core::log_warn!("session", "Inbound sync ended: {e:#}");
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

    pub(super) async fn session(
        self: &Arc<Self>,
        connection: &Connection,
        initiator: bool,
    ) -> Result<()> {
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
        let mut reader = WorkspaceStore::open_existing(&self.path)?.known_as(me);
        let mut writer = WorkspaceStore::open_existing(&self.path)?.known_as(me);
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
                let replication = self
                    .exchange_cursors(&mut reader, &mut send, &mut recv)
                    .await?;
                Some((cursor, output, input, replication))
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
        let _online = self.register(peer, connection, governance.is_some())?;
        ensure!(self.gov.is_trusted(&pin), "Revoked before registration");
        self.send_initial_activity(connection).await;
        let (frontier, governance) = match governance {
            Some((cursor, output, input, frontier)) => {
                (Some(frontier), Some((cursor, output, input)))
            }
            None => (None, None),
        };
        let replication =
            self.replicate(&mut writer, &mut reader, send, recv, peer, after, frontier);
        let sync = future::race(
            future::race(
                self.serve_files(connection),
                self.receive_uni(connection, peer),
            ),
            replication,
        );
        if let Some((cursor, output, input)) = governance {
            future::race(sync, self.sync_governance(pin, cursor, output, input)).await
        } else {
            sync.await
        }
    }
}
