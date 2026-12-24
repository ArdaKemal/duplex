use super::*;

// Checkpoints summarize a verified canonical prefix, including concurrent
// branches. A matching last event alone would not prove a common prefix.
const BATCH: usize = 64;
pub(crate) type Checkpoint = (usize, [u8; 32]);

fn checkpoints(ledger: &Ledger, end: usize) -> Vec<Checkpoint> {
    let mut result = Vec::new();
    let mut n = end;
    let mut step = 1usize;
    while n > 0 {
        if let Some(checkpoint) = ledger.checkpoint(n) {
            result.push((n, checkpoint));
        }
        if n == 1 {
            break;
        }
        n = n.saturating_sub(step).max(1);
        step = step.saturating_mul(2);
    }
    result
}

fn common(ledger: &Ledger, remote: &[Checkpoint]) -> usize {
    remote
        .iter()
        .filter(|(n, h)| ledger.checkpoint(*n) == Some(*h))
        .map(|c| c.0)
        .max()
        .unwrap_or(0)
}

async fn send_batch(send: &mut SendStream, events: &[Event]) -> Result<()> {
    let mut pending = vec![events];
    while let Some(batch) = pending.pop() {
        let data = serde_json::to_vec(batch)?;
        if data.len() > MAX_JOIN_FRAME {
            ensure!(batch.len() > 1, "Governance event exceeds frame limit");
            let (left, right) = batch.split_at(batch.len() / 2);
            pending.push(right);
            pending.push(left);
        } else {
            crate::wire::write_frame(send, &data, MAX_JOIN_FRAME).await?;
        }
    }
    Ok(())
}

async fn read_batch(recv: &mut RecvStream) -> Result<Vec<Event>> {
    let events: Vec<Event> = crate::wire::read_json_frame(recv, MAX_JOIN_FRAME).await?;
    ensure!(events.len() <= BATCH, "Governance batch too large");
    Ok(events)
}

pub(super) async fn read_accepted(recv: &mut RecvStream, owner: Pin) -> Result<Ledger> {
    let mut ledger = Ledger::from_events_anchored(read_batch(recv).await?, owner)?;
    loop {
        let batch = read_batch(recv).await?;
        if batch.is_empty() {
            return Ok(ledger);
        }
        ensure!(
            !ledger.merge(batch)?.is_empty(),
            "Duplicate governance batch"
        );
    }
}

impl Node {
    pub(super) async fn send_accepted(&self, send: &mut SendStream) -> Result<()> {
        crate::wire::write_json_frame(send, &JoinWireReply::Accepted, MAX_JOIN_FRAME).await?;
        let (count, root) = {
            let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
            let n = ledger.events().len();
            (n, ledger.checkpoint(n))
        };
        for offset in (0..count).step_by(BATCH) {
            let chunk = {
                let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
                ensure!(
                    ledger.checkpoint(count) == root,
                    "History reordered during join"
                );
                ledger.events()[offset..offset.saturating_add(BATCH).min(count)].to_vec()
            };
            send_batch(send, &chunk).await?;
        }
        send_batch(send, &[]).await
    }

    pub(crate) async fn exchange_checkpoints(
        &self,
        send: &mut SendStream,
        recv: &mut RecvStream,
        pin: Pin,
    ) -> Result<Vec<Checkpoint>> {
        let ours = {
            let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
            checkpoints(&ledger, ledger.events().len())
        };
        crate::wire::write_json_frame(send, &ours, MAX_JOIN_FRAME).await?;
        let theirs: Vec<Checkpoint> = crate::wire::read_json_frame(recv, MAX_JOIN_FRAME).await?;
        ensure!(theirs.len() <= 66, "Invalid checkpoint list");
        let matched = {
            let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
            ensure!(
                ledger.state().is_active_pin(&pin),
                "Peer is not an active member"
            );
            common(&ledger, &theirs)
        };
        ensure!(matched > 0, "No common governance genesis");
        // The remote can match our exact head even when its own sparse list
        // does not include that position. Keep the actual verified digests
        // across awaits in case another session inserts a concurrent branch.
        send.write_all(&(matched as u64).to_be_bytes()).await?;
        let mut count = [0; 8];
        recv.read_exact(&mut count).await?;
        let confirmed = usize::try_from(u64::from_be_bytes(count))?;
        let confirmed = ours
            .iter()
            .find(|(n, _)| *n == confirmed)
            .context("Unadvertised checkpoint")?;
        let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
        let cursor = common(&ledger, &theirs).max(common(&ledger, std::slice::from_ref(confirmed)));
        ensure!(cursor > 0, "Governance genesis changed");
        Ok(checkpoints(&ledger, cursor))
    }

    pub(crate) async fn sync_governance(
        self: &Arc<Self>,
        connection: &Connection,
        pin: Pin,
        mut sent: Vec<Checkpoint>,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let transmit = async {
            loop {
                let wake = self.gov.changed.listen();
                let (authorized, chunk) = {
                    let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
                    let authorized = self.gov.authorized(ledger.state(), &pin);
                    let cursor = common(&ledger, &sent);
                    ensure!(cursor > 0, "Governance genesis changed");
                    let end = cursor.saturating_add(BATCH).min(ledger.events().len());
                    let chunk = ledger.events()[cursor..end].to_vec();
                    sent = checkpoints(&ledger, end);
                    (authorized, chunk)
                };
                if !chunk.is_empty() {
                    send_batch(&mut send, &chunk).await?;
                }
                if !authorized {
                    if chunk.is_empty() {
                        let _ = send.finish();
                        // Closing discards what the peer received but did not read yet,
                        // so it is the peer that hangs up, once it knows.
                        let _ = crate::wire::with_timeout(
                            Duration::from_secs(2),
                            "Revocation flush timed out",
                            async {
                                connection.closed().await;
                                Ok(())
                            },
                        )
                        .await;
                        anyhow::bail!("Peer revoked");
                    }
                    continue;
                }
                if chunk.is_empty() {
                    wake.await;
                }
            }
        };
        let receive = async {
            let mut db = WorkspaceStore::open_existing(&self.path)?;
            loop {
                let batch = read_batch(&mut recv).await?;
                ensure!(!batch.is_empty(), "Empty governance delta");
                if let Err(e) = self.receive_events(pin, batch, &mut db)
                    && self.gov.is_trusted(&pin)
                {
                    return Err(e);
                }
                // What crossed paths with a removal is refused, but the peer still has to
                // hear of the removal.
            }
        };
        future::race(transmit, receive).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duplex_governance::Signer;

    #[test]
    fn divergent_prefixes_converge_then_resume_at_head() -> Result<()> {
        let (owner, _) = Signer::generate()?;
        let mut left = Ledger::create_genesis(&owner, Uuid::new_v4(), "Test", "Owner", "Desktop")?;
        let mut right = left.clone();
        let rename = |name: &str| Action::SetDisplayName {
            user: UserId(owner.public_key()),
            display_name: name.into(),
        };
        let l = left.append(&owner, rename("Alice"))?;
        let r = right.append(&owner, rename("Bob"))?;
        assert_eq!(common(&left, &checkpoints(&right, 2)), 1);
        left.merge(vec![r])?;
        right.merge(vec![l])?;
        assert_eq!(common(&left, &checkpoints(&right, 3)), 3);
        assert_eq!(left.events(), right.events());
        let tail = left.append(&owner, rename("Carol"))?;
        let index = common(&left, &checkpoints(&right, 3));
        assert_eq!(&left.events()[index..], &[tail]);
        Ok(())
    }
}
