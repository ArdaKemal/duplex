use super::*;

impl Node {
    pub(super) fn commit_actions(&self, actions: impl IntoIterator<Item = Action>) -> Result<()> {
        let _commit = self
            .gov
            .commit_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut db = WorkspaceStore::open_existing(&self.path)?;
        let mut ledger = self
            .gov
            .ledger
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let events = ledger.sign_checked(self.identity.signer(), actions)?;
        for ev in &events {
            if let Action::AcceptMember {
                invite_id, member, ..
            }
            | Action::AcceptReplicant {
                invite_id, member, ..
            } = &ev.action
            {
                ensure!(
                    ledger
                        .state()
                        .invites
                        .get(invite_id)
                        .is_some_and(|i| i.is_valid_at(unix_now())),
                    "Invite expired, revoked or exhausted"
                );
                ensure!(
                    !ledger.state().is_active_pin(&member.pin()),
                    "Device already active"
                );
            }
        }
        self.persist(&mut ledger, &mut db, events)?;
        *self.gov.ledger.write().unwrap_or_else(|e| e.into_inner()) = ledger;
        Ok(())
    }

    fn persist(
        &self,
        ledger: &mut Ledger,
        db: &mut WorkspaceStore,
        events: Vec<Event>,
    ) -> Result<bool> {
        let mut resolved = Vec::new();
        let added = ledger.merge_persisted(events, |delta, state| -> Result<()> {
            resolved.extend(
                self.gov
                    .pending
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .keys()
                    .filter(|k| state.route_key(&k.pin()).is_some())
                    .copied(),
            );
            db.commit_governance(delta, &resolved)?;
            Ok(())
        })?;
        for key in resolved {
            self.gov
                .pending
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            if let Some(waiter) = self
                .gov
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key)
            {
                let _ = waiter.try_send(JoinDecision::Accepted);
            }
        }
        Ok(!added.is_empty())
    }

    pub(super) fn receive_events(
        self: &Arc<Self>,
        pin: Pin,
        events: Vec<Event>,
        db: &mut WorkspaceStore,
    ) -> Result<()> {
        let changed = {
            let _commit = self
                .gov
                .commit_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut ledger = self
                .gov
                .ledger
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            ensure!(
                self.gov.authorized(ledger.state(), &pin) && ledger.state().is_active_pin(&pin),
                "Unauthorized governance sender"
            );
            let changed = self.persist(&mut ledger, db, events)?;
            if changed {
                *self.gov.ledger.write().unwrap_or_else(|e| e.into_inner()) = ledger;
            }
            changed
        };
        if !changed {
            return Ok(());
        }
        if !self
            .gov
            .ledger
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .state()
            .is_active_pin(&self.identity.fingerprint())
        {
            self.disconnect_inactive();
        }
        self.schedule_peers();
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub(super) fn disconnect_inactive(&self) {
        let inactive = {
            let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
            let state = ledger.state();
            let mut active: HashSet<_> = state.active_device_pins().iter().map(peer_id).collect();
            if !state.is_active_pin(&self.identity.fingerprint()) {
                active.clear();
            }
            self.changes
                .online_peers()
                .into_iter()
                .filter(|p| !active.contains(p))
                .collect::<Vec<_>>()
        };
        for peer in inactive {
            self.disconnect_peer(peer);
        }
    }
}
