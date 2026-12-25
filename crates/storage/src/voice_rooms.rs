//! The workspace's voice rooms, which everyone shares.
//!
//! A room is replicated as a whole, like a pin: the latest version of it wins, and once it
//! was deleted nothing brings it back. Its id is the same for everyone, so a call goes on
//! while someone renames the room.

use super::projects::next_stamp;
use super::{Error, Result, WorkspaceStore, required, table_exists};
use duplex_core::{Uuid, VoiceRoomId};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior::Immediate, params,
};
use serde::{Deserialize, Serialize};

const LOUNGE_NAME: &str = "Lounge";

/// The room that every workspace starts with.
pub fn lounge() -> VoiceRoomId {
    let mut h = blake3::Hasher::new_derive_key("duplex/voice/room/v1");
    h.update(b"lounge");
    let mut id = [0; 16];
    h.finalize_xof().fill(&mut id);
    VoiceRoomId(Uuid::from_bytes(id))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceRoom {
    pub id: VoiceRoomId,
    pub name: String,
}

/// A room on its way to a peer.
#[derive(Serialize, Deserialize)]
pub(crate) struct RoomRecord {
    id: Uuid,
    stamp: i64,
    /// Gone once it was deleted.
    name: Option<String>,
}

impl RoomRecord {
    /// The room as it is now, which is what every change to it carries.
    pub(crate) fn read(db: &Connection, id: Uuid) -> rusqlite::Result<Option<Self>> {
        db.prepare_cached("SELECT stamp,name FROM voice_rooms WHERE id=?")?
            .query_row([id], |r| {
                Ok(Self {
                    id,
                    stamp: r.get(0)?,
                    name: r.get(1)?,
                })
            })
            .optional()
    }

    /// Stores it unless something newer is known. Returns whether that changed anything.
    pub(crate) fn store(&self, tx: &Connection) -> Result<bool> {
        if self.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
            return Err(Error::Invalid);
        }
        let written = tx
            .prepare_cached(
                "INSERT INTO voice_rooms(id,stamp,name) VALUES(?,?,?)
                 ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp,name=excluded.name
                 WHERE voice_rooms.name IS NOT NULL AND (excluded.name IS NULL
                     OR (excluded.stamp,excluded.name) > (voice_rooms.stamp,voice_rooms.name))",
            )?
            .execute(params![self.id, self.stamp, self.name])?;
        Ok(written != 0)
    }
}

/// The Lounge first, then the others by name.
fn rooms(db: &Connection) -> Result<Vec<VoiceRoom>> {
    let lounge = lounge();
    let mut stmt = db.prepare_cached("SELECT id,name FROM voice_rooms")?;
    let mut rows = stmt.query([])?;
    let mut rooms = Vec::new();
    // Stored only once someone renames or deletes it.
    let mut untouched = true;
    while let Some(row) = rows.next()? {
        let id = VoiceRoomId(row.get(0)?);
        untouched &= id != lounge;
        if let Some(name) = row.get(1)? {
            rooms.push(VoiceRoom { id, name });
        }
    }
    if untouched {
        rooms.push(VoiceRoom {
            id: lounge,
            name: LOUNGE_NAME.into(),
        });
    }
    rooms.sort_by_cached_key(|room| (room.id != lounge, room.name.to_lowercase(), room.id.0));
    Ok(rooms)
}

/// Checks a name that someone here gives to a room. Two people can still pick the same one
/// at the same time, which leaves two rooms that either can rename.
fn free_name(rooms: &[VoiceRoom], id: VoiceRoomId, name: &str) -> Result<String> {
    let name = required(name.trim())?;
    let lower = name.to_lowercase();
    if rooms
        .iter()
        .any(|room| room.id != id && room.name.to_lowercase() == lower)
    {
        return Err(Error::NameTaken);
    }
    Ok(name.to_owned())
}

/// Stores a local change to a room and tells everyone about it.
fn publish(tx: &Transaction<'_>, id: VoiceRoomId, name: Option<String>) -> Result<()> {
    let known = RoomRecord::read(tx, id.0)?.map_or(0, |room| room.stamp);
    let record = RoomRecord {
        id: id.0,
        stamp: next_stamp(known),
        name,
    };
    record.store(tx)?;
    let channel: Uuid = tx.query_row(
        "SELECT id FROM channels WHERE project IS NULL AND is_default=1",
        [],
        |r| r.get(0),
    )?;
    tx.execute("INSERT INTO changes(channel) VALUES(?)", [channel])?;
    tx.execute(
        "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'voice_room',?,?)",
        params![tx.last_insert_rowid(), id.0.to_string(), record.stamp],
    )?;
    Ok(())
}

impl WorkspaceStore {
    pub fn voice_rooms(&self) -> Result<Vec<VoiceRoom>> {
        rooms(&self.db)
    }

    pub fn create_voice_room(&mut self, name: &str) -> Result<VoiceRoomId> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let id = VoiceRoomId::generate();
        let name = free_name(&rooms(&tx)?, id, name)?;
        publish(&tx, id, Some(name))?;
        tx.commit()?;
        Ok(id)
    }

    /// Returns whether that changed the name.
    pub fn rename_voice_room(&mut self, id: VoiceRoomId, name: &str) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let rooms = rooms(&tx)?;
        let Some(room) = rooms.iter().find(|room| room.id == id) else {
            return Err(Error::Invalid);
        };
        let name = free_name(&rooms, id, name)?;
        if room.name == name {
            return Ok(false);
        }
        publish(&tx, id, Some(name))?;
        tx.commit()?;
        Ok(true)
    }

    /// Deletes a room for everyone. Returns whether it was still there.
    pub fn delete_voice_room(&mut self, id: VoiceRoomId) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        if !rooms(&tx)?.iter().any(|room| room.id == id) {
            return Ok(false);
        }
        publish(&tx, id, None)?;
        tx.commit()?;
        Ok(true)
    }

    /// Adds the table to databases from before there were rooms to manage, with the changes
    /// that arrived meanwhile.
    pub(crate) fn ensure_voice_rooms(&self) -> Result<()> {
        if table_exists(&self.db, "voice_rooms")? {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.db, Immediate)?;
        if table_exists(&tx, "voice_rooms")? {
            return Ok(());
        }
        tx.execute_batch(
            "CREATE TABLE voice_rooms (
                 id BLOB PRIMARY KEY NOT NULL,
                 stamp INTEGER NOT NULL,
                 name TEXT
             );",
        )?;
        self.replay(&tx, "\"voice_room\":{", |change, _| {
            match change.voice_room.map(|room| room.store(&tx)) {
                Some(Err(Error::Invalid)) | Some(Ok(_)) | None => Ok(()),
                Some(Err(e)) => Err(e),
            }
        })?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::SignedChange;
    use duplex_governance::Signer;

    fn names(db: &WorkspaceStore) -> Vec<String> {
        let rooms = db.voice_rooms().unwrap().into_iter();
        rooms.map(|room| room.name).collect()
    }

    /// Two members of one workspace, each with their own database.
    struct Pair {
        genesis: [u8; 32],
        dbs: [WorkspaceStore; 2],
        signers: [Signer; 2],
    }

    impl Pair {
        fn new() -> anyhow::Result<Self> {
            let (alice, bob) = (Signer::generate()?.0, Signer::generate()?.0);
            Ok(Self {
                genesis: [7; 32],
                dbs: [
                    WorkspaceStore::open(":memory:")?.known_as(alice.peer_id()),
                    WorkspaceStore::open(":memory:")?.known_as(bob.peer_id()),
                ],
                signers: [alice, bob],
            })
        }

        fn sync(&mut self) -> Result<()> {
            for from in [0, 1] {
                let (signer, to) = (&self.signers[from], 1 - from);
                while let Some(change) =
                    self.dbs[from].next_change(self.dbs[to].cursor(signer.peer_id())?)?
                {
                    let signed = SignedChange::sign(change, &self.genesis, signer)?;
                    self.dbs[to].apply_signed(&self.genesis, &signed)?;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn the_lounge_keeps_the_id_that_older_versions_call_it_by() {
        assert_eq!(
            lounge().0.as_bytes()[..],
            blake3::derive_key("duplex/voice/room/v1", b"lounge")[..16]
        );
    }

    #[test]
    fn rooms_are_created_renamed_and_deleted() -> Result<()> {
        let mut db = WorkspaceStore::open(":memory:")?;
        assert_eq!(names(&db), ["Lounge"]);
        let studio = db.create_voice_room(" studio ")?;
        db.create_voice_room("Arcade")?;
        assert_eq!(names(&db), ["Lounge", "Arcade", "studio"]);

        assert!(matches!(db.create_voice_room("STUDIO"), Err(Error::NameTaken)));
        assert!(matches!(db.create_voice_room("lounge"), Err(Error::NameTaken)));
        assert!(matches!(db.create_voice_room("  "), Err(Error::Empty)));
        assert!(matches!(db.rename_voice_room(studio, "arcade"), Err(Error::NameTaken)));
        // Only the casing changes, which is not a clash with itself.
        assert!(db.rename_voice_room(studio, "Studio")?);
        assert!(!db.rename_voice_room(studio, "Studio")?);

        // The Lounge is a room like any other, apart from being there from the start.
        assert!(db.rename_voice_room(lounge(), "Zebra")?);
        assert_eq!(names(&db), ["Zebra", "Arcade", "Studio"]);
        assert!(db.delete_voice_room(lounge())?);
        assert!(!db.delete_voice_room(lounge())?);
        assert!(matches!(db.rename_voice_room(lounge(), "Back"), Err(Error::Invalid)));
        assert_eq!(names(&db), ["Arcade", "Studio"]);
        assert_ne!(db.create_voice_room("Lounge")?, lounge());
        Ok(())
    }

    #[test]
    fn everyone_ends_up_with_the_same_rooms() -> anyhow::Result<()> {
        let mut pair = Pair::new()?;
        let studio = pair.dbs[0].create_voice_room("Studio")?;
        pair.sync()?;
        assert_eq!(pair.dbs[0].voice_rooms()?, pair.dbs[1].voice_rooms()?);

        // Both rename it while apart.
        pair.dbs[0].rename_voice_room(studio, "Quiet")?;
        pair.dbs[1].rename_voice_room(studio, "Loud")?;
        pair.dbs[1].rename_voice_room(lounge(), "Kitchen")?;
        pair.sync()?;
        assert_eq!(pair.dbs[0].voice_rooms()?, pair.dbs[1].voice_rooms()?);
        assert_eq!(names(&pair.dbs[0])[0], "Kitchen");

        // A rename that is later than a deletion does not undo it.
        pair.dbs[0].delete_voice_room(studio)?;
        pair.dbs[1].rename_voice_room(studio, "Still here")?;
        pair.dbs[1].rename_voice_room(studio, "Really")?;
        pair.sync()?;
        for db in &pair.dbs {
            assert_eq!(names(db), ["Kitchen"]);
        }
        Ok(())
    }

    #[test]
    fn rooms_that_an_older_version_could_not_read_are_found_after_updating() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("duplex-rooms-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let (alice, _) = Signer::generate()?;
        let mut source = WorkspaceStore::open(":memory:")?.known_as(alice.peer_id());
        let ledger = source.ensure_governance(&alice, "Alice", "Desktop")?;
        let genesis = ledger.events()[0].hash;
        let studio = source.create_voice_room("Studio")?;
        source.rename_voice_room(studio, "Stage")?;
        source.delete_voice_room(lounge())?;

        let path = dir.join("b.db");
        let mut sink = WorkspaceStore::open(&path)?;
        sink.adopt_workspace(&ledger, "")?;
        while let Some(change) = source.next_change(sink.cursor(alice.peer_id())?)? {
            let signed = SignedChange::sign(change, &genesis, &alice)?;
            sink.apply_signed(&genesis, &signed)?;
        }
        assert_eq!(names(&sink), ["Stage"]);
        // The older version kept the changes, but had no place for the rooms.
        sink.db.execute_batch("DROP TABLE voice_rooms")?;
        drop(sink);
        for _ in 0..2 {
            assert_eq!(names(&WorkspaceStore::open_existing(&path)?), ["Stage"]);
        }
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }
}
