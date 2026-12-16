mod governance;
mod images;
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
    #[error("{0:#}")]
    Disk(#[from] anyhow::Error),
}
pub type Result<T> = std::result::Result<T, Error>;

pub struct Chat {
    db: Connection,
    chat_folder: std::path::PathBuf,
    projects_folder: std::path::PathBuf,
    pub files: duplex_files::Store,
    workspace: WorkspaceId,
    peer: PeerId,
    /// What peers call this one. They go by its key, which only the transport knows.
    public: PeerId,
}

#[derive(Debug, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub size: u64,
    pub hash: blake3::Hash,
}

pub struct Message {
    pub seq: i64,
    pub id: MessageId,
    pub author: PeerId,
    pub body: String,
    pub reply: Option<MessageId>,
    pub created: i64,
    pub edited: Option<i64>,
    pub deleted: Option<i64>,
    pub images: Vec<ChatImage>,
    pub attachments: Vec<Attachment>,
    pub partial: std::collections::HashMap<blake3::Hash, u64>,
    pub cached: std::collections::HashSet<blake3::Hash>,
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

impl Chat {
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
        let chat = Self {
            db,
            chat_folder,
            projects_folder,
            files,
            workspace,
            peer,
            public: peer,
        };
        chat.ensure_project_folders()?;
        Ok(chat)
    }

    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }
    pub fn peer(&self) -> PeerId {
        self.peer
    }

    pub fn channels(&self) -> Result<Vec<Channel>> {
        let mut stmt = self.db.prepare("SELECT id,name,project,is_default FROM channels ORDER BY project IS NOT NULL,project,is_default DESC,name")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(Channel {
                    id: ChannelId(r.get(0)?),
                    name: r.get(1)?,
                    project: r.get::<_, Option<Uuid>>(2)?.map(ProjectId),
                    is_default: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn create_project(&mut self, name: &str) -> Result<ChannelId> {
        let name = required(name.trim())?.to_owned();
        let project = ProjectId::generate();
        let id = ChannelId::generate();
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO projects VALUES(?,?)", params![project.0, &name])?;
        tx.execute(
            "INSERT INTO channels VALUES(?,?,?,1)",
            params![id.0, &name, project.0],
        )?;
        tx.commit()?;
        self.provision_project_folder(project, &name)?;
        Ok(id)
    }

    pub fn create_channel(&self, project: Option<ProjectId>, name: &str) -> Result<ChannelId> {
        let id = ChannelId::generate();
        self.db.execute(
            "INSERT INTO channels VALUES(?,?,?,0)",
            params![id.0, required(name.trim())?, project.map(|p| p.0)],
        )?;
        Ok(id)
    }

    pub fn send(
        &mut self,
        channel: ChannelId,
        body: &str,
        reply: Option<MessageId>,
        attachments: &[Attachment],
    ) -> Result<MessageId> {
        self.send_message(channel, body, reply, attachments, &[])
    }

    pub fn send_message(
        &mut self,
        channel: ChannelId,
        body: &str,
        reply: Option<MessageId>,
        attachments: &[Attachment],
        images: &[ChatImage],
    ) -> Result<MessageId> {
        if attachments.is_empty() && images.is_empty() {
            required(body)?;
        }
        let id = MessageId::generate();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO messages(id,channel,author,body,reply) VALUES(?,?,?,?,?)",
            params![id.0, channel.0, self.peer.0, body, reply.map(|m| m.0)],
        )?;
        images::insert(&tx, id.0, images)?;
        for a in attachments {
            tx.execute(
                "INSERT INTO attachments VALUES(?,?,?,?)",
                params![id.0, required(&a.name)?, a.size, a.hash.as_bytes()],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn edit(&self, id: MessageId, body: &str) -> Result<()> {
        if self.db.execute("UPDATE messages SET body=?,edited=unixepoch() WHERE id=? AND author=? AND deleted IS NULL",params![required(body)?,id.0,self.peer.0])? == 0 {return Err(Error::Unavailable)}
        Ok(())
    }

    pub fn delete(&mut self, id: MessageId) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE messages SET body='',deleted=unixepoch() WHERE id=? AND author=? AND deleted IS NULL",params![id.0,self.peer.0])? == 0 {return Err(Error::Unavailable)}
        tx.execute("DELETE FROM chat_images WHERE message=?", [id.0])?;
        tx.execute("DELETE FROM attachments WHERE message=?", [id.0])?;
        tx.commit()?;
        Ok(())
    }

    pub fn shared_size(&self, hash: blake3::Hash) -> Result<u64> {
        Ok(self.db.prepare_cached(
            "SELECT a.size FROM attachments a JOIN messages m ON m.id=a.message
             WHERE a.hash=? AND m.deleted IS NULL LIMIT 1"
        )?.query_row([hash.as_bytes()], |r| r.get(0))?)
    }

    /// Newest first. Pass the last sequence number to fetch older messages.
    pub fn history(
        &self,
        channel: ChannelId,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<Message>> {
        let mut stmt=self.db.prepare("SELECT seq,id,author,body,reply,created,edited,deleted FROM messages WHERE channel=? AND seq<? ORDER BY seq DESC LIMIT ?")?;
        let mut files = self
            .db
            .prepare("SELECT name,size,hash FROM attachments WHERE message=? ORDER BY rowid")?;
        let rows = stmt.query_map(params![channel.0, before.unwrap_or(i64::MAX), limit], |r| {
            let id = MessageId(r.get(1)?);
            let attachments: Vec<Attachment> = files
                .query_map([id.0], |f| {
                    Ok(Attachment {
                        name: f.get(0)?,
                        size: f.get(1)?,
                        hash: blake3::Hash::from_bytes(f.get(2)?),
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Message {
                seq: r.get(0)?,
                id,
                author: PeerId(r.get(2)?),
                body: r.get(3)?,
                reply: r.get::<_, Option<Uuid>>(4)?.map(MessageId),
                created: r.get(5)?,
                edited: r.get(6)?,
                deleted: r.get(7)?,
                images: images::read(&self.db, id.0)?,
                partial: attachments
                    .iter()
                    .filter_map(|a| {
                        let n = self.files.partial_size(a.hash);
                        (n > 0 && n <= a.size).then_some((a.hash, n))
                    })
                    .collect(),
                cached: attachments
                    .iter()
                    .filter(|a| self.files.contains(a.hash, a.size))
                    .map(|a| a.hash)
                    .collect(),
                attachments,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
