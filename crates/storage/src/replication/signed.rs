//! Signed change envelopes for device-to-device forwarding in managed workspaces.
use super::*;
use duplex_governance::{PublicKey, Signer};
use rusqlite::Transaction;

#[derive(Serialize, Deserialize)]
pub struct SignedChange {
    pub author: PublicKey,
    revision: i64,
    slot_signature: Vec<u8>,
    payload: Vec<u8>,
    signature: Vec<u8>,
}

fn digest(domain: &str, genesis: &[u8; 32], bytes: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key(domain);
    h.update(genesis);
    h.update(bytes);
    *h.finalize().as_bytes()
}

fn slot(genesis: &[u8; 32], revision: i64, id: Uuid) -> [u8; 32] {
    let mut input = [0; 24];
    input[..8].copy_from_slice(&revision.to_be_bytes());
    input[8..].copy_from_slice(id.as_bytes());
    digest("duplex/message-slot/v1", genesis, &input)
}

impl SignedChange {
    /// An envelope as it was kept in the `forwarded` table.
    pub(crate) fn stored(
        author: PublicKey,
        revision: i64,
        slot_signature: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> Self {
        Self {
            author,
            revision,
            slot_signature,
            payload,
            signature,
        }
    }

    pub fn sign(mut change: Change, genesis: &[u8; 32], signer: &Signer) -> Result<Self> {
        let revision = change.revision;
        // Journal entries refer to the current message row. Sign the actual
        // snapshot revision separately from the position being filled.
        change.revision = change.snapshot.unwrap_or(revision);
        let payload = serde_json::to_vec(&change).map_err(|_| Error::Invalid)?;
        let signature = signer.sign(&digest("duplex/change/v1", genesis, &payload));
        let slot_signature = change
            .message
            .as_ref()
            .map(|m| signer.sign(&slot(genesis, revision, m.id)))
            .unwrap_or_default();
        Ok(Self {
            author: signer.public_key(),
            revision,
            slot_signature,
            payload,
            signature,
        })
    }

    pub(crate) fn verify(&self, genesis: &[u8; 32]) -> Result<Change> {
        self.author
            .verify(
                &digest("duplex/change/v1", genesis, &self.payload),
                &self.signature,
            )
            .map_err(|_| Error::Invalid)?;
        let mut change: Change =
            serde_json::from_slice(&self.payload).map_err(|_| Error::Invalid)?;
        if self.revision <= 0 || self.revision > change.revision {
            return Err(Error::Invalid);
        }
        if let Some(m) = &change.message {
            self.author
                .verify(&slot(genesis, self.revision, m.id), &self.slot_signature)
                .map_err(|_| Error::Invalid)?;
            // A newer signed snapshot of the same message can fill its earlier
            // slot. This prevents retaining old text and deleted attachments.
            change.snapshot = Some(change.revision);
            change.revision = self.revision;
        } else if self.revision != change.revision || !self.slot_signature.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(change)
    }

    pub(super) fn cache(
        &self,
        tx: &Transaction<'_>,
        peer: PeerId,
        change: &Change,
    ) -> Result<bool> {
        let message = change.message.as_ref().map(|m| m.id);
        if let Some(id) = message {
            let current:Option<i64>=tx.query_row(
                "SELECT snapshot FROM forwarded WHERE peer=? AND message=? AND payload IS NOT NULL",
                params![peer.0,id],|row|row.get(0)).optional()?;
            if current.is_some() && current >= change.snapshot {
                tx.execute(
                    "INSERT INTO forwarded(peer,revision,message,slot_signature) VALUES(?,?,?,?)",
                    params![peer.0, self.revision, id, self.slot_signature],
                )?;
                return Ok(false);
            }
            tx.execute("UPDATE forwarded SET payload=NULL,signature=NULL WHERE peer=? AND message=? AND payload IS NOT NULL",params![peer.0,id])?;
        }
        tx.execute("INSERT INTO forwarded(peer,revision,message,slot_signature,snapshot,payload,signature) VALUES(?,?,?,?,?,?,?)",
            params![peer.0,self.revision,message,self.slot_signature,change.snapshot,self.payload,self.signature])?;
        Ok(true)
    }
}

impl WorkspaceStore {
    pub fn cursors(&self) -> Result<Vec<(PeerId, i64)>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT peer,revision FROM received")?;
        Ok(stmt
            .query_map([], |r| Ok((PeerId(r.get(0)?), r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn forwarded(&self, author: PublicKey, revision: i64) -> Result<Option<SignedChange>> {
        Ok(self.db.prepare_cached("SELECT f.slot_signature,coalesce(f.payload,m.payload),coalesce(f.signature,m.signature)
            FROM forwarded f LEFT JOIN forwarded m ON f.payload IS NULL AND m.peer=f.peer AND m.message=f.message AND m.payload IS NOT NULL
            WHERE f.peer=? AND f.revision=?")?.query_row(params![author.peer_id().0,revision],|r|
            Ok(SignedChange{author,revision,slot_signature:r.get(0)?,payload:r.get(1)?,signature:r.get(2)?})
        ).optional()?)
    }

    /// The caller authorizes the origin against current membership. Verification
    /// binds the exact serialized payload to that origin and workspace.
    pub fn apply_signed(
        &mut self,
        genesis: &[u8; 32],
        envelope: &SignedChange,
    ) -> Result<Option<bool>> {
        let change = envelope.verify(genesis)?;
        self.apply_inner(envelope.author.peer_id(), change, Some(envelope))
    }

    /// Advances past one change that could not be applied, keeping its raw
    /// envelope forwardable so later revisions from the same author still
    /// apply in order. Only the next expected revision can be skipped.
    pub fn skip_signed(&mut self, envelope: &SignedChange) -> Result<bool> {
        let peer = envelope.author.peer_id();
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let last: i64 = tx
            .query_row(
                "SELECT revision FROM received WHERE peer=?",
                [peer.0],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        if envelope.revision != last + 1 {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO forwarded(peer,revision,slot_signature,payload,signature) VALUES(?,?,?,?,?)",
            params![
                peer.0,
                envelope.revision,
                envelope.slot_signature,
                envelope.payload,
                envelope.signature
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO received VALUES(?,?)",
            params![peer.0, envelope.revision],
        )?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signatures_reject_tampering_and_cross_workspace_replays() -> anyhow::Result<()> {
        let (alice, _) = Signer::generate()?;
        let (bob, _) = Signer::generate()?;
        let source = WorkspaceStore::open(":memory:")?;
        let mut sink = WorkspaceStore::open(":memory:")?;
        let root = [1; 32];
        let change = source.next_change(0)?.unwrap();
        let mut packet = SignedChange::sign(change, &root, &alice)?;
        assert!(sink.apply_signed(&[2; 32], &packet).is_err());
        packet.author = bob.public_key();
        assert!(sink.apply_signed(&root, &packet).is_err());
        packet.author = alice.public_key();
        packet.payload[0] ^= 1;
        assert!(sink.apply_signed(&root, &packet).is_err());
        assert_eq!(sink.cursor(alice.peer_id())?, 0);
        packet.payload[0] ^= 1;
        assert!(sink.apply_signed(&root, &packet)?.is_some());
        assert!(sink.apply_signed(&root, &packet)?.is_none());
        assert_eq!(sink.cursor(alice.peer_id())?, 1);
        Ok(())
    }

    #[test]
    fn forwarded_tombstone_replaces_bytes_but_preserves_revision_order() -> anyhow::Result<()> {
        let (alice, _) = Signer::generate()?;
        let source = WorkspaceStore::open(":memory:")?;
        let mut middle = WorkspaceStore::open(":memory:")?;
        let mut dest = WorkspaceStore::open(":memory:")?;
        let id = Uuid::new_v4();
        source.db.execute(
            "INSERT INTO messages(id,channel,author,body)
            SELECT ?,id,?,'deleted text' FROM channels LIMIT 1",
            params![id, source.peer.0],
        )?;
        let root = [2; 32];
        for n in 1..=3 {
            if n == 3 {
                source.db.execute(
                    "UPDATE messages SET body='',deleted=unixepoch() WHERE id=?",
                    [id],
                )?;
            }
            let change = source.next_change(n - 1)?.unwrap();
            middle.apply_signed(&root, &SignedChange::sign(change, &root, &alice)?)?;
        }
        let count: i64 = middle.db.query_row(
            "SELECT count(*) FROM forwarded WHERE message=? AND payload IS NOT NULL",
            [id],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        for n in 1..=3 {
            let mut packet = middle.forwarded(alice.public_key(), n)?.unwrap();
            assert!(!String::from_utf8_lossy(&packet.payload).contains("deleted text"));
            if n == 2 {
                packet.revision = 1;
                assert!(packet.verify(&root).is_err());
                packet.revision = 2;
            }
            dest.apply_signed(&root, &packet)?;
        }
        assert_eq!(dest.cursor(alice.peer_id())?, 3);
        Ok(())
    }

    #[test]
    fn stale_snapshot_on_another_path_cannot_replace_a_deletion() -> anyhow::Result<()> {
        let (alice, _) = Signer::generate()?;
        let source = WorkspaceStore::open(":memory:")?;
        let mut dest = WorkspaceStore::open(":memory:")?;
        let root = [4; 32];
        let id = Uuid::new_v4();
        source.db.execute(
            "INSERT INTO messages(id,channel,author,body)
            SELECT ?,id,?,'first' FROM channels LIMIT 1",
            params![id, source.peer.0],
        )?;
        source
            .db
            .execute("UPDATE messages SET body='edit' WHERE id=?", [id])?;
        let packet =
            |n: i64| SignedChange::sign(source.next_change(n - 1)?.unwrap(), &root, &alice);
        let stale = packet(3)?;
        source.db.execute(
            "UPDATE messages SET body='',deleted=unixepoch() WHERE id=?",
            [id],
        )?;
        dest.apply_signed(&root, &packet(1)?)?;
        dest.apply_signed(&root, &packet(2)?)?;
        assert_eq!(dest.apply_signed(&root, &stale)?, Some(false));
        assert_eq!(dest.apply_signed(&root, &packet(4)?)?, Some(false));
        for n in 2..=4 {
            let msg = dest
                .forwarded(alice.public_key(), n)?
                .unwrap()
                .verify(&root)?
                .message
                .unwrap();
            assert!(msg.deleted.is_some() && msg.body.is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_deletion_an_old_peer_cannot_see_does_not_hide_the_project() -> anyhow::Result<()> {
        let mut source = WorkspaceStore::open(":memory:")?;
        let mut sink = WorkspaceStore::open(":memory:")?;
        // As an older build sees it: the deletion field is simply absent.
        let without_deletion = |change: Change| -> Change {
            let mut value = serde_json::to_value(&change).unwrap();
            value.as_object_mut().unwrap().remove("project_deleted");
            serde_json::from_value(value).unwrap()
        };
        source.create_project("Engine")?;
        for n in 1..=2 {
            let change = source.next_change(n - 1)?.unwrap();
            sink.apply(source.peer, without_deletion(change))?;
        }
        let project = source.projects()?[0].id;
        source.delete_project(project)?;
        let change = source.next_change(2)?.unwrap();
        assert_eq!(change.project_deleted, Some(true));
        sink.apply(source.peer, without_deletion(change))?;
        assert_eq!(sink.projects()?.len(), 1);
        Ok(())
    }
}
