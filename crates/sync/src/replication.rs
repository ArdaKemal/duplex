//! Managed workspaces replicate signed metadata over a sparse peer graph.
use super::*;
use duplex_storage::replication::SignedChange;
use std::collections::{HashMap, HashSet};

pub(super) struct Frontier {
    root: [u8; 32],
    received: HashMap<PeerId, i64>,
    /// Peers the remote device was directly connected to at exchange time.
    /// Its authors' changes arrive from them directly, so forwarding them
    /// again from here would only duplicate traffic.
    peers: HashSet<PeerId>,
}

use crate::wire::{read_frame_into, write_frame};

impl Node {
    pub(super) async fn exchange_cursors(
        &self,
        db: &mut WorkspaceStore,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) -> Result<Frontier> {
        // Version 2: author cursors, then the sender's directly connected
        // peers so the receiver can avoid re-forwarding changes the authors
        // will deliver themselves.
        let cursors = db.cursors()?;
        let mut payload = vec![2u8];
        payload.extend_from_slice(&(cursors.len() as u32).to_be_bytes());
        for (id, revision) in cursors {
            payload.extend_from_slice(id.0.as_bytes());
            payload.extend_from_slice(&revision.to_be_bytes());
        }
        let peers: Vec<PeerId> = self
            .changes
            .peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        payload.extend_from_slice(&(peers.len() as u32).to_be_bytes());
        for id in peers {
            payload.extend_from_slice(id.0.as_bytes());
        }
        write_frame(send, &payload, MAX_FRAME).await?;
        read_frame_into(recv, &mut payload, MAX_FRAME).await?;
        ensure!(
            payload.len() >= 9 && payload[0] == 2,
            "Invalid author frontier"
        );
        let author_count = u32::from_be_bytes(payload[1..5].try_into()?) as usize;
        let Some(authors_end) = author_count
            .checked_mul(24)
            .and_then(|n| n.checked_add(5))
            .and_then(|end| end.checked_add(4).map(|_| end))
        else {
            anyhow::bail!("Invalid author frontier");
        };
        ensure!(payload.len() >= authors_end + 4, "Invalid author frontier");
        let peer_count =
            u32::from_be_bytes(payload[authors_end..authors_end + 4].try_into()?) as usize;
        let Some(expected_len) = peer_count.checked_mul(16).and_then(|n| {
            authors_end
                .checked_add(4)
                .and_then(|start| start.checked_add(n))
        }) else {
            anyhow::bail!("Invalid author frontier");
        };
        ensure!(payload.len() == expected_len, "Invalid author frontier");
        let mut received = HashMap::new();
        for entry in payload[5..authors_end].chunks(24) {
            let id = PeerId(Uuid::from_bytes(entry[..16].try_into()?));
            let rev = i64::from_be_bytes(entry[16..].try_into()?);
            ensure!(
                rev >= 0 && received.insert(id, rev).is_none(),
                "Invalid author cursor"
            );
        }
        let mut peers = HashSet::new();
        for entry in payload[authors_end + 4..].chunks(16) {
            let id = PeerId(Uuid::from_bytes(entry.try_into()?));
            ensure!(peers.insert(id), "Invalid author frontier");
        }
        let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
        let root = ledger
            .events()
            .first()
            .context("Empty governance ledger")?
            .hash;
        Ok(Frontier {
            root,
            received,
            peers,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn replicate(
        &self,
        writer: &mut WorkspaceStore,
        reader: &mut WorkspaceStore,
        mut send: SendStream,
        mut recv: RecvStream,
        pin: Pin,
        mut after: i64,
        mut frontier: Frontier,
    ) -> Result<()> {
        let peer = peer_id(&pin);
        let root = frontier.root;
        let outgoing = async move {
            loop {
                let wake = self.changes.revisions.listen();
                // The connection outlives a removal until the peer has read about it.
                if !self.gov.is_trusted(&pin) {
                    return std::future::pending().await;
                }
                let mut work = false;
                // Interleave local work with bounded catch-up batches for other authors.
                for _ in 0..32 {
                    let Some(change) = writer.next_change(after)? else {
                        break;
                    };
                    after = change.revision;
                    let data = postcard::to_allocvec(&SignedChange::sign(
                        change,
                        &root,
                        self.identity.signer(),
                    )?)?;
                    write_frame(&mut send, &data, MAX_FRAME).await?;
                    work = true;
                }
                {
                    let state = &mut frontier;
                    for (id, head) in writer.cursors()? {
                        if id == peer || state.peers.contains(&id) {
                            continue;
                        }
                        let cursor = state.received.entry(id).or_default();
                        if *cursor >= head {
                            continue;
                        }
                        // Forward historical changes of known devices too, not
                        // only currently active ones, so late joiners still
                        // receive messages posted before a revocation.
                        let Some(author) = self.known_author(id) else {
                            continue;
                        };
                        for _ in 0..32 {
                            if *cursor >= head {
                                break;
                            }
                            let Some(packet) = writer.forwarded(author, *cursor + 1)? else {
                                break;
                            };
                            write_frame(&mut send, &postcard::to_allocvec(&packet)?, MAX_FRAME)
                                .await?;
                            *cursor += 1;
                            work = true;
                        }
                    }
                }
                if !work {
                    wake.await;
                }
            }
        };
        let incoming = async move {
            let mut frame = Vec::new();
            loop {
                read_frame_into(&mut recv, &mut frame, MAX_FRAME).await?;
                let changed = {
                    let packet: SignedChange = match postcard::from_bytes(&frame) {
                        Ok(packet) => packet,
                        Err(e) => {
                            duplex_core::log_warn!(
                                "replication",
                                "Skipping undecodable change: {e:#}"
                            );
                            continue;
                        }
                    };
                    let author = packet.author;
                    if author == self.identity.public_key() {
                        continue;
                    }
                    // Reject changes arriving from a connected peer that has
                    // already been revoked (e.g. during the revocation flush
                    // window) without tearing down the stream before governance
                    // finishes delivering the removal.
                    if self
                        .gov
                        .ledger
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .state()
                        .member_by_peer(peer)
                        .is_none()
                    {
                        continue;
                    }
                    // The membership stream may arrive behind metadata on another stream.
                    let wake = self.gov.changed.listen();
                    if self
                        .gov
                        .ledger
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .state()
                        .device_for_peer(author.peer_id())
                        .is_none()
                    {
                        future::race(
                            async {
                                wake.await;
                            },
                            async {
                                Timer::after(Duration::from_secs(5)).await;
                            },
                        )
                        .await;
                    }
                    // Known devices include revoked ones: their signed history
                    // stays valid, and late joiners still need it. Unknown
                    // origins are skipped (the cursor does not advance, so a
                    // reconnect resends once governance catches up).
                    if self.known_author(author.peer_id()) != Some(author) {
                        duplex_core::log_warn!(
                            "replication",
                            "Skipping change from unknown author"
                        );
                        continue;
                    }
                    if self
                        .gov
                        .ledger
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .state()
                        .is_replicant_device(&author)
                    {
                        duplex_core::log_warn!(
                            "replication",
                            "Skipping change authored by replicant"
                        );
                        continue;
                    }
                    match reader.apply_signed(&root, &packet) {
                        Ok(Some(changed)) => changed,
                        Ok(None) => continue,
                        Err(e) => {
                            duplex_core::log_warn!(
                                "replication",
                                "Skipping unapplyable change: {e:#}"
                            );
                            // Advance past a permanently invalid change so
                            // later revisions from this author can apply and
                            // the session survives; transient errors retry
                            // on reconnect.
                            if matches!(e, duplex_storage::Error::Invalid) {
                                let _ = reader.skip_signed(&packet);
                            }
                            continue;
                        }
                    }
                };
                if changed {
                    (self.received)(Update::Chat);
                }
                self.changes.wake();
            }
        };
        future::race(outgoing, incoming).await
    }

    /// Any device present in the governance history, active or revoked.
    pub(super) fn known_author(&self, id: PeerId) -> Option<PublicKey> {
        self.gov
            .ledger
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            .device_for_peer(id)
    }
}
