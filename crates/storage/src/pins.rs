//! What people pinned to the board, for the workspace or for one of its projects.
//!
//! A pin is replicated as a whole: the latest version of it wins, and once it was unpinned
//! nothing brings it back. The journal only names the pin, so no outdated text is kept.

use super::projects::next_stamp;
use super::replication::SignedChange;
use super::{ChatImage, Error, Result, WorkspaceStore};
use duplex_core::{ChannelId, MessageId, PeerId, PinId, ProjectId, Uuid};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior::Immediate, params,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const MAX_NOTE_BYTES: usize = 8 * 1024;
pub const MAX_WHY_BYTES: usize = 512;
const MAX_NAME_BYTES: usize = 4096;
/// Room between neighbors, so a pin can move without touching any other.
const GAP: i64 = 1 << 32;
/// Characters of a pinned message to load. The rest is a click away.
const EXCERPT: i64 = 600;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinItem {
    Note(String),
    /// A picture from outside the workspace, as it was when it was pinned.
    Image { name: String, image: ChatImage },
    /// A file from outside the workspace, as it was when it was pinned.
    File {
        name: String,
        size: u64,
        hash: [u8; 32],
    },
    /// The path of a file in the pin's project, whatever it contains by now.
    ProjectFile(String),
    Message(Uuid),
}

impl PinItem {
    fn validate(&self, project: Option<Uuid>) -> Result<()> {
        let name = match self {
            Self::Note(text) if text.trim().is_empty() => return Err(Error::Empty),
            Self::Note(text) if text.len() > MAX_NOTE_BYTES => return Err(Error::TooLarge),
            Self::Note(_) | Self::Message(_) => return Ok(()),
            Self::Image { name, image } => {
                image.validate()?;
                name
            }
            Self::File { name, size, .. } => {
                if i64::try_from(*size).is_err() {
                    return Err(Error::Invalid);
                }
                name
            }
            Self::ProjectFile(_) if project.is_none() => return Err(Error::Invalid),
            Self::ProjectFile(path) => path,
        };
        if name.is_empty() || name.len() > MAX_NAME_BYTES {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// The content that nothing but the pin may refer to.
    fn blob(&self) -> Option<([u8; 32], u64)> {
        match self {
            Self::Image { image, .. } => Some((image.hash, image.size)),
            Self::File { size, hash, .. } => Some((*hash, *size)),
            _ => None,
        }
    }
}

/// A pinned message as it reads now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedMessage {
    pub channel: ChannelId,
    pub seq: i64,
    pub author: PeerId,
    /// The beginning of the text.
    pub body: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub id: PinId,
    /// `None` for the workspace itself.
    pub project: Option<ProjectId>,
    /// Who pinned it.
    pub author: PeerId,
    pub item: PinItem,
    pub why: String,
    pub created: i64,
    /// Whether the content of an image or file is on this computer.
    pub stored: bool,
    /// For [`PinItem::Message`], unless it was deleted or has not arrived yet.
    pub message: Option<PinnedMessage>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Content {
    item: PinItem,
    why: String,
    position: i64,
    created: i64,
}

impl Content {
    fn validate(&self, project: Option<Uuid>) -> Result<()> {
        if self.why.len() > MAX_WHY_BYTES {
            return Err(Error::TooLarge);
        }
        self.item.validate(project)
    }
}

/// A pin on its way to a peer.
#[derive(Serialize, Deserialize)]
pub(crate) struct PinRecord {
    id: Uuid,
    author: Uuid,
    stamp: i64,
    /// Gone once it was unpinned.
    content: Option<Content>,
}

impl PinRecord {
    /// The pin as it is now, which is what every change to it carries.
    pub(crate) fn read(db: &Connection, id: Uuid) -> rusqlite::Result<Option<Self>> {
        let found: Option<(Uuid, i64, Option<String>)> = db
            .prepare_cached("SELECT author,stamp,content FROM pins WHERE id=?")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        Ok(found.and_then(|(author, stamp, raw)| {
            // Unreadable content is not the same as none, which would unpin it for everyone.
            let content = raw.map(|raw| serde_json::from_str(&raw)).transpose().ok()?;
            Some(Self {
                id,
                author,
                stamp,
                content,
            })
        }))
    }

    /// Everyone stores their own pins under an id that nobody else knows.
    pub(crate) fn rename_peer(&mut self, from: PeerId, to: PeerId) {
        if self.author == from.0 {
            self.author = to.0;
        }
    }

    /// Stores it unless something newer is known. Returns whether that changed anything.
    pub(crate) fn store(&self, tx: &Connection, project: Option<Uuid>) -> Result<bool> {
        // Whatever is wrong with it stays wrong, so it must not be tried again.
        if let Some(content) = &self.content {
            content.validate(project).map_err(|_| Error::Invalid)?;
        }
        let blob = self.content.as_ref().and_then(|c| c.item.blob());
        let content = self
            .content
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Error::Invalid)?;
        let written = tx
            .prepare_cached(
                "INSERT INTO pins(id,project,author,stamp,content,hash,size) VALUES(?,?,?,?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET
                     stamp=excluded.stamp,content=excluded.content,hash=excluded.hash,size=excluded.size
                 WHERE pins.content IS NOT NULL AND (excluded.content IS NULL
                     OR (excluded.stamp,excluded.content) > (pins.stamp,pins.content))",
            )?
            .execute(params![
                self.id,
                project,
                self.author,
                self.stamp,
                content,
                blob.map(|(hash, _)| hash),
                blob.map(|(_, size)| size),
            ])?;
        Ok(written != 0)
    }
}

/// Where a pin goes between two neighbors, if there is room.
fn between(before: Option<i64>, after: Option<i64>) -> Option<i64> {
    let position = match (before, after) {
        (None, None) => 0,
        (None, Some(after)) => after.saturating_sub(GAP),
        (Some(before), None) => before.saturating_add(GAP),
        (Some(before), Some(after)) => ((before as i128 + after as i128).div_euclid(2)) as i64,
    };
    (before.is_none_or(|b| b < position) && after.is_none_or(|a| position < a)).then_some(position)
}

/// The pins of one scope in the order that everyone sees.
fn scope(tx: &Connection, project: Option<Uuid>) -> Result<Vec<(Uuid, Content)>> {
    let mut stmt =
        tx.prepare_cached("SELECT id,content FROM pins WHERE project IS ? AND content IS NOT NULL")?;
    let mut pins = Vec::new();
    let mut rows = stmt.query([project])?;
    while let Some(row) = rows.next()? {
        if let Ok(content) = serde_json::from_str::<Content>(&row.get::<_, String>(1)?) {
            pins.push((row.get(0)?, content));
        }
    }
    pins.sort_by_key(|(id, content)| (content.position, *id));
    Ok(pins)
}

/// Stores a local change to a pin and tells everyone about it.
fn publish(
    tx: &Transaction<'_>,
    project: Option<Uuid>,
    id: Uuid,
    author: Uuid,
    content: Option<Content>,
) -> Result<()> {
    let known: Option<i64> = tx
        .query_row("SELECT stamp FROM pins WHERE id=?", [id], |r| r.get(0))
        .optional()?;
    let record = PinRecord {
        id,
        author,
        stamp: next_stamp(known.unwrap_or(0)),
        content,
    };
    record.store(tx, project)?;
    let channel: Uuid = tx.query_row(
        "SELECT id FROM channels WHERE project IS ? AND is_default=1",
        [project],
        |r| r.get(0),
    )?;
    tx.execute("INSERT INTO changes(channel) VALUES(?)", [channel])?;
    tx.execute(
        "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'pin',?,?)",
        params![tx.last_insert_rowid(), id.to_string(), record.stamp],
    )?;
    Ok(())
}

/// Scope, author and content of a pin that is still on the board.
fn pinned(tx: &Connection, id: PinId) -> Result<(Option<Uuid>, Uuid, Content)> {
    let found: Option<(Option<Uuid>, Uuid, String)> = tx
        .query_row(
            "SELECT project,author,content FROM pins WHERE id=? AND content IS NOT NULL",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (project, author, raw) = found.ok_or(Error::Unpinned)?;
    let content = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
    Ok((project, author, content))
}

impl WorkspaceStore {
    /// Everything on the board, each scope in its own order.
    pub fn pins(&self) -> Result<Vec<Pin>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT p.id,p.project,p.author,p.content FROM pins p
             LEFT JOIN project_meta m ON m.project=p.project
             WHERE p.content IS NOT NULL AND IFNULL(m.deleted,0)=0",
        )?;
        let mut messages = self.db.prepare_cached(
            "SELECT m.channel,m.seq,m.author,substr(m.body,1,?) FROM messages m
             LEFT JOIN channel_meta c ON c.channel=m.channel
             WHERE m.id=? AND m.deleted IS NULL AND IFNULL(c.deleted,0)=0",
        )?;
        let mut pins = Vec::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let Ok(content) = serde_json::from_str::<Content>(&row.get::<_, String>(3)?) else {
                continue;
            };
            let message = match content.item {
                PinItem::Message(id) => messages
                    .query_row(params![EXCERPT, id], |r| {
                        Ok(PinnedMessage {
                            channel: ChannelId(r.get(0)?),
                            seq: r.get(1)?,
                            author: PeerId(r.get(2)?),
                            body: r.get(3)?,
                        })
                    })
                    .optional()?,
                _ => None,
            };
            let stored = content.item.blob().is_some_and(|(hash, size)| {
                self.files.contains(blake3::Hash::from_bytes(hash), size)
            });
            let pin = Pin {
                stored,
                id: PinId(row.get(0)?),
                project: row.get::<_, Option<Uuid>>(1)?.map(ProjectId),
                author: PeerId(row.get(2)?),
                item: content.item,
                why: content.why,
                created: content.created,
                message,
            };
            pins.push((content.position, pin));
        }
        pins.sort_by_key(|(position, pin)| (*position, pin.id.0));
        Ok(pins.into_iter().map(|(_, pin)| pin).collect())
    }

    /// Pins `item` in front of the others. Something that is pinned there already stays as it is.
    pub fn create_pin(
        &mut self,
        project: Option<ProjectId>,
        item: PinItem,
        why: &str,
    ) -> Result<PinId> {
        let project = project.map(|p| p.0);
        let author = self.peer.0;
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let others = scope(&tx, project)?;
        if let Some((id, _)) = others.iter().find(|(_, content)| content.item == item) {
            return Ok(PinId(*id));
        }
        let content = Content {
            item,
            why: why.trim().to_owned(),
            position: between(None, others.first().map(|(_, c)| c.position)).unwrap_or(i64::MIN),
            created: tx.query_row("SELECT unixepoch()", [], |r| r.get(0))?,
        };
        content.validate(project)?;
        let id = PinId::generate();
        publish(&tx, project, id.0, author, Some(content))?;
        tx.commit()?;
        Ok(id)
    }

    /// Changes why something is pinned and, for a note, what it says.
    pub fn edit_pin(&mut self, id: PinId, note: Option<&str>, why: &str) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let (project, author, old) = pinned(&tx, id)?;
        let mut content = old.clone();
        content.why = why.trim().to_owned();
        if let (PinItem::Note(text), Some(note)) = (&mut content.item, note) {
            *text = note.trim().to_owned();
        }
        if content == old {
            return Ok(false);
        }
        content.validate(project)?;
        publish(&tx, project, id.0, author, Some(content))?;
        tx.commit()?;
        Ok(true)
    }

    /// Puts a pin in the place of another one, which moves over.
    pub fn move_pin(&mut self, id: PinId, place: PinId) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let (project, author, mut content) = pinned(&tx, id)?;
        let mut pins = scope(&tx, project)?;
        let index = |wanted: PinId| pins.iter().position(|(id, _)| *id == wanted.0);
        let (Some(from), Some(to)) = (index(id), index(place)) else {
            return Ok(false);
        };
        if from == to {
            return Ok(false);
        }
        let moved = pins.remove(from);
        let position = |at: Option<usize>| at.and_then(|i| pins.get(i)).map(|(_, c)| c.position);
        if let Some(position) = between(position(to.checked_sub(1)), position(Some(to))) {
            content.position = position;
            publish(&tx, project, id.0, author, Some(content))?;
        } else {
            // No room left there, so everything gets a new place.
            pins.insert(to, moved);
            for (i, (id, mut content)) in pins.into_iter().enumerate() {
                let position = i as i64 * GAP;
                if content.position != position {
                    content.position = position;
                    let (_, author, _) = pinned(&tx, PinId(id))?;
                    publish(&tx, project, id, author, Some(content))?;
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Takes a pin off the board for everyone. Returns whether it was still there.
    pub fn remove_pin(&mut self, id: PinId) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let (project, author, _) = match pinned(&tx, id) {
            Err(Error::Unpinned) => return Ok(false),
            found => found?,
        };
        publish(&tx, project, id.0, author, None)?;
        tx.commit()?;
        Ok(true)
    }

    /// Adds the table to databases from before there were pins. Versions without them kept
    /// the signed changes they could not read, so whatever was pinned meanwhile is in there.
    pub(crate) fn ensure_pins(&self) -> Result<()> {
        let exists = |db: &Connection, table: &str| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
                [table],
                |r| r.get::<_, bool>(0),
            )
        };
        if exists(&self.db, "pins")? {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.db, Immediate)?;
        if exists(&tx, "pins")? {
            return Ok(());
        }
        tx.execute_batch(
            "CREATE TABLE pins (
                 id BLOB PRIMARY KEY NOT NULL,
                 project BLOB REFERENCES projects(id),
                 author BLOB NOT NULL,
                 stamp INTEGER NOT NULL,
                 content TEXT,
                 hash BLOB,
                 size INTEGER
             );
             CREATE INDEX pins_by_hash ON pins(hash) WHERE hash IS NOT NULL;",
        )?;
        if exists(&tx, "forwarded")? {
            self.replay_pins(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn replay_pins(&self, tx: &Transaction<'_>) -> Result<()> {
        let Some(ledger) = self.stored_governance()? else {
            return Ok(());
        };
        let Some(genesis) = ledger.events().first().map(|event| event.hash) else {
            return Ok(());
        };
        let mut stmt = tx.prepare(
            "SELECT peer,revision,slot_signature,payload,signature FROM forwarded
             WHERE payload IS NOT NULL AND signature IS NOT NULL
               AND (instr(payload,CAST('\"pin\":{' AS BLOB))
                 OR instr(payload,CAST('\"project_rename_from\":\"' AS BLOB)))
             ORDER BY peer,revision DESC",
        )?;
        let mut rows = stmt.query([])?;
        // What a project of that name is called now, going back in time through one journal.
        let mut names: HashMap<String, String> = HashMap::new();
        let mut journal = None;
        while let Some(row) = rows.next()? {
            let peer = PeerId(row.get(0)?);
            if journal.replace(peer) != Some(peer) {
                names.clear();
            }
            let Some(author) = ledger.state().device_for_peer(peer) else {
                continue;
            };
            let envelope =
                SignedChange::stored(author, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?);
            let Ok(mut change) = envelope.verify(&genesis) else {
                continue;
            };
            let project = change.project.take().map(|name| {
                let now = names.get(&name).unwrap_or(&name).clone();
                if let Some(old) = change.project_rename_from.take() {
                    names.insert(old, now.clone());
                }
                now
            });
            let Some(pin) = change.pin else { continue };
            let project = match project {
                Some(name) => {
                    let found = tx
                        .query_row("SELECT id FROM projects WHERE name=?", [name], |r| {
                            r.get::<_, Uuid>(0)
                        })
                        .optional()?;
                    if found.is_none() {
                        continue;
                    }
                    found
                }
                None => None,
            };
            match pin.store(tx, project) {
                Ok(_) | Err(Error::Invalid) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl Pin {
    pub fn message_id(&self) -> Option<MessageId> {
        match self.item {
            PinItem::Message(id) => Some(MessageId(id)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_leave_room_or_say_there_is_none() {
        assert_eq!(between(None, None), Some(0));
        assert_eq!(between(None, Some(0)), Some(-GAP));
        assert_eq!(between(Some(0), None), Some(GAP));
        assert_eq!(between(Some(0), Some(10)), Some(5));
        assert_eq!(between(Some(-3), Some(-1)), Some(-2));
        assert_eq!(between(Some(4), Some(5)), None);
        assert_eq!(between(Some(4), Some(4)), None);
        assert_eq!(between(None, Some(i64::MIN)), None);
        assert_eq!(between(Some(i64::MAX), None), None);
        assert_eq!(between(Some(i64::MIN), Some(i64::MAX)), Some(-1));
    }

    #[test]
    fn pins_that_an_older_version_could_not_read_are_found_after_updating() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("duplex-replay-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let (alice, _) = duplex_governance::Signer::generate()?;
        let mut source = WorkspaceStore::open(":memory:")?.known_as(alice.peer_id());
        let ledger = source.ensure_governance(&alice, "Alice", "Desktop")?;
        let genesis = ledger.events()[0].hash;
        source.create_project("Engine")?;
        let engine = source.projects()?[0].id;
        let note = |text: &str| PinItem::Note(text.into());
        source.create_pin(Some(engine), note("before the rename"), "")?;
        source.rename_project(engine, "Motor")?;
        source.create_pin(Some(engine), note("after the rename"), "")?;
        let gone = source.create_pin(None, note("unpinned"), "")?;
        source.remove_pin(gone)?;
        source.create_pin(None, note("for everyone"), "why")?;

        let path = dir.join("b.db");
        let mut sink = WorkspaceStore::open(&path)?;
        sink.adopt_workspace(&ledger, "")?;
        while let Some(change) = source.next_change(sink.cursor(alice.peer_id())?)? {
            let signed = SignedChange::sign(change, &genesis, &alice)?;
            sink.apply_signed(&genesis, &signed)?;
        }
        let expected = sink.pins()?;
        assert_eq!(expected.len(), 3);
        // The older version kept the changes, but had no place for the pins.
        sink.db.execute_batch("DROP TABLE pins")?;
        drop(sink);
        for _ in 0..2 {
            let updated = WorkspaceStore::open_existing(&path)?;
            assert_eq!(updated.pins()?, expected);
        }
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }
}
