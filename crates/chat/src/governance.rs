use super::{Chat, Error, Result};
use duplex_core::WorkspaceId;
use duplex_governance::{Event, Ledger, PublicKey, Signer};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingJoinRequest {
    pub pubkey: PublicKey,
    pub display_name: String,
    pub invite_id: [u8; 16],
    pub requested_at: i64,
}

pub(crate) fn ensure_tables(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS governance_events (
            hash BLOB PRIMARY KEY NOT NULL,
            height INTEGER NOT NULL,
            payload TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS pending_join_requests (
            pubkey BLOB PRIMARY KEY NOT NULL,
            display_name TEXT NOT NULL,
            invite_id BLOB NOT NULL,
            requested_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS network_config (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            relay_url TEXT NOT NULL DEFAULT ''
        );",
    )?;
    Ok(())
}

impl Chat {
    pub fn load_governance_events(&self) -> Result<Vec<Event>> {
        let mut stmt = self
            .db
            .prepare("SELECT payload FROM governance_events ORDER BY height, hash")?;
        let mut out = Vec::new();
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let payload = row?;
            let ev: Event = serde_json::from_str(&payload).map_err(|_| Error::Invalid)?;
            out.push(ev);
        }
        Ok(out)
    }

    pub fn save_governance_events(&mut self, events: &[Event]) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for ev in events {
            let payload = serde_json::to_string(ev).map_err(|_| Error::Invalid)?;
            tx.execute(
                "INSERT OR IGNORE INTO governance_events(hash, height, payload) VALUES(?, ?, ?)",
                params![ev.hash.as_slice(), ev.height as i64, payload],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Read an existing membership without bootstrapping ownership during discovery.
    pub fn stored_governance(&self) -> Result<Option<Ledger>> {
        let events = self.load_governance_events()?;
        if events.is_empty() {
            return Ok(None);
        }
        Ledger::from_events(events).map(Some).map_err(|_| Error::Invalid)
    }

    /// Loads the workspace governance ledger, or bootstraps Genesis with `signer` as Owner.
    pub fn ensure_governance(
        &mut self,
        signer: &Signer,
        default_owner_name: &str,
        default_device_name: &str,
    ) -> Result<Ledger> {
        if let Some(ledger) = self.stored_governance()? {
            Ok(ledger)
        } else {
            let ws_name = self.workspace_name().unwrap_or_else(|_| "Duplex".into());
            let owner_name = if default_owner_name.trim().is_empty() {
                "Owner"
            } else {
                default_owner_name.trim()
            };
            let device_name = if default_device_name.trim().is_empty() {
                "Primary device"
            } else {
                default_device_name.trim()
            };
            let ledger = Ledger::create_genesis(
                signer,
                self.workspace.0,
                ws_name,
                owner_name,
                device_name,
            )
            .map_err(|_| Error::Invalid)?;
            self.save_governance_events(ledger.events())?;
            Ok(ledger)
        }
    }

    /// Switches this local database over to a workspace that accepted our join request.
    pub fn adopt_workspace(&mut self, ledger: &Ledger, relay_url: &str) -> Result<()> {
        let state = ledger.state();
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("UPDATE local SET workspace=?", [state.workspace_id])?;
        tx.execute(
            "INSERT INTO workspace_meta(singleton, name) VALUES(1, ?)
             ON CONFLICT(singleton) DO UPDATE SET name=excluded.name",
            [&state.workspace_name],
        )?;
        tx.execute("DELETE FROM governance_events", [])?;
        for ev in ledger.events() {
            let payload = serde_json::to_string(ev).map_err(|_| Error::Invalid)?;
            tx.execute(
                "INSERT INTO governance_events(hash, height, payload) VALUES(?, ?, ?)",
                params![ev.hash.as_slice(), ev.height as i64, payload],
            )?;
        }
        tx.execute("DELETE FROM pending_join_requests", [])?;
        tx.execute("DELETE FROM peer_workspaces", [])?;
        tx.execute("DELETE FROM received", [])?;
        tx.execute(
            "INSERT INTO network_config(singleton, relay_url) VALUES(1, ?)
             ON CONFLICT(singleton) DO UPDATE SET relay_url=excluded.relay_url",
            [relay_url.trim()],
        )?;
        tx.commit()?;
        self.workspace = WorkspaceId(state.workspace_id);
        Ok(())
    }

    pub fn relay_url(&self) -> Result<String> {
        Ok(self
            .db
            .query_row(
                "SELECT relay_url FROM network_config WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_relay_url(&self, url: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO network_config(singleton, relay_url) VALUES(1, ?)
             ON CONFLICT(singleton) DO UPDATE SET relay_url=excluded.relay_url",
            [url.trim()],
        )?;
        Ok(())
    }

    pub fn pending_join_requests(&self) -> Result<Vec<PendingJoinRequest>> {
        let mut stmt = self.db.prepare(
            "SELECT pubkey, display_name, invite_id, requested_at
             FROM pending_join_requests ORDER BY requested_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let pk: Vec<u8> = r.get(0)?;
            let inv: Vec<u8> = r.get(2)?;
            let mut pk_arr = [0u8; 32];
            let mut inv_arr = [0u8; 16];
            if pk.len() == 32 {
                pk_arr.copy_from_slice(&pk);
            }
            if inv.len() == 16 {
                inv_arr.copy_from_slice(&inv);
            }
            Ok(PendingJoinRequest {
                pubkey: PublicKey(pk_arr),
                display_name: r.get(1)?,
                invite_id: inv_arr,
                requested_at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn upsert_pending_join_request(&self, req: &PendingJoinRequest) -> Result<()> {
        self.db.execute(
            "INSERT INTO pending_join_requests(pubkey, display_name, invite_id, requested_at)
             VALUES(?, ?, ?, ?)
             ON CONFLICT(pubkey) DO UPDATE SET
               display_name=excluded.display_name,
               invite_id=excluded.invite_id,
               requested_at=excluded.requested_at",
            params![
                req.pubkey.0.as_slice(),
                &req.display_name,
                req.invite_id.as_slice(),
                req.requested_at,
            ],
        )?;
        Ok(())
    }

    pub fn remove_pending_join_request(&self, pubkey: &PublicKey) -> Result<()> {
        self.db.execute(
            "DELETE FROM pending_join_requests WHERE pubkey=?",
            [pubkey.0.as_slice()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duplex_core::Uuid;
    use duplex_governance::Event;

    #[test]
    fn deserializes_v1_genesis_and_set_display_name_json() {
        let (owner, _) = Signer::generate().unwrap();
        let ws_id = Uuid::new_v4();
        let pk = owner.public_key().0;

        let mut h = blake3::Hasher::new();
        h.update(b"duplex-gov-v1");
        h.update(&0u32.to_be_bytes());
        h.update(&0u64.to_be_bytes());
        h.update(&1000i64.to_be_bytes());
        h.update(&pk);
        h.update(&[0]);
        h.update(ws_id.as_bytes());
        h.update(&4u32.to_be_bytes());
        h.update(b"Team");
        h.update(&5u32.to_be_bytes());
        h.update(b"Alice");
        let g_hash = *h.finalize().as_bytes();
        let mut g_msg = b"duplex-gov-v1".to_vec();
        g_msg.extend_from_slice(&g_hash);
        let g_sig = owner.sign(&g_msg);

        let mut h2 = blake3::Hasher::new();
        h2.update(b"duplex-gov-v1");
        h2.update(&1u32.to_be_bytes());
        h2.update(&g_hash);
        h2.update(&1u64.to_be_bytes());
        h2.update(&1010i64.to_be_bytes());
        h2.update(&pk);
        h2.update(&[4]);
        h2.update(&pk);
        h2.update(&5u32.to_be_bytes());
        h2.update(b"Bobbi");
        let r_hash = *h2.finalize().as_bytes();
        let mut r_msg = b"duplex-gov-v1".to_vec();
        r_msg.extend_from_slice(&r_hash);
        let r_sig = owner.sign(&r_msg);

        let g = format!(
            r#"{{"hash":{g_hash:?},"parents":[],"height":0,"timestamp":1000,"actor":{pk:?},"action":{{"Genesis":{{"workspace_id":"{ws_id}","workspace_name":"Team","owner_name":"Alice"}}}},"signature":{g_sig:?}}}"#
        );
        let r = format!(
            r#"{{"hash":{r_hash:?},"parents":[{g_hash:?}],"height":1,"timestamp":1010,"actor":{pk:?},"action":{{"SetDisplayName":{{"member":{pk:?},"display_name":"Bobbi"}}}},"signature":{r_sig:?}}}"#
        );
        let e0: Event = serde_json::from_str(&g).expect("parse v1 genesis");
        let e1: Event = serde_json::from_str(&r).expect("parse v1 rename");
        let ledger = Ledger::from_events(vec![e0, e1]).expect("verify v1 chain");
        assert_eq!(ledger.state().workspace_name, "Team");
        assert_eq!(ledger.state().active_members()[0].display_name, "Bobbi");
    }
}
