use super::ledger::{Ledger, Moved, normalize};
use super::versions::Clock;
use super::{WorkspaceStore, Error, Result, required};
use duplex_core::{ChannelId, PeerId, Project, ProjectId, Uuid};
use duplex_files::{DEFAULT_EXCLUSIONS, Hash, safe_join};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior::Immediate, params,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Leaves ample room within the 255 bytes that file systems allow for one name.
const MAX_FOLDER_BYTES: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileConflict {
    pub remote_hash: Hash,
    pub remote_size: u64,
    pub remote_author: PeerId,
    pub stored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFile {
    pub project: ProjectId,
    pub path: String,
    pub hash: Hash,
    pub size: u64,
    pub modified: i64,
    pub deleted: bool,
    pub version: u64,
    pub author: PeerId,
    pub base_hash: Option<Hash>,
    pub conflict: Option<FileConflict>,
    /// Whether this version is in the project folder.
    pub cached: bool,
    /// Whether it can be put there without asking anyone.
    pub stored: bool,
    /// Where a deleted file went, if it was renamed.
    pub moved_to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFileRecord {
    pub path: String,
    pub hash: [u8; 32],
    pub size: u64,
    pub modified: i64,
    pub deleted: bool,
    pub version: u64,
    /// What the version knew of, which tells a follow-up from a competing one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<Clock>,
    /// Who can send the content, if that is not whoever announced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Uuid>,
    /// Set when this is a rename, so peers can do the same instead of fetching the file again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<Moved>,
    /// Set when a deleted file is to be removed from every disk, and not just from the list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

impl ProjectFileRecord {
    /// Everyone stores their own changes under an id that nobody else knows.
    pub(crate) fn rename_peer(&mut self, from: PeerId, to: PeerId) {
        let moved = self.moved.as_mut().map(|moved| &mut moved.clock);
        for clock in self.clock.iter_mut().chain(moved) {
            clock.rename_peer(from, to);
        }
        if self.source == Some(from.0) {
            self.source = Some(to.0);
        }
    }
}

fn default_exclusions() -> Vec<String> {
    DEFAULT_EXCLUSIONS.iter().map(|s| (*s).to_owned()).collect()
}

fn parse_exclusions(raw: &str) -> Vec<String> {
    let list: Vec<String> = raw
        .split([',', '\n', ';'])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        default_exclusions()
    } else {
        list
    }
}

pub fn sanitize_folder_name(name: &str) -> String {
    let mut cleaned = String::new();
    for c in name.trim().chars() {
        let c = if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            || c.is_control()
        {
            '-'
        } else {
            c
        };
        if cleaned.len() + c.len_utf8() > MAX_FOLDER_BYTES {
            break;
        }
        cleaned.push(c);
    }
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == ' ');
    let upper = trimmed.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if trimmed.is_empty() || reserved {
        "project".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Normalizes a folder path so duplicates compare equal. Canonicalization
/// already resolves case variants on case-insensitive filesystems (Windows,
/// default APFS); only Windows folders spelled with different case need the
/// extra fold, and on case-sensitive filesystems different case is a
/// different folder.
fn folder_identity(root: &str) -> String {
    let resolved = std::fs::canonicalize(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| root.to_owned());
    #[cfg(windows)]
    {
        // Drop the verbatim prefix canonicalize adds (`\\?\C:\...`, `\\?\UNC\srv\...`).
        let stripped = resolved
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| resolved.strip_prefix(r"\\?\").map(str::to_owned))
            .unwrap_or(resolved);
        stripped.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        resolved
    }
}

fn assigned_root(db: &Connection, project: ProjectId) -> Result<Option<PathBuf>> {
    let root: Option<String> = db
        .query_row(
            "SELECT root_dir FROM project_settings WHERE project=?",
            [project.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(root.filter(|s| !s.trim().is_empty()).map(PathBuf::from))
}

/// Later than the current value, which already covers every change its author has seen, so
/// a change always wins over the ones it replaces. Concurrent ones are settled by the stamp
/// first and the text second, the same way on every peer.
pub(crate) fn next_stamp(current: i64) -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    now.max(current.saturating_add(1))
}

impl WorkspaceStore {
    pub fn ensure_project_folders(&self) -> Result<()> {
        let mut stmt = self.db.prepare(
            "SELECT p.id, p.name, s.root_dir FROM projects p
             LEFT JOIN project_settings s ON s.project = p.id
             LEFT JOIN project_meta m ON m.project = p.id
             WHERE IFNULL(m.deleted, 0) = 0
             ORDER BY p.rowid",
        )?;
        let projects: Vec<(ProjectId, String, Option<String>)> = stmt
            .query_map([], |r| Ok((ProjectId(r.get(0)?), r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // Projects that share a folder publish each other's files. The oldest one keeps it.
        let mut used = HashSet::new();
        for (pid, name, root) in projects {
            if let Some(root) = root.filter(|s| !s.trim().is_empty())
                && !used.insert(folder_identity(&root))
            {
                self.db.execute(
                    "UPDATE project_settings SET root_dir=NULL WHERE project=? AND root_dir=?",
                    params![pid.0, root],
                )?;
            }
            self.provision_project_folder(pid, &name)?;
        }
        Ok(())
    }

    pub fn provision_project_folder(&self, project: ProjectId, name: &str) -> Result<PathBuf> {
        let (path, created) = match assigned_root(&self.db, project)? {
            Some(path) => {
                let created = !path.is_dir() && std::fs::create_dir_all(&path).is_ok();
                (path, created)
            }
            None => self.claim_project_folder(project, name)?,
        };
        if created {
            // A folder that went missing as a whole must not read as everything in it having
            // been deleted, for everyone.
            self.db.execute(
                "UPDATE local_file_state SET base_hash=NULL, base_clock=NULL WHERE project=?",
                [project.0],
            )?;
        }
        Ok(path)
    }

    /// Names the folder after the project unless another project or anything else on disk
    /// has that name already, in which case a number follows. Creating the folder claims it.
    fn claim_project_folder(&self, project: ProjectId, name: &str) -> Result<(PathBuf, bool)> {
        let taken: HashSet<String> = self
            .db
            .prepare(
                "SELECT root_dir FROM project_settings WHERE project<>? AND root_dir IS NOT NULL",
            )?
            .query_map([project.0], |r| r.get::<_, String>(0))?
            .map(|root| root.map(|r| folder_identity(&r)))
            .collect::<rusqlite::Result<_>>()?;
        let _ = std::fs::create_dir_all(&self.projects_folder);
        let base = sanitize_folder_name(name);
        let (path, created) = (1..1000)
            .find_map(|n| {
                let candidate = match n {
                    1 => self.projects_folder.join(&base),
                    n => self.projects_folder.join(format!("{base} ({n})")),
                };
                if taken.contains(&folder_identity(&candidate.to_string_lossy())) {
                    return None;
                }
                match std::fs::create_dir(&candidate) {
                    Ok(()) => Some((candidate, true)),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
                    Err(_) => Some((candidate, false)),
                }
            })
            .unwrap_or_else(|| (self.projects_folder.join(project.0.to_string()), false));
        let tx = Transaction::new_unchecked(&self.db, Immediate)?;
        if let Some(existing) = assigned_root(&tx, project)? {
            if created {
                let _ = std::fs::remove_dir(&path);
            }
            return Ok((existing, false));
        }
        tx.execute(
            "INSERT INTO project_settings(project,root_dir,exclusions) VALUES(?,?,?)
             ON CONFLICT(project) DO UPDATE SET root_dir=excluded.root_dir",
            params![
                project.0,
                path.to_string_lossy(),
                DEFAULT_EXCLUSIONS.join(", ")
            ],
        )?;
        tx.commit()?;
        Ok((path, created))
    }
    pub fn workspace_name(&self) -> Result<String> {
        let name: Option<String> = self
            .db
            .query_row("SELECT name FROM workspace_meta WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(name.unwrap_or_else(|| "Duplex".to_owned()))
    }

    pub fn set_workspace_name(&mut self, name: &str) -> Result<()> {
        let name = required(name.trim())?.to_owned();
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT stamp FROM workspace_meta WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let stamp = next_stamp(current.unwrap_or(0));
        tx.execute(
            "INSERT INTO workspace_meta(singleton,name,stamp) VALUES(1,?,?)
             ON CONFLICT(singleton) DO UPDATE SET name=excluded.name,stamp=excluded.stamp",
            params![&name, stamp],
        )?;
        let default_channel: Uuid = tx.query_row(
            "SELECT id FROM channels WHERE project IS NULL AND is_default=1",
            [],
            |r| r.get(0),
        )?;
        tx.execute("INSERT INTO changes(channel) VALUES(?)", [default_channel])?;
        let rev = tx.last_insert_rowid();
        let payload = serde_json::to_string(&name).map_err(|_| Error::Invalid)?;
        tx.execute(
            "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'workspace',?,?)",
            params![rev, payload, stamp],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// In the order that everyone sees. Projects that nobody moved yet come last, by name.
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut stmt = self.db.prepare(
            "SELECT p.id, p.name, IFNULL(m.badge, ''), s.root_dir, IFNULL(s.exclusions, '')
             FROM projects p
             LEFT JOIN project_meta m ON m.project = p.id
             LEFT JOIN project_settings s ON s.project = p.id
             WHERE IFNULL(m.deleted, 0) = 0
             ORDER BY m.position IS NULL, m.position, p.name",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let raw_excl: String = r.get(4)?;
                Ok(Project {
                    id: ProjectId(r.get(0)?),
                    name: r.get(1)?,
                    badge: r.get(2)?,
                    root_dir: r.get(3)?,
                    exclusions: parse_exclusions(&raw_excl),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn create_project_with_badge(&mut self, name: &str, badge: &str) -> Result<duplex_core::ChannelId> {
        let ch = self.create_project(name)?;
        let badge = badge.trim();
        if !badge.is_empty() {
            let project: Uuid = self
                .db
                .query_row("SELECT project FROM channels WHERE id=?", [ch.0], |r| r.get(0))?;
            self.set_project_badge(ProjectId(project), badge)?;
        }
        Ok(ch)
    }

    pub fn set_project_badge(&mut self, project: ProjectId, badge: &str) -> Result<()> {
        let badge = badge.trim().to_owned();
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT stamp FROM project_meta WHERE project=?",
                [project.0],
                |r| r.get(0),
            )
            .optional()?;
        let stamp = next_stamp(current.unwrap_or(0));
        tx.execute(
            "INSERT INTO project_meta(project,badge,stamp) VALUES(?,?,?)
             ON CONFLICT(project) DO UPDATE SET badge=excluded.badge,stamp=excluded.stamp",
            params![project.0, &badge, stamp],
        )?;
        let default_channel: Uuid = tx.query_row(
            "SELECT id FROM channels WHERE project=? AND is_default=1",
            [project.0],
            |r| r.get(0),
        )?;
        tx.execute("INSERT INTO changes(channel) VALUES(?)", [default_channel])?;
        let rev = tx.last_insert_rowid();
        let payload = serde_json::to_string(&badge).map_err(|_| Error::Invalid)?;
        tx.execute(
            "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'badge',?,?)",
            params![rev, payload, stamp],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Renames the project and its default channel together under a fresh
    /// stamp. Peers identify projects by name, so the change carries the old
    /// name for them to find the row to rename; later changes arrive under
    /// the new name and resolve to it.
    pub fn rename_project(&mut self, project: ProjectId, name: &str) -> Result<()> {
        let name = required(name.trim())?.to_owned();
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let current: Option<(String, i64)> = tx
            .query_row(
                "SELECT p.name, IFNULL(m.name_stamp, 0) FROM projects p
                 LEFT JOIN project_meta m ON m.project = p.id WHERE p.id=?",
                [project.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((old, stamp)) = current else {
            return Err(Error::Invalid);
        };
        if old == name {
            return Ok(());
        }
        let stamp = next_stamp(stamp);
        tx.execute(
            "UPDATE projects SET name=? WHERE id=?",
            params![&name, project.0],
        )?;
        tx.execute(
            "UPDATE channels SET name=? WHERE project=? AND is_default=1",
            params![&name, project.0],
        )?;
        tx.execute(
            "INSERT INTO project_meta(project,badge,stamp,name_stamp) VALUES(?, '', 0, ?)
             ON CONFLICT(project) DO UPDATE SET name_stamp=excluded.name_stamp",
            params![project.0, stamp],
        )?;
        let default_channel: Uuid = tx.query_row(
            "SELECT id FROM channels WHERE project=? AND is_default=1",
            [project.0],
            |r| r.get(0),
        )?;
        tx.execute("INSERT INTO changes(channel) VALUES(?)", [default_channel])?;
        let rev = tx.last_insert_rowid();
        // The payload is the old name verbatim: `next_change` reads it back
        // in SQL to emit historical changes under the name they had then.
        tx.execute(
            "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'project_name',?,?)",
            params![rev, old, stamp],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Renames a workspace channel (never a project's channel, and never the
    /// workspace default: peers identify both by name, so those renames
    /// travel as project and workspace renames instead) under a fresh stamp.
    /// The change carries the old name, like a project rename, so peers can
    /// find the row to rename; later changes arrive under the new name.
    pub fn rename_channel(&mut self, channel: ChannelId, name: &str) -> Result<()> {
        let name = required(name.trim())?.to_owned();
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let current: Option<(String, Option<Uuid>, bool, i64, bool)> = tx
            .query_row(
                "SELECT c.name, c.project, c.is_default, IFNULL(m.stamp, 0), IFNULL(m.deleted, 0)
                 FROM channels c LEFT JOIN channel_meta m ON m.channel = c.id WHERE c.id=?",
                [channel.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((old, project, is_default, stamp, deleted)) = current else {
            return Err(Error::Invalid);
        };
        if project.is_some() || is_default || deleted {
            return Err(Error::Invalid);
        }
        if old == name {
            return Ok(());
        }
        let stamp = next_stamp(stamp);
        tx.execute(
            "UPDATE channels SET name=? WHERE id=?",
            params![&name, channel.0],
        )?;
        tx.execute(
            "INSERT INTO channel_meta(channel,stamp) VALUES(?,?)
             ON CONFLICT(channel) DO UPDATE SET stamp=excluded.stamp",
            params![channel.0, stamp],
        )?;
        tx.execute("INSERT INTO changes(channel) VALUES(?)", [channel.0])?;
        let rev = tx.last_insert_rowid();
        // The payload is the old name verbatim: `next_change` reads it back
        // in SQL to emit historical changes under the name they had then.
        tx.execute(
            "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'channel_name',?,?)",
            params![rev, old, stamp],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Records a workspace channel as deleted (or revived) under a fresh
    /// stamp, announced on the channel itself. The row and its history are
    /// kept, like a deleted project: the journal is sequential, so history
    /// cannot be purged without breaking peers that have not caught up, and
    /// peers resolve the channel by name. Returns whether the state changed.
    /// Only non-default workspace channels can be deleted this way; the
    /// workspace default and project channels are identified by name.
    pub fn set_channel_deleted(&mut self, channel: ChannelId, deleted: bool) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let current: Option<(Option<Uuid>, bool, bool, i64)> = tx
            .query_row(
                "SELECT c.project, c.is_default, IFNULL(m.deleted, 0), IFNULL(m.deleted_stamp, 0)
                 FROM channels c LEFT JOIN channel_meta m ON m.channel = c.id WHERE c.id=?",
                [channel.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((project, is_default, was_deleted, stamp)) = current else {
            return Err(Error::Invalid);
        };
        if project.is_some() || is_default {
            return Err(Error::Invalid);
        }
        if was_deleted == deleted {
            return Ok(false);
        }
        let stamp = next_stamp(stamp);
        tx.execute(
            "INSERT INTO channel_meta(channel,deleted,deleted_stamp) VALUES(?,?,?)
             ON CONFLICT(channel) DO UPDATE SET deleted=excluded.deleted,deleted_stamp=excluded.deleted_stamp",
            params![channel.0, deleted as i32, stamp],
        )?;
        tx.execute("INSERT INTO changes(channel) VALUES(?)", [channel.0])?;
        let rev = tx.last_insert_rowid();
        let payload = serde_json::to_string(&deleted).map_err(|_| Error::Invalid)?;
        tx.execute(
            "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'channel_deleted',?,?)",
            params![rev, payload, stamp],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Deletes a workspace channel for everyone. Its messages stay in the
    /// journal on every peer; only the listing goes away.
    pub fn delete_channel(&mut self, channel: ChannelId) -> Result<bool> {
        self.set_channel_deleted(channel, true)
    }

    /// Records the project as deleted (or revived) under a fresh stamp and
    /// announces it on the project's default channel, like a badge change.
    /// Rows are kept: the journal is sequential, so history cannot be purged
    /// without breaking peers that have not caught up. Returns whether the
    /// state changed.
    pub fn set_project_deleted(&mut self, project: ProjectId, deleted: bool) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let current: Option<(i64, bool)> = tx
            .query_row(
                "SELECT deleted_stamp, deleted FROM project_meta WHERE project=?",
                [project.0],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? != 0)),
            )
            .optional()?;
        let (stamp, was_deleted) = current.unwrap_or((0, false));
        if current.is_some() && was_deleted == deleted {
            return Ok(false);
        }
        let stamp = next_stamp(stamp);
        tx.execute(
            "INSERT INTO project_meta(project,badge,stamp,deleted,deleted_stamp) VALUES(?, '', 0, ?, ?)
             ON CONFLICT(project) DO UPDATE SET deleted=excluded.deleted, deleted_stamp=excluded.deleted_stamp",
            params![project.0, deleted as i32, stamp],
        )?;
        let default_channel: Uuid = tx.query_row(
            "SELECT id FROM channels WHERE project=? AND is_default=1",
            [project.0],
            |r| r.get(0),
        )?;
        tx.execute("INSERT INTO changes(channel) VALUES(?)", [default_channel])?;
        let rev = tx.last_insert_rowid();
        let payload = serde_json::to_string(&deleted).map_err(|_| Error::Invalid)?;
        tx.execute(
            "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'project',?,?)",
            params![rev, payload, stamp],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Deletes the project for everyone. Its folder and cached contents stay
    /// on disk; only the listing goes away.
    pub fn delete_project(&mut self, project: ProjectId) -> Result<bool> {
        self.set_project_deleted(project, true)
    }

    pub fn set_project_dir(&self, project: ProjectId, root_dir: Option<&str>) -> Result<()> {
        let clean = root_dir.map(str::trim).filter(|s| !s.is_empty());
        if let Some(root) = clean {
            let identity = folder_identity(root);
            let mut others = self.db.prepare(
                "SELECT root_dir FROM project_settings WHERE project<>? AND root_dir IS NOT NULL",
            )?;
            let mut rows = others.query([project.0])?;
            while let Some(row) = rows.next()? {
                if folder_identity(&row.get::<_, String>(0)?) == identity {
                    return Err(Error::FolderInUse);
                }
            }
        }
        self.db.execute(
            "INSERT INTO project_settings(project,root_dir,exclusions) VALUES(?,?,?)
             ON CONFLICT(project) DO UPDATE SET root_dir=excluded.root_dir",
            params![project.0, clean, DEFAULT_EXCLUSIONS.join(", ")],
        )?;
        Ok(())
    }

    pub fn set_project_exclusions(&self, project: ProjectId, exclusions: &[String]) -> Result<()> {
        let joined = exclusions
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        self.db.execute(
            "INSERT INTO project_settings(project,root_dir,exclusions) VALUES(?,NULL,?)
             ON CONFLICT(project) DO UPDATE SET exclusions=excluded.exclusions",
            params![project.0, joined],
        )?;
        Ok(())
    }

    pub fn project_files(&self, project: ProjectId) -> Result<Vec<ProjectFile>> {
        let root_dir = self.project_root(project)?;
        let mut stmt = self.db.prepare(
            "SELECT f.path, f.hash, f.size, f.modified, f.deleted, f.version, f.author,
                    l.base_hash, l.conflict_hash, l.conflict_size, l.conflict_author, f.moved_to
             FROM project_files f
             LEFT JOIN local_file_state l ON l.project = f.project AND l.path = f.path
             WHERE f.project = ?
             ORDER BY f.path",
        )?;
        let rows = stmt
            .query_map([project.0], |r| {
                let path: String = r.get(0)?;
                let hash = Hash::from_bytes(r.get(1)?);
                let size: u64 = r.get(2)?;
                let deleted: bool = r.get(4)?;
                let base_hash = r.get::<_, Option<[u8; 32]>>(7)?.map(Hash::from_bytes);
                let conflict = match (
                    r.get::<_, Option<[u8; 32]>>(8)?,
                    r.get::<_, Option<u64>>(9)?,
                    r.get::<_, Option<Uuid>>(10)?,
                ) {
                    (Some(ch), Some(cs), Some(ca)) => Some(FileConflict {
                        remote_hash: Hash::from_bytes(ch),
                        remote_size: cs,
                        remote_author: PeerId(ca),
                        stored: self.files.contains(Hash::from_bytes(ch), cs),
                    }),
                    _ => None,
                };
                // Having the content elsewhere does not put it into the folder.
                let cached = !deleted
                    && match &root_dir {
                        Some(root) if base_hash == Some(hash) => safe_join(root, &path)
                            .ok()
                            .and_then(|full| full.metadata().ok())
                            .is_some_and(|m| m.is_file() && m.len() == size),
                        Some(_) => false,
                        None => self.files.contains(hash, size),
                    };
                let stored = !deleted && !cached && self.files.contains(hash, size);
                Ok(ProjectFile {
                    project,
                    path,
                    hash,
                    size,
                    modified: r.get(3)?,
                    deleted,
                    version: r.get::<_, i64>(5)?.max(0) as u64,
                    author: PeerId(r.get(6)?),
                    base_hash,
                    conflict,
                    cached,
                    stored,
                    moved_to: r.get(11)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Deletes the version with this `hash` for everyone, whether or not it was on this disk.
    /// Returns whether peers have to know.
    pub fn delete_project_file(
        &mut self,
        project: ProjectId,
        path: &str,
        hash: Hash,
    ) -> Result<bool> {
        let path = normalize(path)?;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let ledger = Ledger {
            tx: &tx,
            project: project.0,
            me: self.peer,
        };
        let entry = ledger.entry(&path)?;
        let current = entry.as_ref().and_then(|entry| entry.heads.current());
        let listed = current.map(|current| current.hash);
        let changed = match entry {
            Some(entry) if listed == Some(hash) => {
                ledger.delete_listed(&path, entry)?;
                true
            }
            Some(entry) if listed.is_some() => ledger.delete(&path, entry, true)?,
            _ => false,
        };
        tx.commit()?;
        Ok(changed)
    }

    /// Records a write or deletion made on this disk. Returns whether peers have to know.
    pub fn record_local_file(
        &mut self,
        project: ProjectId,
        path: &str,
        hash: Hash,
        size: u64,
        modified: i64,
        deleted: bool,
    ) -> Result<bool> {
        if deleted {
            return self.delete_project_file(project, path, hash);
        }
        let path = normalize(path)?;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let ledger = Ledger {
            tx: &tx,
            project: project.0,
            me: self.peer,
        };
        let entry = ledger.entry(&path)?;
        let current = entry
            .as_ref()
            .and_then(|entry| entry.heads.current())
            .map(|current| current.hash);
        let changed = match current {
            Some(current) if current == hash => {
                ledger.synced(&path, hash)?;
                false
            }
            _ => {
                ledger.record(&path, hash, size, modified, false)?;
                true
            }
        };
        tx.commit()?;
        Ok(changed)
    }

    /// This disk now holds `hash`, an already announced version.
    pub fn mark_file_synced(&mut self, project: ProjectId, path: &str, hash: Hash) -> Result<()> {
        let path = normalize(path)?;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let ledger = Ledger {
            tx: &tx,
            project: project.0,
            me: self.peer,
        };
        ledger.arrived(&path, hash)?;
        tx.commit()?;
        Ok(())
    }

    /// Resolves a hash against locally available shared project files (either in the local
    /// content-addressed cache or verified directly from the linked project directory).
    pub(crate) fn open_shared_project_file(&self, hash: Hash) -> Result<Option<(File, u64)>> {
        let mut stmt = self.db.prepare(
            // The copy on this disk may be older than the version that is listed.
            "SELECT f.path, iif(f.hash = ?1, f.size, NULL), s.root_dir
             FROM project_files f
             LEFT JOIN local_file_state l ON l.project = f.project AND l.path = f.path
             LEFT JOIN project_settings s ON s.project = f.project
             WHERE (f.hash = ?1 OR l.base_hash = ?1) AND f.deleted = 0",
        )?;
        let rows: Vec<(String, Option<u64>, Option<String>)> = stmt
            .query_map([hash.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (rel, listed_size, root_dir) in rows {
            if let Some(size) = listed_size
                && let Ok(file) = self.files.open(hash, size)
            {
                return Ok(Some((file, size)));
            }
            if let Some(root) = root_dir
                && let Ok(full) = safe_join(Path::new(&root), &rel)
                && let Ok((disk_hash, size, _)) = duplex_files::hash_file(&full)
                && disk_hash == hash
                && let Ok(file) = File::open(&full)
            {
                return Ok(Some((file, size)));
            }
        }
        Ok(None)
    }

    pub fn project_contributors(&self, project: ProjectId) -> Result<Vec<PeerId>> {
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT author FROM (
                SELECT m.author AS author FROM messages m
                JOIN channels c ON c.id = m.channel
                WHERE c.project = ? AND m.deleted IS NULL
                UNION
                SELECT f.author AS author FROM project_files f
                WHERE f.project = ?
            )",
        )?;
        let rows = stmt
            .query_map(params![project.0, project.0], |r| Ok(PeerId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn project_by_name(&self, name: &str) -> Result<Option<Project>> {
        Ok(self
            .projects()?
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(name)))
    }

    pub fn project_root(&self, project: ProjectId) -> Result<Option<PathBuf>> {
        let root: Option<String> = self
            .db
            .query_row(
                "SELECT root_dir FROM project_settings WHERE project=?",
                [project.0],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(root.map(PathBuf::from))
    }
}
