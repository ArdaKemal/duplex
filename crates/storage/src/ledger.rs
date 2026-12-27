//! The tracked state of a project's files: what this disk holds, what peers announced, and
//! what they still have to hear about.

use super::versions::{Clock, Heads, Version};
use super::{Error, ProjectFileRecord, Result};
use duplex_core::{PeerId, Uuid};
use duplex_files::{
    DeleteOutcome, Hash, RenameOutcome, delete_atomic, normalize_rel_path, rename_atomic,
};
use rusqlite::{OptionalExtension, Row, Transaction, params, types::Type};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

/// The name a file had before, and what was known of it when it left that name.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Moved {
    pub path: String,
    pub clock: Clock,
}

const NOTHING: Hash = Hash::from_bytes([0; 32]);

pub(crate) fn normalize(path: &str) -> Result<String> {
    normalize_rel_path(Path::new(path)).map_err(|_| Error::Invalid)
}

pub(crate) struct Entry {
    pub heads: Heads,
    /// How many times the file has changed, as far as anyone told.
    number: u64,
    /// The announced version that this disk last held.
    pub base: Option<(Hash, Clock)>,
    /// What `base` knew of, even if the copy got lost since.
    seen: Clock,
    moved_to: Option<String>,
}

impl Entry {
    pub fn holds(&self, hash: Hash) -> bool {
        self.base.as_ref().is_some_and(|(base, _)| *base == hash)
    }

    /// What a change made on this disk knew of. An older copy here says nothing about the
    /// versions that were announced since.
    fn known(&self, me: PeerId) -> Clock {
        match self.heads.current() {
            Some(current) if !current.is_from(me) && !self.holds(current.hash) => {
                self.seen.clone()
            }
            _ => self.heads.clock(),
        }
    }
}

fn parse<T: DeserializeOwned>(row: &Row, column: usize) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(column)?
        .map(|text| {
            serde_json::from_str(&text).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e))
            })
        })
        .transpose()
}

fn text(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::Invalid)
}

/// One project within a transaction, so what is tracked and what peers will hear about it
/// are stored together or not at all.
pub(crate) struct Ledger<'a> {
    pub tx: &'a Transaction<'a>,
    pub project: Uuid,
    pub me: PeerId,
}

impl Ledger<'_> {
    pub fn root(&self) -> Result<Option<PathBuf>> {
        let root: Option<String> = self
            .tx
            .prepare_cached("SELECT root_dir FROM project_settings WHERE project=?")?
            .query_row([self.project], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(root.map(PathBuf::from))
    }

    pub fn entry(&self, path: &str) -> Result<Option<Entry>> {
        Ok(self
            .tx
            .prepare_cached(
                "SELECT f.version,f.heads,f.moved_to,l.base_hash,l.base_clock,
                        f.hash,f.size,f.modified,f.deleted,f.author,
                        l.conflict_hash,l.conflict_size,l.conflict_author
                 FROM project_files f
                 LEFT JOIN local_file_state l ON l.project=f.project AND l.path=f.path
                 WHERE f.project=? AND f.path=?",
            )?
            .query_row(params![self.project, path], |r| {
                let base: Option<[u8; 32]> = r.get(3)?;
                let seen: Clock = parse(r, 4)?.unwrap_or_default();
                Ok(Entry {
                    number: r.get(0)?,
                    heads: match parse(r, 1)? {
                        Some(heads) => heads,
                        None => self.heads_before_clocks(r)?,
                    },
                    moved_to: r.get(2)?,
                    base: base.map(|hash| (Hash::from_bytes(hash), seen.clone())),
                    seen,
                })
            })
            .optional()?)
    }

    /// Older rows only say who wrote last. Everyone who has the same row reads the same from it.
    fn heads_before_clocks(&self, r: &Row) -> rusqlite::Result<Heads> {
        let number = r.get(0)?;
        let author = PeerId(r.get(9)?);
        let mut heads = Heads::default();
        if r.get(8)? {
            heads.delete(author, &Clock::new(author, number));
            return Ok(heads);
        }
        let hash = Hash::from_bytes(r.get(5)?);
        let clock = Clock::new(author, number);
        let current = Version::new(hash, r.get(6)?, r.get(7)?, author, clock);
        heads.write(current, self.me);
        if let Some(hash) = r.get::<_, Option<[u8; 32]>>(10)? {
            let author = PeerId(r.get(12)?);
            let hash = Hash::from_bytes(hash);
            let clock = Clock::new(author, 1);
            heads.write(Version::new(hash, r.get(11)?, 0, author, clock), self.me);
        }
        Ok(heads)
    }

    /// Files at `path`, or below it if it is a folder, that are current or still on this disk.
    pub fn tracked_within(&self, path: &str) -> Result<Vec<String>> {
        // '0' comes right after '/', so this range is the content of the folder.
        Ok(self
            .tx
            .prepare_cached(
                "SELECT f.path FROM project_files f
                 LEFT JOIN local_file_state l ON l.project=f.project AND l.path=f.path
                 WHERE f.project=?1 AND (f.deleted=0 OR l.base_hash IS NOT NULL)
                     AND (f.path=?2 OR (f.path>?2||'/' AND f.path<?2||'0'))
                 ORDER BY f.path",
            )?
            .query_map(params![self.project, path], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Files that this disk is known to hold, in any version.
    pub fn held(&self) -> Result<Vec<String>> {
        Ok(self
            .tx
            .prepare_cached(
                "SELECT path FROM local_file_state
                 WHERE project=? AND base_hash IS NOT NULL ORDER BY path",
            )?
            .query_map([self.project], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The plain columns repeat what there is to show, for everything that only reads it.
    fn store(
        &self,
        path: &str,
        heads: &Heads,
        number: u64,
        by: PeerId,
        moved_to: Option<&str>,
    ) -> Result<()> {
        let current = heads.current();
        self.tx
            .prepare_cached(
                "INSERT OR REPLACE INTO
                 project_files(project,path,hash,size,modified,deleted,version,author,heads,moved_to)
                 VALUES(?,?,?,?,?,?,?,?,?,?)",
            )?
            .execute(params![
                self.project,
                path,
                current.map_or(NOTHING, |v| v.hash).as_bytes(),
                current.map_or(0, |v| v.size),
                current.map_or(0, |v| v.modified),
                current.is_none(),
                number,
                current.map_or(by.0, |v| v.source()),
                text(heads)?,
                moved_to.filter(|_| current.is_none())
            ])?;
        let rival = heads.rival(self.me);
        self.tx
            .prepare_cached(
                "INSERT INTO local_file_state(project,path,conflict_hash,conflict_size,conflict_author)
                 VALUES(?,?,?,?,?)
                 ON CONFLICT(project,path) DO UPDATE SET
                     conflict_hash=excluded.conflict_hash,
                     conflict_size=excluded.conflict_size,
                     conflict_author=excluded.conflict_author",
            )?
            .execute(params![
                self.project,
                path,
                rival.map(|v| v.hash.as_bytes()),
                rival.map(|v| v.size),
                rival.map(|v| v.source())
            ])?;
        Ok(())
    }

    fn set_base(&self, path: &str, base: Option<(Hash, &Clock)>) -> Result<()> {
        self.tx
            .prepare_cached(
                "INSERT INTO local_file_state(project,path,base_hash,base_clock) VALUES(?,?,?,?)
                 ON CONFLICT(project,path) DO UPDATE SET
                     base_hash=excluded.base_hash,
                     base_clock=excluded.base_clock",
            )?
            .execute(params![
                self.project,
                path,
                base.as_ref().map(|(hash, _)| hash.as_bytes()),
                base.map(|(_, clock)| text(clock)).transpose()?
            ])?;
        Ok(())
    }

    /// Notes that the copy on this disk is gone, which is nobody else's business. Something
    /// else written there later still counts as an edit of it.
    pub fn lose(&self, path: &str) -> Result<()> {
        self.tx
            .prepare_cached("UPDATE local_file_state SET base_hash=NULL WHERE project=? AND path=?")?
            .execute(params![self.project, path])?;
        Ok(())
    }

    /// What was known about the copy on this disk goes along to its new name.
    fn move_base(&self, from: &str, to: &str, base: Option<Hash>) -> Result<()> {
        match base {
            Some(hash) => self.synced(to, hash)?,
            None => self.set_base(to, None)?,
        }
        self.set_base(from, None)
    }

    /// Notes that this disk holds `hash` now.
    pub fn synced(&self, path: &str, hash: Hash) -> Result<()> {
        let current = self
            .entry(path)?
            .and_then(|entry| entry.heads.current().cloned())
            .filter(|current| current.hash == hash);
        if let Some(version) = &current
            && version.size <= duplex_files::diff::MAX_DIFF_BYTES
        {
            let inserted = self.tx.prepare_cached(
                "INSERT OR IGNORE INTO file_bases(project,path,hash,size,clock) VALUES(?,?,?,?,?)"
            )?.execute(params![self.project, path, hash.as_bytes(), version.size, text(&version.clock)?])?;
            if inserted > 0 {
                self.tx.prepare_cached(
                    "DELETE FROM file_bases WHERE project=?1 AND path=?2 AND id <=
                     (SELECT id FROM file_bases WHERE project=?1 AND path=?2 ORDER BY id DESC LIMIT 1 OFFSET 32)"
                )?.execute(params![self.project, path])?;
            }
        }
        let clock = current.map(|current| current.clock).unwrap_or_default();
        self.set_base(path, Some((hash, &clock)))
    }

    /// Notes that a file just arrived on this disk, where it may have been renamed meanwhile.
    pub fn arrived(&self, path: &str, hash: Hash) -> Result<()> {
        self.synced(path, hash)?;
        if let Some(entry) = self.entry(path)?
            && entry.heads.current().is_none()
            && let Some(to) = &entry.moved_to
        {
            self.follow(path, to, &entry)?;
        }
        Ok(())
    }

    /// Reserves the next place in the journal that every peer reads.
    fn next_revision(&self) -> Result<u64> {
        let channel: Uuid = self
            .tx
            .prepare_cached("SELECT id FROM channels WHERE project=? AND is_default=1")?
            .query_row([self.project], |r| r.get(0))?;
        self.tx
            .prepare_cached("INSERT INTO changes(channel) VALUES(?)")?
            .execute([channel])?;
        Ok(self.tx.last_insert_rowid() as u64)
    }

    fn announce(&self, revision: u64, record: &ProjectFileRecord) -> Result<()> {
        self.tx
            .prepare_cached("INSERT INTO meta_changes(revision,kind,payload) VALUES(?,'file',?)")?
            .execute(params![revision, text(record)?])?;
        Ok(())
    }

    /// Records the content on this disk as a new version and announces it. With `settle`,
    /// versions that compete with it are dismissed, though their authors are not overruled.
    pub fn record(
        &self,
        path: &str,
        hash: Hash,
        size: u64,
        modified: i64,
        settle: bool,
    ) -> Result<()> {
        let entry = self.entry(path)?;
        let mut clock = entry
            .as_ref()
            .map(|entry| entry.known(self.me))
            .unwrap_or_default();
        // With their version on this disk, there is nothing left to choose.
        if let Some(entry) = &entry
            && let Some(rival) = entry.heads.rival(self.me).filter(|v| v.hash == hash)
        {
            clock.merge(&rival.clock);
        }
        let version = Version::new(hash, size, modified, self.me, clock);
        self.publish(path, entry, version, None, settle)?;
        self.synced(path, hash)
    }

    /// Sticks to the listed version, like `record` with `settle`, where it is not on this disk.
    pub fn insist(&self, path: &str, entry: Entry) -> Result<()> {
        match entry.heads.current().cloned() {
            Some(current) => self.publish(path, Some(entry), current, None, true),
            None => Ok(()),
        }
    }

    /// Takes the version on this disk off the list. Returns whether that is news to anyone. It
    /// is not if the copy was outdated, or left over from a file that a peer deleted. Peers
    /// also remove their copies if it was `removed`.
    pub fn delete(&self, path: &str, entry: Entry, removed: bool) -> Result<bool> {
        let clock = entry.known(self.me);
        let news = entry.heads.concerned_by(&clock);
        if news {
            self.publish_deletion(path, entry, clock, removed)?;
        }
        self.set_base(path, None)?;
        Ok(news)
    }

    /// Deletes the listed version for everyone, even if this disk never held it.
    pub fn delete_listed(&self, path: &str, entry: Entry) -> Result<()> {
        let clock = entry.heads.clock();
        self.publish_deletion(path, entry, clock, true)?;
        self.set_base(path, None)
    }

    /// Deletes the copy of a file that a peer deleted, unless it was edited since. Only whoever
    /// deletes a file has it in the recycle bin. One that is in use stays until the next time
    /// someone looks.
    pub fn clear(&self, path: &str, entry: &Entry) -> Result<()> {
        let Some((base, clock)) = &entry.base else {
            return Ok(());
        };
        if !entry.heads.removes(clock) {
            return Ok(());
        }
        // The copy may be in there once the folder is back.
        let Some(root) = self.root()?.filter(|root| root.is_dir()) else {
            return Ok(());
        };
        match delete_atomic(&root, path, Some(*base), true) {
            Ok(DeleteOutcome::Deleted(_) | DeleteOutcome::Missing) => self.set_base(path, None),
            Ok(DeleteOutcome::Edited | DeleteOutcome::NoTrash) | Err(_) => Ok(()),
        }
    }

    /// Stores and announces a version that comes after everything in its clock.
    pub(super) fn publish(
        &self,
        path: &str,
        entry: Option<Entry>,
        mut version: Version,
        moved: Option<(&str, Entry)>,
        settle: bool,
    ) -> Result<()> {
        let revision = self.next_revision()?;
        version.change(self.me, revision);
        let moved = match moved {
            Some((from, mut entry)) => {
                let mut clock = entry.heads.clock();
                clock.advance(self.me, revision);
                entry.heads.delete(self.me, &clock);
                self.store(from, &entry.heads, entry.number + 1, self.me, Some(path))?;
                Some(Moved {
                    path: from.to_owned(),
                    clock,
                })
            }
            None => None,
        };
        let number = entry.as_ref().map_or(0, |entry| entry.number) + 1;
        let mut heads = entry.map(|entry| entry.heads).unwrap_or_default();
        let record = ProjectFileRecord {
            path: path.to_owned(),
            hash: *version.hash.as_bytes(),
            size: version.size,
            modified: version.modified,
            deleted: false,
            version: number,
            clock: Some(version.clock.clone()),
            source: Some(version.source()).filter(|source| *source != self.me.0),
            moved,
            removed: false,
        };
        heads.write(version, self.me);
        if settle {
            heads.dismiss_rivals();
        }
        self.store(path, &heads, number, self.me, None)?;
        self.announce(revision, &record)
    }

    fn publish_deletion(
        &self,
        path: &str,
        mut entry: Entry,
        mut clock: Clock,
        removed: bool,
    ) -> Result<()> {
        let revision = self.next_revision()?;
        clock.advance(self.me, revision);
        let number = entry.number + 1;
        entry.heads.delete(self.me, &clock);
        self.store(path, &entry.heads, number, self.me, None)?;
        self.announce(
            revision,
            &ProjectFileRecord {
                path: path.to_owned(),
                hash: *NOTHING.as_bytes(),
                size: 0,
                modified: 0,
                deleted: true,
                version: number,
                clock: Some(clock),
                source: None,
                moved: None,
                removed,
            },
        )
    }

    /// Follows a rename that already happened on this disk and announces it.
    pub fn rename(&self, from: &str, to: &str, entry: Entry) -> Result<()> {
        let Some(current) = entry.heads.current() else {
            return Ok(());
        };
        let target = self.entry(to)?;
        let mut version = current.clone();
        version.clock = target
            .as_ref()
            .map(|target| target.known(self.me))
            .unwrap_or_default();
        if entry.holds(version.hash) {
            version = version.with_source(self.me.0);
        }
        let base = entry.base.as_ref().map(|(hash, _)| *hash);
        self.publish(to, target, version, Some((from, entry)), false)?;
        self.move_base(from, to, base)
    }

    /// A peer deleted this file, and now the folder has another name that its copy is left in.
    pub fn move_leftover(&self, from: &str, to: &str, entry: Entry) -> Result<()> {
        if self.entry(to)?.is_none() {
            self.store(to, &Heads::default(), 0, self.me, None)?;
        }
        self.move_base(from, to, entry.base.map(|(hash, _)| hash))
    }

    /// Applies a change that `peer` announced. On the disk, it only renames files and
    /// removes unchanged copies of deleted ones.
    pub fn receive(&self, peer: PeerId, record: &ProjectFileRecord) -> Result<()> {
        let path = normalize(&record.path)?;
        let clock = record
            .clock
            .clone()
            .unwrap_or_else(|| Clock::new(peer, record.version));
        let moved = record.moved.as_ref().map(|moved| &moved.clock);
        if [Some(&clock), moved]
            .iter()
            .flatten()
            .any(|clock| clock.get(peer) == 0)
        {
            // A change of theirs that they do not count themselves.
            return Err(Error::Invalid);
        }
        let mut left = None;
        if let Some(moved) = &record.moved {
            let from = normalize(&moved.path)?;
            if from != path {
                left = self
                    .leave(peer, &from, &path, &moved.clock)?
                    .map(|entry| (from, entry));
            }
        }

        let entry = self.entry(&path)?;
        let number = entry.as_ref().map_or(0, |entry| entry.number);
        let (mut heads, moved_to) = entry
            .map(|entry| (entry.heads, entry.moved_to))
            .unwrap_or_default();
        let news = if record.deleted {
            let news = heads.delete(peer, &clock);
            if news && record.removed {
                heads.remove(&clock);
            }
            news
        } else {
            let hash = Hash::from_bytes(record.hash);
            let version = Version::new(hash, record.size, record.modified, peer, clock.clone())
                .with_source(record.source.unwrap_or(peer.0));
            heads.write(version, self.me)
        };
        if news {
            let number = number.max(record.version);
            self.store(&path, &heads, number, peer, moved_to.as_deref())?;
            if record.deleted
                && let Some(entry) = self.entry(&path)?
            {
                self.clear(&path, &entry)?;
            }
        }

        let follows = match &left {
            Some((from, entry)) => self.follow(from, &path, entry)?,
            None => false,
        };
        let hash = Hash::from_bytes(record.hash);
        if record.source == Some(self.me.0)
            && !follows
            && !self.entry(&path)?.is_some_and(|entry| entry.holds(hash))
        {
            // They renamed it without having it, and it did not end up there. Nobody could
            // ever fetch it by that name.
            if let Some((from, entry)) = left
                && let Some(current) = entry.heads.current()
                && entry.holds(current.hash)
            {
                self.record(&from, current.hash, current.size, current.modified, false)?;
            }
            if news {
                self.withdraw(&path, clock)?;
            }
        }
        Ok(())
    }

    /// A peer gave the file at `from` another name. Returns what was known of it, unless
    /// something stays behind. They cannot take along a version they had not seen.
    fn leave(&self, peer: PeerId, from: &str, to: &str, clock: &Clock) -> Result<Option<Entry>> {
        let entry = self.entry(from)?;
        let number = entry.as_ref().map_or(0, |entry| entry.number) + 1;
        let mut heads = entry
            .as_ref()
            .map(|entry| entry.heads.clone())
            .unwrap_or_default();
        // Noted even for an unknown file. Whoever wrote it may only tell about it after this.
        if !heads.delete(peer, clock) {
            return Ok(None);
        }
        self.store(from, &heads, number, peer, Some(to))?;
        Ok(entry.filter(|entry| heads.current().is_none() && entry.heads.current().is_some()))
    }

    /// Gives the copy on this disk the name that the file has by now. Where that name is taken,
    /// or the file is in use, it stays as it is.
    fn follow(&self, from: &str, to: &str, entry: &Entry) -> Result<bool> {
        let Some((base, _)) = &entry.base else {
            // It was never on this disk.
            return Ok(true);
        };
        let mut to = to.to_owned();
        let mut target = self.entry(&to)?;
        // News of a second rename may have been faster. Names can go round in circles.
        for _ in 0..16 {
            let Some(next) = target.as_mut().and_then(|target| target.moved_to.take()) else {
                break;
            };
            target = self.entry(&next)?;
            to = next;
        }
        let Some(target) = target.filter(|target| target.heads.current().is_some()) else {
            return Ok(false);
        };
        if let Some(root) = self.root()? {
            match rename_atomic(&root, from, &to) {
                Ok(RenameOutcome::Renamed) => {}
                // Deleted just now, which is about to be noticed under the new name.
                Ok(RenameOutcome::Missing) if target.base.is_none() => {}
                _ => return Ok(false),
            }
        }
        self.move_base(from, &to, Some(*base))?;
        Ok(true)
    }

    /// Takes back a version that nobody has, and nothing else by that name.
    fn withdraw(&self, path: &str, mut clock: Clock) -> Result<()> {
        let Some(entry) = self.entry(path)? else {
            return Ok(());
        };
        match entry
            .heads
            .current()
            .filter(|v| v.is_from(self.me))
            .cloned()
        {
            Some(mut mine) => {
                mine.clock.merge(&clock);
                self.publish(path, Some(entry), mine, None, false)
            }
            None => {
                clock.merge(entry.heads.gone());
                self.publish_deletion(path, entry, clock, false)
            }
        }
    }
}
