mod signed;
use super::ledger::Ledger;
use super::{Error, ProjectFileRecord, Result, WorkspaceStore, required};
use duplex_core::PeerId;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
pub use signed::SignedChange;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
pub struct Change {
    pub revision: i64,
    #[serde(skip)]
    snapshot: Option<i64>,
    project: Option<String>,
    channel: String,
    default: bool,
    message: Option<Record>,
    #[serde(default)]
    workspace_name: Option<String>,
    #[serde(default)]
    project_badge: Option<String>,
    #[serde(default)]
    project_deleted: Option<bool>,
    #[serde(default)]
    file: Option<ProjectFileRecord>,
    #[serde(default)]
    stamp: i64,
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: Uuid,
    body: String,
    reply: Option<Uuid>,
    created: i64,
    edited: Option<i64>,
    deleted: Option<i64>,
    images: Vec<super::ChatImage>,
    files: Vec<(String, u64, [u8; 32])>,
}

impl Record {
    /// The message as it is now, which is what every change to it carries.
    fn read(db: &Connection, id: Uuid) -> rusqlite::Result<Self> {
        let files = db
            .prepare_cached(
                "SELECT name,size,hash FROM attachments WHERE message=? ORDER BY rowid",
            )?
            .query_map([id], |f| Ok((f.get(0)?, f.get(1)?, f.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        db.prepare_cached("SELECT body,reply,created,edited,deleted FROM messages WHERE id=?")?
            .query_row([id], |r| {
                Ok(Self {
                    id,
                    body: r.get(0)?,
                    reply: r.get(1)?,
                    created: r.get(2)?,
                    edited: r.get(3)?,
                    deleted: r.get(4)?,
                    images: super::images::read(db, id)?,
                    files,
                })
            })
    }
}

impl WorkspaceStore {
    pub fn cursor(&self, peer: PeerId) -> Result<i64> {
        Ok(self
            .db
            .query_row(
                "SELECT revision FROM received WHERE peer=?",
                [peer.0],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn next_change(&self, after: i64) -> Result<Option<Change>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT x.revision,p.name,c.name,c.is_default,m.id,mc.kind,mc.payload,mc.stamp,
        (SELECT max(revision) FROM changes WHERE message=m.id)
        FROM changes x JOIN channels c ON x.channel=c.id LEFT JOIN projects p ON p.id=c.project
        LEFT JOIN messages m ON m.id=x.message
        LEFT JOIN meta_changes mc ON mc.revision=x.revision
        WHERE x.revision>? ORDER BY x.revision LIMIT 1",
        )?;
        Ok(stmt
            .query_row([after], |r| {
                let message = match r.get::<_, Option<Uuid>>(4)? {
                    Some(id) => Some(Record::read(&self.db, id)?),
                    None => None,
                };
                let kind: Option<String> = r.get(5)?;
                let payload: Option<String> = r.get(6)?;
                let mut workspace_name = None;
                let mut project_badge = None;
                let mut project_deleted = None;
                let mut file = None;
                if let (Some(kind), Some(payload)) = (kind.as_deref(), payload.as_deref()) {
                    match kind {
                        "workspace" => workspace_name = serde_json::from_str(payload).ok(),
                        "badge" => project_badge = serde_json::from_str(payload).ok(),
                        "project" => project_deleted = serde_json::from_str(payload).ok(),
                        "file" => {
                            file = serde_json::from_str(payload).ok();
                            if let Some(file) = file.as_mut() {
                                ProjectFileRecord::rename_peer(file, self.peer, self.public);
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Change {
                    revision: r.get(0)?,
                    snapshot: r.get(8)?,
                    project: r.get(1)?,
                    channel: r.get(2)?,
                    default: r.get(3)?,
                    message,
                    workspace_name,
                    project_badge,
                    project_deleted,
                    file,
                    stamp: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                })
            })
            .optional()?)
    }

    /// Standalone pairs receive records only from the authenticated transport peer.
    pub fn apply(&mut self, peer: PeerId, change: Change) -> Result<bool> {
        Ok(self.apply_inner(peer, change, None)?.unwrap_or(false))
    }

    fn apply_inner(
        &mut self,
        peer: PeerId,
        change: Change,
        signed: Option<&SignedChange>,
    ) -> Result<Option<bool>> {
        if peer == self.peer || peer == self.public {
            return Err(Error::Invalid);
        }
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
        if change.revision <= last {
            return Ok(None);
        }
        if change.revision != last + 1 {
            return Err(Error::Invalid);
        }
        if let Some(envelope) = signed
            && !envelope.cache(&tx, peer, &change)?
        {
            // An earlier slot already delivered a newer snapshot via another peer.
            tx.execute(
                "UPDATE received SET revision=? WHERE peer=?",
                params![change.revision, peer.0],
            )?;
            tx.commit()?;
            return Ok(Some(false));
        }
        let name = required(&change.channel)?;
        let project = if let Some(project) = change.project.as_deref() {
            tx.execute(
                "INSERT INTO projects VALUES(?,?) ON CONFLICT(name) DO NOTHING",
                params![Uuid::new_v4(), required(project)?],
            )?;
            Some(
                tx.query_row("SELECT id FROM projects WHERE name=?", [project], |r| {
                    r.get::<_, Uuid>(0)
                })?,
            )
        } else {
            None
        };
        if change.default && name != change.project.as_deref().unwrap_or("General") {
            return Err(Error::Invalid);
        }
        let inserted = tx.execute(
            "INSERT INTO channels VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
            params![Uuid::new_v4(), name, project, change.default],
        )?;
        let channel:Uuid=tx.query_row("SELECT id FROM channels WHERE ifnull(project,x'')=ifnull(?,x'') AND name=? AND is_default=?",params![project,name,change.default],|r|r.get(0))?;
        let mut changed = inserted != 0;
        if let Some(m) = change.message {
            if m.reply == Some(m.id)
                || (m.deleted.is_some()
                    && (!m.body.is_empty() || !m.files.is_empty() || !m.images.is_empty()))
            {
                return Err(Error::Invalid);
            }
            if m.deleted.is_none() && m.files.is_empty() && m.images.is_empty() {
                required(&m.body)?;
            }
            let reply = if let Some(parent) = m.reply {
                tx.query_row(
                    "SELECT id FROM messages WHERE channel=? AND id=?",
                    params![channel, parent],
                    |r| r.get::<_, Uuid>(0),
                )
                .optional()?
            } else {
                None
            };
            let writes=tx.execute("INSERT INTO messages(id,channel,author,body,reply,created,edited,deleted)
            VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET body=excluded.body,edited=excluded.edited,deleted=excluded.deleted
            WHERE messages.author=excluded.author AND messages.channel=excluded.channel AND messages.created=excluded.created
            AND messages.reply IS excluded.reply AND (messages.deleted IS NULL OR messages.deleted IS excluded.deleted)",
            params![m.id,channel,peer.0,m.body,reply,m.created,m.edited,m.deleted])?;
            if writes != 1 {
                return Err(Error::Invalid);
            }
            if let Some(parent) = m.reply.filter(|_| reply.is_none()) {
                tx.execute(
                    "INSERT OR IGNORE INTO waiting_replies VALUES(?,?,?)",
                    params![m.id, parent, channel],
                )?;
            }
            tx.execute("DELETE FROM chat_images WHERE message=?", [m.id])?;
            super::images::insert(&tx, m.id, &m.images)?;
            tx.execute("DELETE FROM attachments WHERE message=?", [m.id])?;
            for (name, size, hash) in m.files {
                tx.execute(
                    "INSERT INTO attachments VALUES(?,?,?,?)",
                    params![m.id, required(&name)?, size, hash],
                )?;
            }
            changed = true;
        }
        if let Some(ws_name) = change.workspace_name {
            let ws_name = required(ws_name.trim())?;
            changed |= tx.execute(
                "INSERT INTO workspace_meta(singleton,name,stamp) VALUES(1,?1,?2)
                 ON CONFLICT(singleton) DO UPDATE SET name=excluded.name,stamp=excluded.stamp
                 WHERE (excluded.stamp,excluded.name) > (stamp,name)",
                params![ws_name, change.stamp],
            )? != 0;
        }
        if let (Some(project_id), Some(badge)) = (project, change.project_badge) {
            changed |= tx.execute(
                "INSERT INTO project_meta(project,badge,stamp) VALUES(?1,?2,?3)
                 ON CONFLICT(project) DO UPDATE SET badge=excluded.badge,stamp=excluded.stamp
                 WHERE (excluded.stamp,excluded.badge) > (stamp,badge)",
                params![project_id, badge.trim(), change.stamp],
            )? != 0;
        }
        if let (Some(project_id), Some(deleted)) = (project, change.project_deleted) {
            changed |= tx.execute(
                "INSERT INTO project_meta(project,badge,stamp,deleted,deleted_stamp) VALUES(?1,'',0,?2,?3)
                 ON CONFLICT(project) DO UPDATE SET deleted=excluded.deleted,deleted_stamp=excluded.deleted_stamp
                 WHERE (excluded.deleted_stamp,excluded.deleted) > (deleted_stamp,deleted)",
                params![project_id, deleted as i32, change.stamp],
            )? != 0;
        }
        if let (Some(project), Some(mut record)) = (project, change.file) {
            record.rename_peer(self.public, self.peer);
            let ledger = Ledger {
                tx: &tx,
                project,
                me: self.peer,
            };
            ledger.receive(peer, &record)?;
            changed = true;
        }
        tx.execute(
            "INSERT OR REPLACE INTO received VALUES(?,?)",
            params![peer.0, change.revision],
        )?;
        tx.commit()?;
        if let (Some(project_id), Some(project_name)) = (project, change.project.as_deref()) {
            let deleted: i64 = self
                .db
                .query_row(
                    "SELECT IFNULL(deleted, 0) FROM project_meta WHERE project=?",
                    [project_id],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            if deleted == 0 {
                let _ =
                    self.provision_project_folder(duplex_core::ProjectId(project_id), project_name);
            }
        }
        Ok(Some(changed))
    }
}
impl WorkspaceStore {
    pub fn bind_workspace(&mut self, peer: PeerId, workspace: Uuid) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO peer_workspaces VALUES(?,?)",
            params![peer.0, workspace],
        )?;
        let existing: Uuid = self.db.query_row(
            "SELECT workspace FROM peer_workspaces WHERE peer=?",
            [peer.0],
            |r| r.get(0),
        )?;
        if existing != workspace {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
