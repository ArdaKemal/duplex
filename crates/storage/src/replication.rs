mod replay;
mod signed;
use super::ledger::Ledger;
use super::pins::PinRecord;
use super::voice_rooms::RoomRecord;
use super::{Error, ProjectFileRecord, Result, WorkspaceStore, order, required, table_exists};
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
    pub(crate) project: Option<String>,
    channel: String,
    default: bool,
    message: Option<Record>,
    #[serde(default)]
    workspace_name: Option<String>,
    #[serde(default)]
    project_badge: Option<String>,
    #[serde(default)]
    pub(crate) project_rename_from: Option<String>,
    #[serde(default)]
    channel_rename_from: Option<String>,
    #[serde(default)]
    channel_deleted: Option<bool>,
    #[serde(default)]
    project_deleted: Option<bool>,
    #[serde(default)]
    file: Option<ProjectFileRecord>,
    #[serde(default)]
    pub(crate) pin: Option<PinRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) project_position: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) voice_room: Option<RoomRecord>,
    #[serde(default)]
    pub(crate) stamp: i64,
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

/// The project that was once called `old`, if none is now.
fn renamed_project(tx: &Connection, old: &str) -> rusqlite::Result<Option<(Uuid, String)>> {
    tx.query_row(
        "SELECT p.id,p.name FROM meta_changes mc
         JOIN changes x ON x.revision=mc.revision
         JOIN channels c ON c.id=x.channel
         JOIN projects p ON p.id=c.project
         WHERE mc.kind='project_name' AND mc.payload=?1 COLLATE NOCASE
           AND NOT EXISTS(SELECT 1 FROM projects WHERE name=?1)
         ORDER BY mc.revision DESC LIMIT 1",
        [old],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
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
        // Historical changes carry the project (and default channel) name
        // they had at their revision: the nearest later rename's old name,
        // or the current name when there is none. Without this a rename
        // would make earlier changes arrive under the new name before the
        // rename itself, splitting the project in two on the receiver.
        let channel_then = "CASE WHEN c.is_default=1 AND c.project IS NOT NULL THEN COALESCE((SELECT mc2.payload FROM meta_changes mc2
            JOIN changes cx2 ON cx2.revision=mc2.revision
            JOIN channels cc2 ON cc2.id=cx2.channel
            WHERE cc2.project=p.id AND mc2.kind='project_name' AND mc2.revision>x.revision
            ORDER BY mc2.revision ASC LIMIT 1), c.name)
            WHEN c.project IS NULL AND c.is_default=0 THEN COALESCE((SELECT mc2.payload FROM meta_changes mc2
            JOIN changes cx2 ON cx2.revision=mc2.revision
            WHERE cx2.channel=c.id AND mc2.kind='channel_name' AND mc2.revision>x.revision
            ORDER BY mc2.revision ASC LIMIT 1), c.name) ELSE c.name END";
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT x.revision,
        COALESCE((SELECT mc2.payload FROM meta_changes mc2
            JOIN changes cx2 ON cx2.revision=mc2.revision
            JOIN channels cc2 ON cc2.id=cx2.channel
            WHERE cc2.project=p.id AND mc2.kind='project_name' AND mc2.revision>x.revision
            ORDER BY mc2.revision ASC LIMIT 1), p.name),
        {channel_then},c.is_default,m.id,mc.kind,mc.payload,mc.stamp,
        (SELECT max(revision) FROM changes WHERE message=m.id)
        FROM changes x JOIN channels c ON x.channel=c.id LEFT JOIN projects p ON p.id=c.project
        LEFT JOIN messages m ON m.id=x.message
        LEFT JOIN meta_changes mc ON mc.revision=x.revision
        WHERE x.revision>? ORDER BY x.revision LIMIT 1"
        ))?;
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
                let mut project_rename_from = None;
                let mut channel_rename_from = None;
                let mut channel_deleted = None;
                let mut project_deleted = None;
                let mut file = None;
                let mut pin = None;
                let mut project_position = None;
                let mut voice_room = None;
                if let (Some(kind), Some(payload)) = (kind.as_deref(), payload.as_deref()) {
                    match kind {
                        "workspace" => workspace_name = serde_json::from_str(payload).ok(),
                        "badge" => project_badge = serde_json::from_str(payload).ok(),
                        "project_name" => project_rename_from = Some(payload.to_owned()),
                        "channel_name" => channel_rename_from = Some(payload.to_owned()),
                        "channel_deleted" => channel_deleted = serde_json::from_str(payload).ok(),
                        "project" => project_deleted = serde_json::from_str(payload).ok(),
                        "project_position" => project_position = payload.parse().ok(),
                        "file" => {
                            file = serde_json::from_str(payload).ok();
                            if let Some(file) = file.as_mut() {
                                ProjectFileRecord::rename_peer(file, self.peer, self.public);
                            }
                        }
                        "voice_room" => {
                            if let Ok(id) = Uuid::parse_str(payload) {
                                voice_room = RoomRecord::read(&self.db, id)?;
                            }
                        }
                        "pin" => {
                            if let Ok(id) = Uuid::parse_str(payload) {
                                pin = PinRecord::read(&self.db, id)?;
                            }
                            if let Some(pin) = pin.as_mut() {
                                pin.rename_peer(self.peer, self.public);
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
                    project_rename_from,
                    channel_rename_from,
                    channel_deleted,
                    project_deleted,
                    file,
                    pin,
                    project_position,
                    voice_room,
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
        mut change: Change,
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
        // Someone who had not heard of a rename moved the project under its old name. That
        // must not bring the old name back as another project.
        if change.project_position.is_some()
            && let Some(old) = change.project.as_deref()
            && let Some((_, now)) = renamed_project(&tx, old)?
        {
            change.channel.clone_from(&now);
            change.project = Some(now);
        }
        let name = required(&change.channel)?;
        // A rename arrives under the new name, which this peer cannot resolve
        // yet. Find the row by the old name it carries and rename it (and its
        // default channel) first, so resolution below lands on the same row.
        let mut renamed = false;
        if let (Some(old), Some(new)) = (
            change.project_rename_from.as_deref(),
            change.project.as_deref(),
        ) {
            let found: Option<(Uuid, i64)> = tx
                .query_row(
                    "SELECT p.id, IFNULL(m.name_stamp, 0) FROM projects p
                     LEFT JOIN project_meta m ON m.project = p.id WHERE p.name=?",
                    [old],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((pid, stored)) = found {
                let wins = change.stamp > stored || (change.stamp == stored && new > old);
                let taken: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM projects WHERE name=? AND id!=?)",
                    params![new, pid],
                    |r| r.get(0),
                )?;
                if wins && !taken {
                    tx.execute(
                        "UPDATE projects SET name=? WHERE id=?",
                        params![new, pid],
                    )?;
                    tx.execute(
                        "UPDATE channels SET name=? WHERE project=? AND is_default=1",
                        params![new, pid],
                    )?;
                    tx.execute(
                        "INSERT INTO project_meta(project,badge,stamp,name_stamp) VALUES(?, '', 0, ?)
                         ON CONFLICT(project) DO UPDATE SET name_stamp=excluded.name_stamp
                         WHERE excluded.name_stamp >= project_meta.name_stamp",
                        params![pid, change.stamp],
                    )?;
                    // Record the rename in our own history, so changes we
                    // forward emit the name they had at their revision.
                    let default_channel: Uuid = tx.query_row(
                        "SELECT id FROM channels WHERE project=? AND is_default=1",
                        [pid],
                        |r| r.get(0),
                    )?;
                    tx.execute("INSERT INTO changes(channel) VALUES(?)", [default_channel])?;
                    let rev = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'project_name',?,?)",
                        params![rev, old, change.stamp],
                    )?;
                    renamed = true;
                }
            }
        }
        // A workspace channel rename likewise arrives under its new name.
        // Find the row by the old name it carries and rename it first.
        if change.project.is_none()
            && !change.default
            && let (Some(old), new) = (change.channel_rename_from.as_deref(), name)
        {
            let found: Option<(Uuid, i64)> = tx
                .query_row(
                    "SELECT c.id, IFNULL(m.stamp, 0) FROM channels c
                     LEFT JOIN channel_meta m ON m.channel = c.id
                     WHERE c.project IS NULL AND c.is_default=0 AND c.name=?",
                    [old],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((cid, stored)) = found {
                let wins = change.stamp > stored || (change.stamp == stored && new > old);
                let taken: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM channels WHERE project IS NULL AND name=? AND id!=?)",
                    params![new, cid],
                    |r| r.get(0),
                )?;
                if wins && !taken {
                    tx.execute("UPDATE channels SET name=? WHERE id=?", params![new, cid])?;
                    tx.execute(
                        "INSERT INTO channel_meta(channel,stamp) VALUES(?, ?)
                         ON CONFLICT(channel) DO UPDATE SET stamp=excluded.stamp
                         WHERE excluded.stamp >= channel_meta.stamp",
                        params![cid, change.stamp],
                    )?;
                    // Record the rename in our own history, so changes we
                    // forward emit the name they had at their revision.
                    tx.execute("INSERT INTO changes(channel) VALUES(?)", [cid])?;
                    let rev = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'channel_name',?,?)",
                        params![rev, old, change.stamp],
                    )?;
                    renamed = true;
                }
            }
        }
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
        let mut changed = inserted != 0 || renamed;
        // A channel deletion (never the workspace default or a project's
        // channel: those are identified by name) tombstones the resolved
        // row under its stamp, like a project deletion.
        if change.project.is_none()
            && !change.default
            && let Some(deleted) = change.channel_deleted
        {
            changed |= tx.execute(
                "INSERT INTO channel_meta(channel,deleted,deleted_stamp) VALUES(?,?,?)
                 ON CONFLICT(channel) DO UPDATE SET deleted=excluded.deleted,deleted_stamp=excluded.deleted_stamp
                 WHERE (excluded.deleted_stamp,excluded.deleted) > (deleted_stamp,deleted)",
                params![channel, deleted as i32, change.stamp],
            )? != 0;
        }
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
        if let Some(mut pin) = change.pin {
            pin.rename_peer(self.public, self.peer);
            changed |= pin.store(&tx, project)?;
        }
        if let Some(room) = change.voice_room {
            changed |= room.store(&tx)?;
        }
        if let (Some(project), Some(position)) = (project, change.project_position) {
            changed |= order::store(&tx, project, position, change.stamp)?;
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
