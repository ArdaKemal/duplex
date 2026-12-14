//! Brings the tracked state in line with what is on disk, and settles conflicts.

use super::ledger::{Entry, Ledger, normalize};
use super::{Chat, Error, ProjectFile, Result};
use duplex_core::ProjectId;
use duplex_files::{
    ApplyOutcome, Hash, Observed, Scan, ScannedFile, apply_atomic_from_store, hash_file,
    is_present, is_within, safe_join, write_conflict_copy,
};
use rusqlite::TransactionBehavior::Immediate;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Keep the version on this disk. Peers are asked whether they agree.
    Local,
    /// Replace it with the other version.
    Remote,
    /// Give the name to the other version and keep this one beside it, for everyone.
    Both,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    /// How many changes peers have to hear about.
    pub published: usize,
    /// Renamed folders that nothing was known about, so nobody has looked into them yet.
    pub unknown: Vec<String>,
}

impl Chat {
    /// Records what a burst of watch events left behind.
    pub fn record_observed(&mut self, project: ProjectId, observed: &Observed) -> Result<Recorded> {
        self.reconcile(
            project,
            &observed.renamed,
            &observed.files,
            |ledger, root| {
                let mut gone = Vec::new();
                for path in &observed.gone {
                    for path in ledger.tracked_within(path)? {
                        if !is_present(root, &path) {
                            gone.push(path);
                        }
                    }
                }
                Ok(gone)
            },
        )
    }

    /// Records a complete scan. Tracked files that it did not find count as deleted, unless
    /// they could not be read. Returns how many changes peers have to hear about.
    pub fn sync_local_scan(&mut self, project: ProjectId, scan: &Scan) -> Result<usize> {
        let found: HashSet<&str> = scan.files.iter().map(|f| f.path.as_str()).collect();
        let excluded: HashSet<&str> = scan.excluded.iter().map(String::as_str).collect();
        let is_excluded = |path: &str| {
            excluded.contains(path)
                || path
                    .match_indices('/')
                    .any(|(end, _)| excluded.contains(&path[..end]))
        };
        let recorded = self.reconcile(project, &[], &scan.files, |ledger, root| {
            let mut gone = ledger.held()?;
            gone.retain(|path| {
                !found.contains(path.as_str())
                    && !scan.unreadable.iter().any(|p| is_within(path, p))
                    // Anything else that is there now was created after the scan.
                    && (is_excluded(path) || !is_present(root, path))
            });
            Ok(gone)
        })?;
        Ok(recorded.published)
    }

    fn reconcile(
        &mut self,
        project: ProjectId,
        renamed: &[(String, String)],
        files: &[ScannedFile],
        gone: impl FnOnce(&Ledger, &Path) -> Result<Vec<String>>,
    ) -> Result<Recorded> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let ledger = Ledger {
            tx: &tx,
            project: project.0,
            me: self.peer,
        };
        let root = ledger.root()?.ok_or(Error::NoFolder)?;
        let mut recorded = Recorded::default();

        let read: HashSet<&str> = files.iter().map(|file| file.path.as_str()).collect();
        for (from, to) in renamed {
            let mut known = false;
            for path in ledger.tracked_within(from)? {
                let Some(entry) = ledger.entry(&path)? else {
                    continue;
                };
                let moved = format!("{to}{}", &path[from.len()..]);
                if entry.heads.current().is_some() {
                    ledger.rename(&path, &moved, entry)?;
                    recorded.published += 1;
                    known = true;
                } else if path == *from {
                    // Someone still has a use for what is left of it. It will count as new.
                    ledger.delete(&path, entry)?;
                } else {
                    ledger.move_leftover(&path, &moved, entry)?;
                }
            }
            if !known && !read.contains(to.as_str()) {
                recorded.unknown.push(to.clone());
            }
        }

        let mut new = Vec::new();
        // Whatever changed a file since it was read is about to be reported as well.
        for file in files.iter().filter(|file| file.is_current(&root)) {
            let Some(entry) = ledger.entry(&file.path)? else {
                new.push(file);
                continue;
            };
            match entry.heads.current() {
                // A peer deleted it, and the copy left here is no reason to bring it back.
                None if entry.holds(file.hash) => {}
                None => new.push(file),
                Some(current) if current.hash == file.hash => {
                    ledger.synced(&file.path, file.hash)?;
                }
                // Only behind a newer version that has not been fetched.
                Some(_) if entry.holds(file.hash) => {}
                Some(_) => {
                    ledger.record(&file.path, file.hash, file.size, file.modified, false)?;
                    recorded.published += 1;
                }
            }
        }

        let mut lost = Vec::new();
        for path in gone(&ledger, &root)? {
            let Some(entry) = ledger.entry(&path)?.filter(|entry| entry.base.is_some()) else {
                continue;
            };
            if entry.heads.current().is_some() {
                lost.push((path, entry));
            } else {
                ledger.delete(&path, entry)?;
            }
        }
        let origins = match_origins(&new, &lost);
        recorded.published += new.len();
        let mut lost: Vec<Option<(String, Entry)>> = lost.into_iter().map(Some).collect();
        for (file, origin) in new.iter().zip(origins) {
            match origin.and_then(|i| lost[i].take()) {
                Some((from, entry)) => ledger.rename(&from, &file.path, entry)?,
                None => ledger.record(&file.path, file.hash, file.size, file.modified, false)?,
            }
        }
        for (path, entry) in lost.into_iter().flatten() {
            recorded.published += usize::from(ledger.delete(&path, entry)?);
        }
        tx.commit()?;
        Ok(recorded)
    }

    /// Settles the conflict on `path`, if it still has one. `Remote` and `Both` need the other
    /// version in `self.files`.
    pub fn resolve_conflict(
        &mut self,
        project: ProjectId,
        path: &str,
        choice: Resolution,
    ) -> Result<bool> {
        let path = normalize(path)?;
        let Some(conflict) = self
            .project_files(project)?
            .into_iter()
            .find(|file| file.path == path && !file.deleted)
            .and_then(|file| file.conflict)
        else {
            return Ok(false);
        };
        let root = self.project_root(project)?.ok_or(Error::NoFolder)?;
        let full = safe_join(&root, &path)?;
        let (theirs, size) = (conflict.remote_hash, conflict.remote_size);
        match choice {
            Resolution::Local => {
                let found = full.is_file().then(|| hash_file(&full)).transpose()?;
                let tx = self.db.transaction_with_behavior(Immediate)?;
                let ledger = Ledger {
                    tx: &tx,
                    project: project.0,
                    me: self.peer,
                };
                // Announced even if nothing changed here. Both sides would look settled
                // otherwise, with a different file each.
                match (found, ledger.entry(&path)?) {
                    (Some((hash, size, modified)), _) => {
                        ledger.record(&path, hash, size, modified, true)?;
                    }
                    (None, Some(entry)) if entry.base.is_none() => ledger.insist(&path, entry)?,
                    (None, Some(entry)) => {
                        ledger.delete(&path, entry)?;
                    }
                    (None, None) => {}
                }
                tx.commit()?;
                return Ok(true);
            }
            Resolution::Both if full.is_file() => {
                let (mine, mine_size) = self.files.import(&full)?;
                let kept =
                    |file: &ProjectFile| !file.deleted && file.path != path && file.hash == mine;
                if mine != theirs && !self.project_files(project)?.iter().any(kept) {
                    let tag = self.peer.0.to_string();
                    let copy =
                        write_conflict_copy(&root, &path, &tag[..8], &self.files, mine, mine_size)?;
                    let (hash, size, modified) = hash_file(&safe_join(&root, &copy)?)?;
                    self.record_local_file(project, &copy, hash, size, modified, false)?;
                }
                let placed = apply_atomic_from_store(
                    &root,
                    &path,
                    &self.files,
                    theirs,
                    size,
                    Some(mine),
                    false,
                )?;
                if matches!(placed, ApplyOutcome::Conflict { .. }) {
                    return Err(Error::Changed);
                }
            }
            Resolution::Remote | Resolution::Both => {
                apply_atomic_from_store(&root, &path, &self.files, theirs, size, None, true)?;
            }
        }
        let (hash, size, modified) = hash_file(&full)?;
        self.record_local_file(project, &path, hash, size, modified, false)?;
        Ok(true)
    }
}

/// Finds the lost file that each new one used to be, by content. Files of the same name are
/// matched first, and empty ones only if the name agrees.
fn match_origins(new: &[&ScannedFile], lost: &[(String, Entry)]) -> Vec<Option<usize>> {
    fn name(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or(path)
    }
    let mut origins = vec![None; new.len()];
    let mut taken = vec![false; lost.len()];
    for by_name in [true, false] {
        fn key(by_name: bool, hash: Option<Hash>, path: &str) -> (Option<Hash>, &str) {
            (hash, if by_name { name(path) } else { "" })
        }
        let mut left: HashMap<(Option<Hash>, &str), Vec<usize>> = HashMap::new();
        for (i, (path, entry)) in lost.iter().enumerate().rev() {
            if !taken[i] {
                let held = entry.base.as_ref().map(|(hash, _)| *hash);
                left.entry(key(by_name, held, path)).or_default().push(i);
            }
        }
        for (file, origin) in new.iter().zip(&mut origins) {
            if origin.is_none()
                && (by_name || file.size > 0)
                && let Some(i) = left
                    .get_mut(&key(by_name, Some(file.hash), &file.path))
                    .and_then(Vec::pop)
            {
                *origin = Some(i);
                taken[i] = true;
            }
        }
    }
    origins
}
