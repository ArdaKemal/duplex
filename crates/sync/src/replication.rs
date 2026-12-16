//! Managed workspaces replicate signed metadata over a sparse peer graph.
//! Standalone pairs have separate roots and only exchange their own changes.
use super::*;
use duplex_storage::replication::SignedChange;
use std::collections::HashMap;

pub(super) struct Frontier {
    root: [u8; 32],
    received: HashMap<PeerId, i64>,
}

async fn write_frame(send: &mut SendStream, data: &[u8]) -> Result<()> {
    ensure!(
        !data.is_empty() && data.len() <= MAX_FRAME,
        "Metadata frame too large"
    );
    send.write_all(&(data.len() as u32).to_be_bytes()).await?;
    send.write_all(data).await?;
    Ok(())
}

async fn read_frame(recv: &mut RecvStream, buf: &mut Vec<u8>) -> Result<()> {
    let mut len = [0; 4];
    recv.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!((1..=MAX_FRAME).contains(&n), "Invalid metadata size");
    buf.resize(n, 0);
    recv.read_exact(buf).await?;
    Ok(())
}

impl Node {
    pub(super) async fn exchange_cursors(
        &self,
        db: &mut WorkspaceStore,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) -> Result<Frontier> {
        let mut cursors = Vec::new();
        for (id, revision) in db.cursors()? {
            cursors.extend_from_slice(id.0.as_bytes());
            cursors.extend_from_slice(&revision.to_be_bytes());
        }
        // Version byte keeps an empty frontier a valid frame.
        cursors.push(1);
        write_frame(send, &cursors).await?;
        read_frame(recv, &mut cursors).await?;
        ensure!(
            cursors.pop() == Some(1) && cursors.len() % 24 == 0,
            "Invalid author frontier"
        );
        let mut received = HashMap::new();
        for entry in cursors.chunks_exact(24) {
            let id = PeerId(Uuid::from_bytes(entry[..16].try_into()?));
            let rev = i64::from_be_bytes(entry[16..].try_into()?);
            ensure!(
                rev >= 0 && received.insert(id, rev).is_none(),
                "Invalid author cursor"
            );
        }
        let root = self.gov.ledger.read().unwrap().events()[0].hash;
        Ok(Frontier { root, received })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn replicate(
        &self,
        writer: &mut WorkspaceStore,
        reader: &mut WorkspaceStore,
        mut send: SendStream,
        mut recv: RecvStream,
        peer: PeerId,
        mut after: i64,
        mut frontier: Option<Frontier>,
    ) -> Result<()> {
        let root = frontier.as_ref().map(|v| v.root);
        let outgoing = async move {
            loop {
                let wake = self.changes.revisions.listen();
                let mut work = false;
                // Interleave local work with bounded catch-up batches for other authors.
                for _ in 0..32 {
                    let Some(change) = writer.next_change(after)? else {
                        break;
                    };
                    after = change.revision;
                    let data = if let Some(root) = root {
                        postcard::to_allocvec(&SignedChange::sign(
                            change,
                            &root,
                            self.identity.signer(),
                        )?)?
                    } else {
                        serde_json::to_vec(&change)?
                    };
                    write_frame(&mut send, &data).await?;
                    work = true;
                }
                if let Some(state) = &mut frontier {
                    for (id, head) in writer.cursors()? {
                        if id == peer {
                            continue;
                        }
                        let cursor = state.received.entry(id).or_default();
                        if *cursor >= head {
                            continue;
                        }
                        let Some(author) = self.active_author(id) else {
                            continue;
                        };
                        for _ in 0..32 {
                            if *cursor >= head {
                                break;
                            }
                            let Some(packet) = writer.forwarded(author, *cursor + 1)? else {
                                break;
                            };
                            write_frame(&mut send, &postcard::to_allocvec(&packet)?).await?;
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
                read_frame(&mut recv, &mut frame).await?;
                let changed = if let Some(root) = root {
                    let packet: SignedChange = postcard::from_bytes(&frame)?;
                    let author = packet.author;
                    if author == self.identity.public_key() {
                        continue;
                    }
                    // The membership stream may arrive behind metadata on another stream.
                    let wake = self.gov.changed.listen();
                    if self
                        .gov
                        .ledger
                        .read()
                        .unwrap()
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
                    if self.active_author(author.peer_id()) != Some(author) {
                        ensure!(
                            self.gov
                                .ledger
                                .read()
                                .unwrap()
                                .state()
                                .device_for_peer(author.peer_id())
                                .is_some(),
                            "Unknown metadata origin"
                        );
                        continue;
                    }
                    let Some(changed) = reader.apply_signed(&root, &packet)? else {
                        continue;
                    };
                    changed
                } else {
                    reader.apply(peer, serde_json::from_slice(&frame)?)?
                };
                if changed {
                    (self.received)(Update::Chat);
                }
                self.changes.wake();
            }
        };
        future::race(outgoing, incoming).await
    }

    pub(super) fn active_author(&self, id: PeerId) -> Option<PublicKey> {
        let ledger = self.gov.ledger.read().unwrap();
        let state = ledger.state();
        let key = state.device_for_peer(id)?;
        state.user_for_device(&key).map(|_| key)
    }
}
