//! Reading kept changes again, for what an older version received but could not read.
use super::*;
use rusqlite::Transaction;
use std::collections::HashMap;

impl WorkspaceStore {
    /// Hands every kept change that contains `marker` to `apply`, along with its project here.
    pub(crate) fn replay(
        &self,
        tx: &Transaction<'_>,
        marker: &str,
        mut apply: impl FnMut(Change, Option<Uuid>) -> Result<()>,
    ) -> Result<()> {
        let kept: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='forwarded')",
            [],
            |r| r.get(0),
        )?;
        if !kept {
            return Ok(());
        }
        let Some(ledger) = self.stored_governance()? else {
            return Ok(());
        };
        let Some(genesis) = ledger.events().first().map(|event| event.hash) else {
            return Ok(());
        };
        let mut stmt = tx.prepare(
            "SELECT peer,revision,slot_signature,payload,signature FROM forwarded
             WHERE payload IS NOT NULL AND signature IS NOT NULL
               AND (instr(payload,CAST(? AS BLOB))
                 OR instr(payload,CAST('\"project_rename_from\":\"' AS BLOB)))
             ORDER BY peer,revision DESC",
        )?;
        let mut rows = stmt.query([marker])?;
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
            let project = match change.project.take() {
                Some(name) => {
                    let now = names.get(&name).unwrap_or(&name).clone();
                    if let Some(old) = change.project_rename_from.take() {
                        names.insert(old, now.clone());
                    }
                    let found = tx
                        .query_row("SELECT id FROM projects WHERE name=?", [&now], |r| {
                            r.get::<_, Uuid>(0)
                        })
                        .optional()?;
                    let found = match found {
                        None => renamed_project(tx, &now)?.map(|(id, _)| id),
                        found => found,
                    };
                    if found.is_none() {
                        continue;
                    }
                    found
                }
                None => None,
            };
            apply(change, project)?;
        }
        Ok(())
    }
}
