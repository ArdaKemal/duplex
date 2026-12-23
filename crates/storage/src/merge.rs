//! A merge is a new local version that descends from both reviewed heads.
use super::ledger::{Entry, Ledger, normalize};
use super::versions::Version;
use super::{WorkspaceStore, Clock, Error, ProjectFile, Result};
use duplex_core::ProjectId;
use duplex_files::{
    ApplyOutcome, Hash, Store, apply_atomic_bytes,
    diff::{self, Comparison, MAX_DIFF_BYTES, Merge},
    hash_bytes, hash_file, safe_join,
};
use rusqlite::{TransactionBehavior::Immediate, params};
use std::io::Read;

fn checked(mut input: impl Read, hash: Hash, size: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(size as usize);
    input.by_ref().take(size + 1).read_to_end(&mut bytes).map_err(anyhow::Error::from)?;
    if bytes.len() as u64 != size || hash_bytes(&bytes) != hash {
        return Err(Error::Changed);
    }
    Ok(bytes)
}

impl Ledger<'_> {
    pub(super) fn reviewed(&self, file: &ProjectFile) -> Result<Entry> {
        let entry = self.entry(&file.path)?.ok_or(Error::Changed)?;
        let ours = entry.heads.current().ok_or(Error::Changed)?;
        let theirs = entry.heads.rival(self.me).ok_or(Error::Changed)?;
        let remote = file.conflict.as_ref().ok_or(Error::Changed)?;
        if file.hash != ours.hash || remote.remote_hash != theirs.hash
            || file.size != ours.size || remote.remote_size != theirs.size
        {
            return Err(Error::Changed);
        }
        Ok(entry)
    }

    fn ancestor(&self, path: &str, entry: &Entry, store: &Store) -> Result<Option<Vec<u8>>> {
        let ours = &entry.heads.current().ok_or(Error::Changed)?.clock;
        let theirs = &entry.heads.rival(self.me).ok_or(Error::Changed)?.clock;
        let mut statement = self.tx.prepare_cached(
            "SELECT hash, size, clock FROM file_bases WHERE project=? AND path=? ORDER BY id DESC"
        )?;
        let mut rows = statement.query(params![self.project, path])?;
        while let Some(row) = rows.next()? {
            let clock: Clock = serde_json::from_str(&row.get::<_, String>(2)?).map_err(|_| Error::Invalid)?;
            if ours.includes(&clock) && theirs.includes(&clock) {
                let hash = Hash::from_bytes(row.get(0)?);
                let size: u64 = row.get(1)?;
                // Never substitute an older base for a missing newer one.
                return match store.open(hash, size) {
                    Ok(blob) if size <= MAX_DIFF_BYTES => Ok(Some(checked(blob, hash, size)?)),
                    _ => Ok(None),
                };
            }
        }
        Ok(None)
    }
}

struct Inputs {
    base: Option<Vec<u8>>,
    local: Vec<u8>,
    remote: Vec<u8>,
}

/// One recorded common ancestor revision from `file_bases`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBaseRecord {
    pub id: i64,
    pub hash: Hash,
    pub size: u64,
    pub clock: String,
}

impl WorkspaceStore {
    /// Returns the most recently recorded base revisions for a project file, newest first.
    pub fn file_bases(&self, project: ProjectId, path: &str, limit: u32) -> Result<Vec<FileBaseRecord>> {
        let path = normalize(path)?;
        let mut stmt = self.db.prepare(
            "SELECT id, hash, size, clock FROM file_bases WHERE project=?1 AND path=?2 ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![project.0, path, limit], |r| {
            Ok(FileBaseRecord {
                id: r.get(0)?,
                hash: Hash::from_bytes(r.get(1)?),
                size: r.get(2)?,
                clock: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn merge_inputs(&self, file: &ProjectFile) -> Result<Option<Inputs>> {
        let path = normalize(&file.path)?;
        let remote = file.conflict.as_ref().ok_or(Error::Changed)?;
        let tx = self.db.unchecked_transaction()?;
        let ledger = Ledger { tx: &tx, project: file.project.0, me: self.peer };
        let entry = ledger.reviewed(file)?;
        if file.size.max(remote.remote_size) > MAX_DIFF_BYTES {
            return Ok(None);
        }
        let root = ledger.root()?.ok_or(Error::NoFolder)?;
        let full = safe_join(&root, &path)?;
        let local = checked(std::fs::File::open(full).map_err(anyhow::Error::from)?, file.hash, file.size)?;
        let other = self.files.open(remote.remote_hash, remote.remote_size)?;
        let remote = checked(other, remote.remote_hash, remote.remote_size)?;
        let base = ledger.ancestor(&path, &entry, &self.files)?;
        Ok(Some(Inputs { local, remote, base }))
    }

    pub fn compare_conflict(&self, file: &ProjectFile) -> Result<Comparison> {
        match self.merge_inputs(file)? {
            Some(inputs) => Ok(diff::compare(inputs.base.as_deref(), &inputs.local, &inputs.remote)),
            None => Ok(Comparison { lines: Vec::new(), merge: Merge::TooLarge }),
        }
    }

    /// Only complete, unambiguous text merges reach the filesystem.
    pub fn auto_merge(&mut self, file: &ProjectFile) -> Result<bool> {
        let Some(inputs) = self.merge_inputs(file)? else { return Ok(false) };
        let Merge::Clean(text) = diff::merge(inputs.base.as_deref(), &inputs.local, &inputs.remote)
            else { return Ok(false) };
        let path = normalize(&file.path)?;
        let (hash, size) = self.files.import_reader(text.as_bytes())?;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let ledger = Ledger { tx: &tx, project: file.project.0, me: self.peer };
        let entry = ledger.reviewed(file)?;
        let root = ledger.root()?.ok_or(Error::NoFolder)?;
        let mut clock = entry.heads.clock();
        clock.merge(&entry.heads.rival(self.peer).ok_or(Error::Changed)?.clock);
        let applied = apply_atomic_bytes(&root, &path, text.as_bytes(), hash, Some(file.hash), false)?;
        if matches!(applied, ApplyOutcome::Conflict { .. }) {
            return Err(Error::Changed);
        }
        let (found, _, modified) = hash_file(&safe_join(&root, &path)?)?;
        if found != hash {
            return Err(Error::Changed);
        }
        let version = Version::new(hash, size, modified, self.peer, clock);
        ledger.publish(&path, Some(entry), version, None, false)?;
        ledger.synced(&path, hash)?;
        tx.commit()?;
        Ok(true)
    }
}
