//! Orders that everyone shares: positions with room between them, and those of the projects.

use super::projects::next_stamp;
use super::{Result, WorkspaceStore};
use duplex_core::{ProjectId, Uuid};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior::Immediate, params,
};

/// Room between neighbors, so one can move without touching any other.
pub(crate) const GAP: i64 = 1 << 32;

/// Where something goes between two neighbors, if there is room.
pub(crate) fn between(before: Option<i64>, after: Option<i64>) -> Option<i64> {
    let position = match (before, after) {
        (None, None) => 0,
        (None, Some(after)) => after.saturating_sub(GAP),
        (Some(before), None) => before.saturating_add(GAP),
        (Some(before), Some(after)) => ((before as i128 + after as i128).div_euclid(2)) as i64,
    };
    (before.is_none_or(|b| b < position) && after.is_none_or(|a| position < a)).then_some(position)
}

struct Place {
    project: Uuid,
    /// None until someone first moves a project.
    known: Option<i64>,
    position: i64,
}

/// The projects in the order that everyone sees, with a position for each.
fn places(tx: &Connection) -> Result<Vec<Place>> {
    let mut stmt = tx.prepare_cached(
        "SELECT p.id,m.position FROM projects p
         LEFT JOIN project_meta m ON m.project=p.id
         WHERE IFNULL(m.deleted,0)=0
         ORDER BY m.position IS NULL,m.position,p.name",
    )?;
    let mut places: Vec<Place> = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let known: Option<i64> = row.get(1)?;
        let next = || between(places.last().map(|p| p.position), None).unwrap_or(i64::MAX);
        places.push(Place {
            project: row.get(0)?,
            known,
            position: known.unwrap_or_else(next),
        });
    }
    Ok(places)
}

/// Stores where a project goes and tells everyone about it.
fn publish(tx: &Transaction<'_>, project: Uuid, position: i64) -> Result<()> {
    let known: Option<i64> = tx
        .query_row(
            "SELECT position_stamp FROM project_meta WHERE project=?",
            [project],
            |r| r.get(0),
        )
        .optional()?;
    let stamp = next_stamp(known.unwrap_or(0));
    store(tx, project, position, stamp)?;
    let channel: Uuid = tx.query_row(
        "SELECT id FROM channels WHERE project=? AND is_default=1",
        [project],
        |r| r.get(0),
    )?;
    tx.execute("INSERT INTO changes(channel) VALUES(?)", [channel])?;
    tx.execute(
        "INSERT INTO meta_changes(revision,kind,payload,stamp) VALUES(?,'project_position',?,?)",
        params![tx.last_insert_rowid(), position.to_string(), stamp],
    )?;
    Ok(())
}

/// Moves the project unless a newer move is known. Returns whether that changed anything.
pub(crate) fn store(tx: &Connection, project: Uuid, position: i64, stamp: i64) -> Result<bool> {
    let written = tx.execute(
        "INSERT INTO project_meta(project,position,position_stamp) VALUES(?,?,?)
         ON CONFLICT(project) DO UPDATE SET
             position=excluded.position,position_stamp=excluded.position_stamp
         WHERE (excluded.position_stamp,excluded.position) > (position_stamp,position)",
        params![project, position, stamp],
    )?;
    Ok(written != 0)
}

impl WorkspaceStore {
    /// Puts a project in the place of another one, which moves over, for everyone.
    pub fn move_project(&mut self, project: ProjectId, place: ProjectId) -> Result<bool> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let mut places = places(&tx)?;
        let index = |wanted: ProjectId| places.iter().position(|p| p.project == wanted.0);
        let (Some(from), Some(to)) = (index(project), index(place)) else {
            return Ok(false);
        };
        if from == to {
            return Ok(false);
        }
        let mut moved = places.remove(from);
        let position = |at: Option<usize>| at.and_then(|i| places.get(i)).map(|p| p.position);
        let room = between(position(to.checked_sub(1)), position(Some(to)));
        moved.position = room.unwrap_or_default();
        places.insert(to, moved);
        if room.is_none() {
            // No room left there, so everything gets a new place.
            for (i, place) in places.iter_mut().enumerate() {
                place.position = i as i64 * GAP;
            }
        }
        for place in places.iter().filter(|p| p.known != Some(p.position)) {
            publish(&tx, place.project, place.position)?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Adds positions to databases from before projects could be moved, including the moves
    /// that arrived meanwhile.
    pub(crate) fn ensure_project_positions(&self) -> Result<()> {
        let exists = |db: &Connection| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('project_meta')
                 WHERE name='position')",
                [],
                |r| r.get::<_, bool>(0),
            )
        };
        if exists(&self.db)? {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.db, Immediate)?;
        if exists(&tx)? {
            return Ok(());
        }
        tx.execute_batch(
            "ALTER TABLE project_meta ADD COLUMN position INTEGER;
             ALTER TABLE project_meta ADD COLUMN position_stamp INTEGER NOT NULL DEFAULT 0;",
        )?;
        self.replay(&tx, "\"project_position\":", |change, project| {
            if let (Some(project), Some(position)) = (project, change.project_position) {
                store(&tx, project, position, change.stamp)?;
            }
            Ok(())
        })?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::SignedChange;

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

    fn names(db: &WorkspaceStore) -> Vec<String> {
        db.projects().unwrap().into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn a_project_can_be_moved_when_there_is_no_room_left() -> Result<()> {
        let mut db = WorkspaceStore::open(":memory:")?;
        for name in ["A", "B", "C"] {
            db.create_project(name)?;
        }
        let ids: Vec<_> = db.projects()?.iter().map(|p| p.id).collect();
        for (id, position) in ids.iter().zip([i64::MAX - 1, i64::MAX, i64::MAX]) {
            store(&db.db, id.0, position, 1)?;
        }
        assert_eq!(names(&db), ["A", "B", "C"]);
        assert!(db.move_project(ids[0], ids[2])?);
        assert_eq!(names(&db), ["B", "C", "A"]);
        assert!(db.move_project(ids[0], ids[1])?);
        assert_eq!(names(&db), ["A", "B", "C"]);
        Ok(())
    }

    #[test]
    fn moves_that_an_older_version_could_not_read_are_found_after_updating() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("duplex-moves-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let (alice, _) = duplex_governance::Signer::generate()?;
        let mut source = WorkspaceStore::open(":memory:")?.known_as(alice.peer_id());
        let ledger = source.ensure_governance(&alice, "Alice", "Desktop")?;
        let genesis = ledger.events()[0].hash;
        for name in ["A", "B", "C"] {
            source.create_project(name)?;
        }
        let ids: Vec<_> = source.projects()?.iter().map(|p| p.id).collect();
        source.move_project(ids[2], ids[0])?;
        source.rename_project(ids[2], "Z")?;
        source.move_project(ids[0], ids[1])?;

        let path = dir.join("b.db");
        let mut sink = WorkspaceStore::open(&path)?;
        sink.adopt_workspace(&ledger, "")?;
        while let Some(change) = source.next_change(sink.cursor(alice.peer_id())?)? {
            let signed = SignedChange::sign(change, &genesis, &alice)?;
            sink.apply_signed(&genesis, &signed)?;
        }
        assert_eq!(names(&sink), ["Z", "B", "A"]);
        // The older version kept the changes, but had no place for the positions.
        sink.db.execute_batch(
            "ALTER TABLE project_meta DROP COLUMN position;
             ALTER TABLE project_meta DROP COLUMN position_stamp;",
        )?;
        drop(sink);
        for _ in 0..2 {
            assert_eq!(names(&WorkspaceStore::open_existing(&path)?), ["Z", "B", "A"]);
        }
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }
}
