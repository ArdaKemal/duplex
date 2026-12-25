mod governance;
pub mod images;
mod ledger;
mod merge;
mod order;
mod pins;
mod projects;
mod reconcile;
mod versions;
mod voice_rooms;
pub use governance::PendingJoinRequest;
pub use images::{ChatImage, image_store};
pub use ledger::Moved;
pub use merge::FileBaseRecord;
pub use pins::{MAX_NOTE_BYTES, MAX_WHY_BYTES, Pin, PinItem, PinnedMessage};
pub use projects::{FileConflict, ProjectFile, ProjectFileRecord};
pub use reconcile::{Recorded, Resolution};
pub use versions::Clock;
pub use voice_rooms::{VoiceRoom, lounge};
pub mod replication;
use duplex_core::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error("A name or message is required")]
    Empty,
    #[error("Invalid synchronization data or workspace")]
    Invalid,
    #[error("Message unavailable")]
    Unavailable,
    #[error("The project has no folder on this computer")]
    NoFolder,
    #[error("The file just changed. Try again")]
    Changed,
    #[error("The text is too long")]
    TooLarge,
    #[error("It is no longer pinned")]
    Unpinned,
    #[error("That name is already in use")]
    NameTaken,
    #[error("Another project uses this folder")]
    FolderInUse,
    #[error("{0:#}")]
    Disk(#[from] anyhow::Error),
}
pub type Result<T> = std::result::Result<T, Error>;

pub struct WorkspaceStore {
    db: Connection,
    chat_folder: std::path::PathBuf,
    projects_folder: std::path::PathBuf,
    pub files: duplex_files::Store,
    workspace: WorkspaceId,
    peer: PeerId,
    /// What peers call this one. They go by its key, which only the transport knows.
    public: PeerId,
}

/// Adds the project metadata columns (and the channel rename stamps) to
/// databases created before they existed.
/// Runs on both open paths: the sync engine applies changes through
/// `open_existing`, which otherwise never sees schema updates.
fn ensure_project_meta_columns(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS channel_meta (
             channel BLOB PRIMARY KEY NOT NULL REFERENCES channels(id),
             stamp INTEGER NOT NULL DEFAULT 0,
             deleted INTEGER NOT NULL DEFAULT 0,
             deleted_stamp INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS local_state (
             key TEXT PRIMARY KEY NOT NULL,
             value TEXT NOT NULL
         );",
    )?;
    let channel_columns: Vec<String> = {
        let mut stmt = db.prepare("PRAGMA table_info(channel_meta)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (name, ddl) in [
        ("deleted", "INTEGER NOT NULL DEFAULT 0"),
        ("deleted_stamp", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !channel_columns.iter().any(|c| c == name) {
            db.execute(
                &format!("ALTER TABLE channel_meta ADD COLUMN {name} {ddl}"),
                [],
            )?;
        }
    }
    let columns: Vec<String> = {
        let mut stmt = db.prepare("PRAGMA table_info(project_meta)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (name, ddl) in [
        ("deleted", "INTEGER NOT NULL DEFAULT 0"),
        ("deleted_stamp", "INTEGER NOT NULL DEFAULT 0"),
        ("name_stamp", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !columns.iter().any(|c| c == name) {
            db.execute(
                &format!("ALTER TABLE project_meta ADD COLUMN {name} {ddl}"),
                [],
            )?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobKind {
    ChatImage(ChannelId),
    Attachment,
    ProjectFile,
    PinnedImage,
    PinnedFile,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferencedBlob {
    pub hash: blake3::Hash,
    pub size: u64,
    pub author: PeerId,
    pub kind: BlobKind,
}

fn table_exists(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )
}

fn required(value: &str) -> Result<&str> {
    if value.trim().is_empty() {
        Err(Error::Empty)
    } else {
        Ok(value)
    }
}

impl WorkspaceStore {
    /// Needed to exchange changes with peers who know this one by another id than `peer`.
    pub fn known_as(mut self, public: PeerId) -> Self {
        self.public = public;
        self
    }

    /// Opens an already-initialized workspace database without re-running full
    /// schema creation or project folder provisioning.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        let _ = db.pragma_update(None, "synchronous", "NORMAL");
        db.pragma_update(None, "foreign_keys", true)?;
        ensure_project_meta_columns(&db)?;
        governance::ensure_tables(&mut db)?;
        let (workspace, peer) = db.query_row("SELECT workspace,peer FROM local", [], |r| {
            Ok((WorkspaceId(r.get(0)?), PeerId(r.get(1)?)))
        })?;
        let store = Self {
            db,
            chat_folder: path.with_extension("chat"),
            projects_folder: path.with_extension("projects"),
            files: duplex_files::Store::new(path.with_extension("files")),
            workspace,
            peer,
            public: peer,
        };
        store.ensure_pins()?;
        store.ensure_project_positions()?;
        store.ensure_voice_rooms()?;
        Ok(store)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let files = duplex_files::Store::new(path.as_ref().with_extension("files"));
        let chat_folder = path.as_ref().with_extension("chat");
        let projects_folder = path.as_ref().with_extension("projects");
        let mut db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        let _ = db.pragma_update(None, "journal_mode", "WAL");
        let _ = db.pragma_update(None, "synchronous", "NORMAL");
        db.pragma_update(None, "foreign_keys", true)?;
        let has_schema: bool = db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='meta_changes'",
                [],
                |_| Ok(true),
            )
            .unwrap_or(false);
        let (workspace, peer) = if has_schema {
            governance::ensure_tables(&mut db)?;
            db.query_row("SELECT workspace,peer FROM local", [], |r| {
                Ok((WorkspaceId(r.get(0)?), PeerId(r.get(1)?)))
            })?
        } else {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(include_str!("schema.sql"))?;
            governance::ensure_tables_in_tx(&tx)?;
            if tx.execute(
                "INSERT OR IGNORE INTO local VALUES(1,?,?)",
                params![WorkspaceId::generate().0, PeerId::generate().0],
            )? == 1
            {
                tx.execute(
                    "INSERT INTO channels VALUES(?,'General',NULL,1)",
                    [ChannelId::generate().0],
                )?;
            }
            let ids = tx.query_row("SELECT workspace,peer FROM local", [], |r| {
                Ok((WorkspaceId(r.get(0)?), PeerId(r.get(1)?)))
            })?;
            tx.commit()?;
            ids
        };
        ensure_project_meta_columns(&db)?;
        let store = Self {
            db,
            chat_folder,
            projects_folder,
            files,
            workspace,
            peer,
            public: peer,
        };
        store.ensure_pins()?;
        store.ensure_project_positions()?;
        store.ensure_voice_rooms()?;
        store.ensure_project_folders()?;
        Ok(store)
    }

    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }
    pub fn peer(&self) -> PeerId {
        self.peer
    }
    pub fn db_path(&self) -> Option<&Path> {
        self.db.path().filter(|p| !p.is_empty()).map(Path::new)
    }

    pub fn get_local_state(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT value FROM local_state WHERE key=?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_local_state(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO local_state(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn create_project(&mut self, name: &str) -> Result<ChannelId> {
        let name = required(name.trim())?.to_owned();
        // A deleted project keeps its row, so creating the name again revives
        // it (history included) instead of failing on the unique name.
        let deleted: Option<(Uuid, i64)> = self
            .db
            .query_row(
                "SELECT p.id, IFNULL(m.deleted, 0) FROM projects p
                 LEFT JOIN project_meta m ON m.project = p.id
                 WHERE p.name=?",
                [&name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((existing, 1)) = deleted {
            let project = ProjectId(existing);
            self.set_project_deleted(project, false)?;
            self.provision_project_folder(project, &name)?;
            let channel: Uuid = self.db.query_row(
                "SELECT id FROM channels WHERE project=? AND is_default=1",
                [project.0],
                |r| r.get(0),
            )?;
            return Ok(ChannelId(channel));
        }
        let project = ProjectId::generate();
        let id = ChannelId::generate();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO projects VALUES(?,?)",
            params![project.0, &name],
        )?;
        tx.execute(
            "INSERT INTO channels VALUES(?,?,?,1)",
            params![id.0, &name, project.0],
        )?;
        tx.commit()?;
        self.provision_project_folder(project, &name)?;
        Ok(id)
    }

    pub fn shared_size(&self, hash: blake3::Hash) -> Result<u64> {
        if let Some(size) = self
            .db
            .prepare_cached(
                "SELECT a.size FROM attachments a JOIN messages m ON m.id=a.message
                 WHERE a.hash=? AND m.deleted IS NULL LIMIT 1",
            )?
            .query_row([hash.as_bytes()], |r| r.get(0))
            .optional()?
        {
            return Ok(size);
        }
        if let Some(size) = self
            .db
            .prepare_cached("SELECT size FROM pins WHERE hash=? LIMIT 1")?
            .query_row([hash.as_bytes()], |r| r.get(0))
            .optional()?
        {
            return Ok(size);
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT size FROM project_files
                 WHERE hash=? AND deleted=0 LIMIT 1",
            )?
            .query_row([hash.as_bytes()], |r| r.get(0))?)
    }

    /// Lists all active content-addressed blobs referenced by pins, chat images,
    /// chat attachments, and non-deleted project files (newest first).
    pub fn referenced_blobs(&self) -> Result<Vec<ReferencedBlob>> {
        let mut out = Vec::new();
        // Pinned things matter to the team by definition, so they come first.
        for pin in self.pins()? {
            let (kind, hash, size) = match pin.item {
                PinItem::Image { image, .. } => (BlobKind::PinnedImage, image.hash, image.size),
                PinItem::File { size, hash, .. } => (BlobKind::PinnedFile, hash, size),
                _ => continue,
            };
            out.push(ReferencedBlob {
                hash: blake3::Hash::from_bytes(hash),
                size,
                author: pin.author,
                kind,
            });
        }
        {
            let mut stmt = self.db.prepare(
                "SELECT i.hash, i.size, m.author, m.channel
                 FROM chat_images i
                 JOIN messages m ON m.id = i.message
                 WHERE m.deleted IS NULL
                 ORDER BY m.created DESC, i.rowid DESC",
            )?;
            for row in stmt.query_map([], |r| {
                let raw: [u8; 32] = r.get(0)?;
                Ok(ReferencedBlob {
                    hash: blake3::Hash::from_bytes(raw),
                    size: r.get(1)?,
                    author: PeerId(r.get(2)?),
                    kind: BlobKind::ChatImage(ChannelId(r.get(3)?)),
                })
            })? {
                out.push(row?);
            }
        }
        {
            let mut stmt = self.db.prepare(
                "SELECT a.hash, a.size, m.author
                 FROM attachments a
                 JOIN messages m ON m.id = a.message
                 WHERE m.deleted IS NULL
                 ORDER BY m.created DESC, a.rowid DESC",
            )?;
            for row in stmt.query_map([], |r| {
                let raw: [u8; 32] = r.get(0)?;
                Ok(ReferencedBlob {
                    hash: blake3::Hash::from_bytes(raw),
                    size: r.get(1)?,
                    author: PeerId(r.get(2)?),
                    kind: BlobKind::Attachment,
                })
            })? {
                out.push(row?);
            }
        }
        {
            let mut stmt = self.db.prepare(
                "SELECT hash, size, author
                 FROM project_files
                 WHERE deleted = 0
                 ORDER BY modified DESC",
            )?;
            for row in stmt.query_map([], |r| {
                let raw: [u8; 32] = r.get(0)?;
                Ok(ReferencedBlob {
                    hash: blake3::Hash::from_bytes(raw),
                    size: r.get(1)?,
                    author: PeerId(r.get(2)?),
                    kind: BlobKind::ProjectFile,
                })
            })? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn chat_folder(&self) -> &Path {
        &self.chat_folder
    }

    pub fn connection(&self) -> &Connection {
        &self.db
    }
    pub fn transaction(&mut self) -> Result<rusqlite::Transaction<'_>> {
        Ok(self.db.transaction()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_deletion_columns_are_added_to_old_databases() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("duplex-migrate-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("workspace.db");
        let project = ProjectId::generate();
        let channel = ChannelId::generate();
        {
            let db = Connection::open(&path)?;
            db.execute_batch(
                "CREATE TABLE local (
                     singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                     workspace BLOB NOT NULL,
                     peer BLOB NOT NULL
                 );
                 CREATE TABLE projects (
                     id BLOB PRIMARY KEY NOT NULL,
                     name TEXT NOT NULL UNIQUE COLLATE NOCASE
                 );
                 CREATE TABLE channels (
                     id BLOB PRIMARY KEY NOT NULL,
                     name TEXT NOT NULL COLLATE NOCASE,
                     project BLOB REFERENCES projects(id),
                     is_default INTEGER NOT NULL
                 );
                 CREATE TABLE project_meta (
                     project BLOB PRIMARY KEY NOT NULL REFERENCES projects(id),
                     badge TEXT NOT NULL DEFAULT '',
                     stamp INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE project_settings (
                     project BLOB PRIMARY KEY NOT NULL REFERENCES projects(id),
                     root_dir TEXT,
                     exclusions TEXT NOT NULL DEFAULT ''
                 );
                 CREATE TABLE local_file_state (
                     project BLOB NOT NULL REFERENCES projects(id),
                     path TEXT NOT NULL,
                     base_hash BLOB,
                     base_clock TEXT,
                     conflict_hash BLOB,
                     conflict_size INTEGER,
                     conflict_author BLOB,
                     PRIMARY KEY (project, path)
                 );
                 CREATE TABLE changes (
                     revision INTEGER PRIMARY KEY AUTOINCREMENT,
                     channel BLOB NOT NULL REFERENCES channels(id),
                     message BLOB
                 );
                 CREATE TABLE meta_changes (
                     revision INTEGER PRIMARY KEY REFERENCES changes(revision),
                     kind TEXT NOT NULL,
                     payload TEXT NOT NULL,
                     stamp INTEGER NOT NULL DEFAULT 0
                 );",
            )?;
            db.execute(
                "INSERT INTO local VALUES(1,?,?)",
                params![WorkspaceId::generate().0, PeerId::generate().0],
            )?;
            db.execute(
                "INSERT INTO projects VALUES(?,?)",
                params![project.0, "Engine"],
            )?;
            db.execute(
                "INSERT INTO channels VALUES(?,?,?,1)",
                params![channel.0, "Engine", project.0],
            )?;
            db.execute(
                "INSERT INTO project_meta(project,badge,stamp) VALUES(?,'',0)",
                [project.0],
            )?;
        }
        // The sync engine's path migrates too, before any listing is read.
        let existing = WorkspaceStore::open_existing(&path)?;
        assert_eq!(existing.projects()?.len(), 1);
        drop(existing);

        let mut store = WorkspaceStore::open(&path)?;
        assert_eq!(store.projects()?.len(), 1);
        assert!(store.delete_project(project)?);
        assert!(store.projects()?.is_empty());
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn pending_join_requests_replicant_column_is_added_to_old_databases() -> Result<()> {
        for open_via_existing in [false, true] {
            let dir = std::env::temp_dir().join(format!("duplex-migrate-rep-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("workspace.db");
            {
                let store = WorkspaceStore::open(&path)?;
                drop(store);
                let db = Connection::open(&path)?;
                db.execute_batch(
                    "DROP TABLE pending_join_requests;
                     CREATE TABLE pending_join_requests (
                         pubkey BLOB PRIMARY KEY NOT NULL,
                         display_name TEXT NOT NULL,
                         invite_id BLOB NOT NULL,
                         route_key BLOB NOT NULL CHECK(length(route_key)=32),
                         requested_at INTEGER NOT NULL
                     );",
                )?;
                // A database from before the governance tables existed has
                // no user_version stamp, so the gated check runs again.
                db.pragma_update(None, "user_version", 0)?;
                db.execute(
                    "INSERT INTO pending_join_requests(pubkey, display_name, invite_id, route_key, requested_at)
                     VALUES(?1, 'Bob', ?2, ?3, 123)",
                    params![[1u8; 32].as_slice(), [2u8; 16].as_slice(), [3u8; 32].as_slice()],
                )?;
            }

            let store = if open_via_existing {
                WorkspaceStore::open_existing(&path)?
            } else {
                WorkspaceStore::open(&path)?
            };
            let pending = store.pending_join_requests()?;
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].display_name, "Bob");
            assert!(!pending[0].replicant);
            drop(store);
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }
}
