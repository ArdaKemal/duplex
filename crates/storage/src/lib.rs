mod governance;
pub mod images;
mod ledger;
mod merge;
mod projects;
mod reconcile;
mod versions;
pub use governance::PendingJoinRequest;
pub use images::ChatImage;
pub use ledger::Moved;
pub use projects::{FileConflict, ProjectFile, ProjectFileRecord};
pub use reconcile::{Recorded, Resolution};
pub use versions::Clock;
pub mod replication;
use duplex_core::*;
use rusqlite::{Connection, params};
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
    #[error("The message is too large to send")]
    TooLarge,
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

fn required(value: &str) -> Result<&str> {
    if value.trim().is_empty() {
        Err(Error::Empty)
    } else {
        Ok(value)
    }
}

/// Brings databases up to date that were made before these columns existed.
fn add_missing_columns(db: &Connection) -> Result<()> {
    for (table, column) in [
        ("project_files", "heads TEXT"),
        ("project_files", "moved_to TEXT"),
        ("local_file_state", "base_clock TEXT"),
        ("workspace_meta", "stamp INTEGER NOT NULL DEFAULT 0"),
        ("project_meta", "stamp INTEGER NOT NULL DEFAULT 0"),
        ("meta_changes", "stamp INTEGER NOT NULL DEFAULT 0"),
    ] {
        let name = column.split(' ').next().unwrap_or_default();
        let known: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name=?)",
            [table, name],
            |r| r.get(0),
        )?;
        if !known {
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column}"))?;
        }
    }
    Ok(())
}

impl WorkspaceStore {
    /// Needed to exchange changes with peers who know this one by another id than `peer`.
    pub fn known_as(mut self, public: PeerId) -> Self {
        self.public = public;
        self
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
            add_missing_columns(&db)?;
            governance::ensure_tables(&db)?;
            db.query_row("SELECT workspace,peer FROM local", [], |r| {
                Ok((WorkspaceId(r.get(0)?), PeerId(r.get(1)?)))
            })?
        } else {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(include_str!("schema.sql"))?;
            governance::ensure_tables(&tx)?;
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
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS file_bases (
                id INTEGER PRIMARY KEY, project BLOB NOT NULL, path TEXT NOT NULL,
                hash BLOB NOT NULL, size INTEGER NOT NULL, clock TEXT NOT NULL,
                UNIQUE(project, path, clock)
            );
            CREATE INDEX IF NOT EXISTS file_bases_by_path ON file_bases(project, path, id);",
        )?;
        let store = Self {
            db,
            chat_folder,
            projects_folder,
            files,
            workspace,
            peer,
            public: peer,
        };
        store.ensure_project_folders()?;
        Ok(store)
    }

    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }
    pub fn peer(&self) -> PeerId {
        self.peer
    }

    pub fn create_project(&mut self, name: &str) -> Result<ChannelId> {
        let name = required(name.trim())?.to_owned();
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
        Ok(self
            .db
            .prepare_cached(
                "SELECT a.size FROM attachments a JOIN messages m ON m.id=a.message
             WHERE a.hash=? AND m.deleted IS NULL LIMIT 1",
            )?
            .query_row([hash.as_bytes()], |r| r.get(0))?)
    }

    pub fn connection(&self) -> &Connection {
        &self.db
    }
    pub fn transaction(&mut self) -> Result<rusqlite::Transaction<'_>> {
        Ok(self.db.transaction()?)
    }
}
