use super::*;

impl Node {
    pub(crate) fn pair_device(&self, device: PublicKey, key: [u8; 32]) -> Result<()> {
        ensure!(
            self.gov.can_bootstrap(&device.pin()),
            "Manual pairing unavailable"
        );
        self.gov.route_key.validate(key)?;
        if self
            .gov
            .ledger
            .read()
            .unwrap()
            .state()
            .paired_key(self.gov.local, &device.pin())
            != Some(key)
        {
            self.commit_actions([Action::PairDevice { device, key }])?;
            self.broadcast_governance();
        }
        Ok(())
    }

    pub(super) fn commit_actions(&self, actions: impl IntoIterator<Item = Action>) -> Result<()> {
        let _commit = self.gov.commit_lock.lock().unwrap();
        let mut db = WorkspaceStore::open_existing(&self.path)?;
        let mut ledger = self.gov.ledger.read().unwrap().clone();
        let events = ledger.sign_checked(self.identity.signer(), actions)?;
        for ev in &events {
            if let Action::AcceptMember {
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
        *self.gov.ledger.write().unwrap() = ledger;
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
                    .unwrap()
                    .keys()
                    .filter(|k| state.route_key(&k.pin()).is_some())
                    .copied(),
            );
            db.commit_governance(delta, &resolved)?;
            Ok(())
        })?;
        for key in resolved {
            self.gov.pending.write().unwrap().remove(&key);
            if let Some(waiter) = self.gov.waiters.lock().unwrap().remove(&key) {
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
            let _commit = self.gov.commit_lock.lock().unwrap();
            let mut ledger = self.gov.ledger.read().unwrap().clone();
            ensure!(
                self.gov.authorized(ledger.state(), &pin) && ledger.state().is_active_pin(&pin),
                "Unauthorized governance sender"
            );
            let changed = self.persist(&mut ledger, db, events)?;
            if changed {
                *self.gov.ledger.write().unwrap() = ledger;
            }
            changed
        };
        if !changed {
            return Ok(());
        }
        self.disconnect_inactive();
        self.schedule_peers();
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub(super) fn disconnect_inactive(&self) {
        let inactive = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            let mut active: HashSet<_> = state.active_device_pins().iter().map(peer_id).collect();
            active.extend(
                self.gov
                    .configured
                    .iter()
                    .filter(|pin| self.gov.authorized(state, pin))
                    .map(peer_id),
            );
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
