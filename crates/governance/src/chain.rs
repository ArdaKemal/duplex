mod resolve;

use crate::{Error, PublicKey, Result, Signer, UserId};
use duplex_core::Uuid;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

const GOV_DOMAIN_V1: &[u8] = b"duplex-gov-v1";
const GOV_DOMAIN_V2: &[u8] = b"duplex-gov-v2";
const MAX_NAME_LEN: usize = 64;

/// Role of a member in the workspace (applies to all linked devices of that user).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Owner,
    Member,
}

/// Delegatable workspace permissions. Extensible for future voting/quorum rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    /// Allowed to create invites and accept pending join requests.
    pub accept_users: bool,
}

impl Permissions {
    pub const OWNER: Self = Self { accept_users: true };
}

/// Proof of authorization for membership actions.
/// Designed so future quorum/voting approvals can be added as new variants without
/// changing the signed event envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Approval {
    /// Directly authorized by the event's signer (Owner or delegated `accept_users`).
    Direct,
}

/// Governance state transitions recorded on the signed workspace DAG.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Block 0: establishes workspace id, name, and immutable Owner (with their first device).
    Genesis {
        workspace_id: Uuid,
        workspace_name: String,
        owner_name: String,
        #[serde(default = "default_device_name")]
        owner_device_name: String,
    },
    /// Adds a new user (with their initial device) to the workspace.
    AcceptMember {
        member: PublicKey,
        display_name: String,
        #[serde(default = "default_device_name")]
        device_name: String,
        invite_id: [u8; 16],
        approval: Approval,
    },
    /// Owner updates a member's permissions.
    SetPermissions {
        #[serde(alias = "member")]
        user: UserId,
        permissions: Permissions,
    },
    /// Owner removes a member and revokes all of their linked devices (cannot remove Owner).
    RemoveMember {
        #[serde(alias = "member")]
        user: UserId,
    },
    /// Updates a member's display name (signed by any active device of `user` or Owner).
    SetDisplayName {
        #[serde(alias = "member")]
        user: UserId,
        display_name: String,
    },
    /// Registers an invite code hash so any authorized device can validate join requests.
    PublishInvite {
        invite_id: [u8; 16],
        code_hash: [u8; 32],
        expires_at: Option<i64>,
        max_uses: Option<u32>,
    },
    /// Revokes an existing invite so no further requests using it are accepted.
    RevokeInvite { invite_id: [u8; 16] },
    /// Links an additional device to an existing user's account.
    /// Signed by any active device currently linked to `user`.
    LinkDevice {
        user: UserId,
        device: PublicKey,
        device_name: String,
    },
    /// Revokes a linked device from a user's account.
    /// Signed by any active device of `user` (cannot leave user with 0 devices) or by Owner.
    RevokeDevice { user: UserId, device: PublicKey },
    /// Authenticated X25519 public key for pairwise rendezvous only.
    BindRoute { device: PublicKey, key: [u8; 32] },
    /// Local owner grants a configured standalone pairing after pinned QUIC.
    PairDevice { device: PublicKey, key: [u8; 32] },
}

fn default_device_name() -> String {
    "Primary device".to_owned()
}

/// One signed, hash-chained governance event (node in the workspace Merkle DAG).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub hash: [u8; 32],
    pub parents: Vec<[u8; 32]>,
    pub height: u64,
    pub timestamp: i64,
    /// The specific Ed25519 device key that signed this event.
    pub actor: PublicKey,
    pub action: Action,
    pub signature: Vec<u8>,
}

impl Event {
    /// Deterministic canonical hash of the event contents (excluding `hash` and `signature`).
    pub fn compute_hash(
        parents: &[[u8; 32]],
        height: u64,
        timestamp: i64,
        actor: &PublicKey,
        action: &Action,
    ) -> [u8; 32] {
        Self::compute_hash_versioned(parents, height, timestamp, actor, action, false)
    }

    fn compute_hash_versioned(
        parents: &[[u8; 32]],
        height: u64,
        timestamp: i64,
        actor: &PublicKey,
        action: &Action,
        v1: bool,
    ) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(if v1 { GOV_DOMAIN_V1 } else { GOV_DOMAIN_V2 });
        h.update(&(parents.len() as u32).to_be_bytes());
        for p in parents {
            h.update(p);
        }
        h.update(&height.to_be_bytes());
        h.update(&timestamp.to_be_bytes());
        h.update(&actor.0);
        hash_action(&mut h, action, v1);
        *h.finalize().as_bytes()
    }

    pub fn verify_crypto(&self) -> Result<()> {
        let v2_hash = Self::compute_hash_versioned(
            &self.parents,
            self.height,
            self.timestamp,
            &self.actor,
            &self.action,
            false,
        );
        let domain = if self.hash == v2_hash {
            GOV_DOMAIN_V2
        } else {
            let v1_hash = Self::compute_hash_versioned(
                &self.parents,
                self.height,
                self.timestamp,
                &self.actor,
                &self.action,
                true,
            );
            if self.hash == v1_hash
                && !matches!(
                    self.action,
                    Action::LinkDevice { .. }
                        | Action::RevokeDevice { .. }
                        | Action::BindRoute { .. }
                        | Action::PairDevice { .. }
                )
            {
                GOV_DOMAIN_V1
            } else {
                return Err(Error::InvalidHash);
            }
        };
        let mut msg = Vec::with_capacity(domain.len() + 32);
        msg.extend_from_slice(domain);
        msg.extend_from_slice(&self.hash);
        self.actor.verify(&msg, &self.signature)
    }

    fn sign(
        signer: &Signer,
        mut parents: Vec<[u8; 32]>,
        height: u64,
        timestamp: i64,
        action: Action,
    ) -> Self {
        parents.sort();
        parents.dedup();
        let actor = signer.public_key();
        let hash = Self::compute_hash(&parents, height, timestamp, &actor, &action);
        let mut msg = Vec::with_capacity(GOV_DOMAIN_V2.len() + 32);
        msg.extend_from_slice(GOV_DOMAIN_V2);
        msg.extend_from_slice(&hash);
        let signature = signer.sign(&msg);
        Self {
            hash,
            parents,
            height,
            timestamp,
            actor,
            action,
            signature,
        }
    }
}

fn hash_str(h: &mut blake3::Hasher, s: &str) {
    h.update(&(s.len() as u32).to_be_bytes());
    h.update(s.as_bytes());
}

fn hash_opt_i64(h: &mut blake3::Hasher, v: Option<i64>) {
    match v {
        Some(n) => {
            h.update(&[1]);
            h.update(&n.to_be_bytes());
        }
        None => {
            h.update(&[0]);
        }
    }
}

fn hash_opt_u32(h: &mut blake3::Hasher, v: Option<u32>) {
    match v {
        Some(n) => {
            h.update(&[1]);
            h.update(&n.to_be_bytes());
        }
        None => {
            h.update(&[0]);
        }
    }
}

fn hash_action(h: &mut blake3::Hasher, action: &Action, v1: bool) {
    match action {
        Action::Genesis {
            workspace_id,
            workspace_name,
            owner_name,
            owner_device_name,
        } => {
            h.update(&[0]);
            h.update(workspace_id.as_bytes());
            hash_str(h, workspace_name);
            hash_str(h, owner_name);
            if !v1 {
                hash_str(h, owner_device_name);
            }
        }
        Action::AcceptMember {
            member,
            display_name,
            device_name,
            invite_id,
            approval,
        } => {
            h.update(&[1]);
            h.update(&member.0);
            hash_str(h, display_name);
            if !v1 {
                hash_str(h, device_name);
            }
            h.update(invite_id);
            match approval {
                Approval::Direct => {
                    h.update(&[0]);
                }
            }
        }
        Action::SetPermissions { user, permissions } => {
            h.update(&[2]);
            h.update(&user.0.0);
            h.update(&[u8::from(permissions.accept_users)]);
        }
        Action::RemoveMember { user } => {
            h.update(&[3]);
            h.update(&user.0.0);
        }
        Action::SetDisplayName { user, display_name } => {
            h.update(&[4]);
            h.update(&user.0.0);
            hash_str(h, display_name);
        }
        Action::PublishInvite {
            invite_id,
            code_hash,
            expires_at,
            max_uses,
        } => {
            h.update(&[5]);
            h.update(invite_id);
            h.update(code_hash);
            hash_opt_i64(h, *expires_at);
            hash_opt_u32(h, *max_uses);
        }
        Action::RevokeInvite { invite_id } => {
            h.update(&[6]);
            h.update(invite_id);
        }
        Action::LinkDevice {
            user,
            device,
            device_name,
        } => {
            h.update(&[7]);
            h.update(&user.0.0);
            h.update(&device.0);
            hash_str(h, device_name);
        }
        Action::BindRoute { device, key } | Action::PairDevice { device, key } => {
            h.update(&[if matches!(action, Action::BindRoute { .. }) {
                9
            } else {
                10
            }]);
            h.update(&device.0);
            h.update(key);
        }
        Action::RevokeDevice { user, device } => {
            h.update(&[8]);
            h.update(&user.0.0);
            h.update(&device.0);
        }
    }
}

/// One physical device linked to a workspace member's account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub public_key: PublicKey,
    pub name: String,
    pub linked_at: i64,
    pub linked_by: PublicKey,
    pub active: bool,
}

/// Materialized view of a workspace member derived from replaying the governance chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberInfo {
    pub user_id: UserId,
    pub display_name: String,
    pub role: Role,
    pub permissions: Permissions,
    pub joined_at: i64,
    pub added_by: UserId,
    pub active: bool,
    pub devices: BTreeMap<PublicKey, DeviceInfo>,
}

impl MemberInfo {
    pub fn can_accept_users(&self) -> bool {
        self.active && (self.role == Role::Owner || self.permissions.accept_users)
    }

    pub fn active_devices(&self) -> Vec<&DeviceInfo> {
        let mut list: Vec<&DeviceInfo> = self.devices.values().filter(|d| d.active).collect();
        list.sort_by(|a, b| {
            a.linked_at
                .cmp(&b.linked_at)
                .then_with(|| a.public_key.cmp(&b.public_key))
        });
        list
    }

    pub fn has_active_device(&self, key: &PublicKey) -> bool {
        self.active && self.devices.get(key).is_some_and(|d| d.active)
    }
}

/// Materialized invite state derived from replaying the governance chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteRecord {
    pub invite_id: [u8; 16],
    pub code_hash: [u8; 32],
    pub created_by: UserId,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub max_uses: Option<u32>,
    pub uses: u32,
    pub revoked: bool,
}

impl InviteRecord {
    pub fn is_valid_at(&self, now: i64) -> bool {
        if self.revoked {
            return false;
        }
        if let Some(exp) = self.expires_at
            && now > exp
        {
            return false;
        }
        if let Some(max) = self.max_uses
            && self.uses >= max
        {
            return false;
        }
        true
    }
}

/// Deterministic workspace membership, device, and permission state computed from the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceState {
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub owner: UserId,
    pub members: BTreeMap<UserId, MemberInfo>,
    pub invites: BTreeMap<[u8; 16], InviteRecord>,
    routes: HashMap<blake3::Hash, [u8; 32]>,
    paired: HashMap<blake3::Hash, [u8; 32]>,
    admissions: HashMap<blake3::Hash, [u8; 32]>,
    membership_revision: [u8; 32],
    by_device: HashMap<PublicKey, UserId>,
    by_pin: HashMap<blake3::Hash, PublicKey>,
    by_peer: HashMap<duplex_core::PeerId, PublicKey>,
}

impl WorkspaceState {
    /// Immutable cryptographic anchor of the workspace (Genesis Owner's initial key pin).
    pub fn owner_pin(&self) -> blake3::Hash {
        self.owner.pin()
    }

    pub fn active_members(&self) -> Vec<&MemberInfo> {
        let mut list: Vec<&MemberInfo> = self.members.values().filter(|m| m.active).collect();
        list.sort_by(|a, b| {
            let a_owner = a.role == Role::Owner;
            let b_owner = b.role == Role::Owner;
            b_owner
                .cmp(&a_owner)
                .then_with(|| b.permissions.accept_users.cmp(&a.permissions.accept_users))
                .then_with(|| a.joined_at.cmp(&b.joined_at))
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
        list
    }

    pub fn member(&self, user: &UserId) -> Option<&MemberInfo> {
        self.members.get(user).filter(|m| m.active)
    }

    pub fn user_for_device(&self, device: &PublicKey) -> Option<UserId> {
        let uid = *self.by_device.get(device)?;
        self.members
            .get(&uid)
            .filter(|m| m.has_active_device(device))
            .map(|_| uid)
    }

    pub fn member_by_device(&self, device: &PublicKey) -> Option<&MemberInfo> {
        let uid = self.user_for_device(device)?;
        self.member(&uid)
    }

    pub fn member_by_pin(&self, pin: &blake3::Hash) -> Option<&MemberInfo> {
        let device = self.by_pin.get(pin)?;
        self.member_by_device(device)
    }

    pub fn device_for_peer(&self, peer: duplex_core::PeerId) -> Option<PublicKey> {
        self.by_peer.get(&peer).copied()
    }

    pub fn member_by_peer(&self, peer: duplex_core::PeerId) -> Option<&MemberInfo> {
        let device = self.by_peer.get(&peer)?;
        self.member_by_device(device)
    }

    pub fn route_key(&self, pin: &blake3::Hash) -> Option<[u8; 32]> {
        self.routes
            .get(pin)
            .copied()
            .filter(|_| self.is_active_pin(pin))
    }

    pub fn membership_revision(&self) -> [u8; 32] {
        self.membership_revision
    }

    pub fn admission(&self, pin: &blake3::Hash) -> Option<[u8; 32]> {
        self.admissions
            .get(pin)
            .copied()
            .filter(|_| self.is_active_pin(pin))
    }

    pub fn can_pair(&self, local: PublicKey, pin: &blake3::Hash) -> bool {
        self.owner.0 == local
            && self.is_owner_device(&local)
            && self.by_device.len() == 1
            && !self.by_pin.contains_key(pin)
    }

    pub fn paired_key(&self, local: PublicKey, pin: &blake3::Hash) -> Option<[u8; 32]> {
        self.paired
            .get(pin)
            .copied()
            .filter(|_| self.can_pair(local, pin))
    }

    pub fn is_active_pin(&self, pin: &blake3::Hash) -> bool {
        self.member_by_pin(pin).is_some()
    }

    pub fn can_accept_device(&self, device: &PublicKey) -> bool {
        self.member_by_device(device)
            .is_some_and(MemberInfo::can_accept_users)
    }

    pub fn is_owner_device(&self, device: &PublicKey) -> bool {
        self.user_for_device(device) == Some(self.owner)
    }

    pub fn active_device_count(&self) -> usize {
        self.members
            .values()
            .filter(|m| m.active)
            .flat_map(|m| m.devices.values())
            .filter(|d| d.active)
            .count()
    }

    /// All active device pins across all active workspace members.
    pub fn active_device_pins(&self) -> Vec<blake3::Hash> {
        self.members
            .values()
            .filter(|m| m.active)
            .flat_map(|m| m.devices.values().filter(|d| d.active))
            .map(|d| d.public_key.pin())
            .collect()
    }

    pub fn validate_invite_token(&self, token: &[u8; 16], now: i64) -> Option<[u8; 16]> {
        let code_hash = crate::invite::hash_invite_token(token);
        let invite_id = crate::invite::derive_invite_id(token);
        let record = self.invites.get(&invite_id)?;
        if record.code_hash == code_hash && record.is_valid_at(now) {
            Some(invite_id)
        } else {
            None
        }
    }

    pub fn active_invites(&self, now: i64) -> Vec<&InviteRecord> {
        let mut list: Vec<&InviteRecord> = self
            .invites
            .values()
            .filter(|inv| inv.is_valid_at(now))
            .collect();
        list.sort_by_key(|i| std::cmp::Reverse(i.created_at));
        list
    }
}

/// Verified, hash-chained governance ledger for one workspace.
#[derive(Clone, Debug)]
pub struct Ledger {
    events: Vec<Event>,
    checkpoints: Vec<[u8; 32]>,
    by_hash: HashMap<[u8; 32], usize>,
    tips: BTreeSet<[u8; 32]>,
    state: WorkspaceState,
}

fn extend_checkpoint(checkpoints: &mut Vec<[u8; 32]>, event: &Event) {
    let mut h = blake3::Hasher::new_derive_key("duplex/governance/prefix/v1");
    h.update(checkpoints.last().unwrap_or(&[0; 32]));
    h.update(&event.hash);
    checkpoints.push(*h.finalize().as_bytes());
}

impl Ledger {
    pub fn checkpoint(&self, count: usize) -> Option<[u8; 32]> {
        count
            .checked_sub(1)
            .and_then(|i| self.checkpoints.get(i).copied())
    }

    pub fn create_genesis(
        signer: &Signer,
        workspace_id: Uuid,
        workspace_name: impl Into<String>,
        owner_name: impl Into<String>,
        owner_device_name: impl Into<String>,
    ) -> Result<Self> {
        let workspace_name = sanitize_name(&workspace_name.into())?;
        let owner_name = sanitize_name(&owner_name.into())?;
        let owner_device_name = sanitize_name(&owner_device_name.into())?;
        let genesis = Event::sign(
            signer,
            Vec::new(),
            0,
            unix_now(),
            Action::Genesis {
                workspace_id,
                workspace_name,
                owner_name,
                owner_device_name,
            },
        );
        Self::from_events(vec![genesis])
    }

    /// Verifies a history from Genesis and resolves its state.
    pub fn from_events(events: Vec<Event>) -> Result<Self> {
        Self::build(verify(events)?)
    }

    /// Verifies a chain and asserts it is anchored to the expected Owner's Genesis pin.
    pub fn from_events_anchored(
        events: Vec<Event>,
        expected_owner_pin: blake3::Hash,
    ) -> Result<Self> {
        let ledger = Self::from_events(events)?;
        if ledger.state.owner_pin() != expected_owner_pin {
            return Err(Error::OwnerMismatch);
        }
        Ok(ledger)
    }

    pub fn state(&self) -> &WorkspaceState {
        &self.state
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn tips(&self) -> Vec<[u8; 32]> {
        self.tips.iter().copied().collect()
    }

    pub fn contains(&self, hash: &[u8; 32]) -> bool {
        self.by_hash.contains_key(hash)
    }

    pub fn position(&self, hash: &[u8; 32]) -> Option<usize> {
        self.by_hash.get(hash).copied()
    }

    pub fn sign_actions(
        &self,
        signer: &Signer,
        actions: impl IntoIterator<Item = Action>,
    ) -> Vec<Event> {
        let mut parents = self.tips();
        let mut height = self.events.last().unwrap().height;
        actions
            .into_iter()
            .map(|action| {
                height += 1;
                let ev = Event::sign(
                    signer,
                    std::mem::take(&mut parents),
                    height,
                    unix_now(),
                    action,
                );
                parents.push(ev.hash);
                ev
            })
            .collect()
    }

    /// Signs actions on top of every tip, or fails with the reason the first
    /// one would not take effect. Nothing known races these events.
    pub fn sign_checked(
        &self,
        signer: &Signer,
        actions: impl IntoIterator<Item = Action>,
    ) -> Result<Vec<Event>> {
        let events = self.sign_actions(signer, actions);
        let mut state = self.state.clone();
        for event in &events {
            apply_action(&mut state, event)?;
        }
        Ok(events)
    }

    pub fn append(&mut self, signer: &Signer, action: Action) -> Result<Event> {
        let events = self.sign_checked(signer, [action])?;
        Ok(self.merge(events)?.pop().unwrap())
    }

    pub fn merge(&mut self, incoming: Vec<Event>) -> Result<Vec<Event>> {
        self.merge_persisted(incoming, |_, _| Ok(()))
    }

    /// Stage changes, persist the validated delta, then publish. Only forged
    /// or malformed events fail. An event that its author was not allowed to
    /// make stays in history without effect.
    pub fn merge_persisted<E: From<Error>>(
        &mut self,
        incoming: Vec<Event>,
        persist: impl FnOnce(&[Event], &WorkspaceState) -> std::result::Result<(), E>,
    ) -> std::result::Result<Vec<Event>, E> {
        let added = self.admit(incoming)?;
        if added.is_empty() {
            return Ok(added);
        }
        if !self.extends_head(&added) {
            // Concurrent events can void others anywhere in history.
            let mut events = self.events.clone();
            events.extend(added.iter().cloned());
            events.sort_by_key(|e| (e.height, e.hash));
            let candidate = Self::build(events)?;
            persist(&added, &candidate.state)?;
            *self = candidate;
            return Ok(added);
        }
        // Nothing known races a line of events on top of every tip, so they
        // apply in order.
        let mut state = self.state.clone();
        for event in &added {
            let _ = apply_action(&mut state, event);
        }
        persist(&added, &state)?;
        self.state = state;
        for event in &added {
            for parent in &event.parents {
                self.tips.remove(parent);
            }
            self.tips.insert(event.hash);
            self.by_hash.insert(event.hash, self.events.len());
            extend_checkpoint(&mut self.checkpoints, event);
            self.events.push(event.clone());
        }
        Ok(added)
    }

    /// The unknown events in canonical order, with hashes, signatures and
    /// links checked.
    fn admit(&self, incoming: Vec<Event>) -> Result<Vec<Event>> {
        let mut seen = HashSet::new();
        let mut added: Vec<_> = incoming
            .into_iter()
            .filter(|e| !self.contains(&e.hash) && seen.insert(e.hash))
            .collect();
        added.sort_by_key(|e| (e.height, e.hash));
        let mut heights = HashMap::new();
        for event in &added {
            event.verify_crypto()?;
            if matches!(event.action, Action::Genesis { .. }) {
                return Err(Error::MultipleGenesis);
            }
            let mut max = None;
            for parent in &event.parents {
                let height = self
                    .position(parent)
                    .map(|i| self.events[i].height)
                    .or_else(|| heights.get(parent).copied())
                    .ok_or(Error::MissingParent)?;
                max = max.max(Some(height));
            }
            if max.ok_or(Error::MissingParent)?.checked_add(1) != Some(event.height) {
                return Err(Error::InvalidHeight);
            }
            heights.insert(event.hash, event.height);
        }
        Ok(added)
    }

    /// Whether the events form one line that descends from every tip.
    fn extends_head(&self, events: &[Event]) -> bool {
        self.tips.iter().all(|tip| events[0].parents.contains(tip))
            && events.windows(2).all(|w| w[1].parents.contains(&w[0].hash))
    }

    /// Indexes verified events in canonical order and resolves their state.
    fn build(events: Vec<Event>) -> Result<Self> {
        let mut by_hash = HashMap::with_capacity(events.len());
        let mut checkpoints = Vec::with_capacity(events.len());
        let mut tips = BTreeSet::new();
        for (i, event) in events.iter().enumerate() {
            for parent in &event.parents {
                tips.remove(parent);
            }
            tips.insert(event.hash);
            by_hash.insert(event.hash, i);
            extend_checkpoint(&mut checkpoints, event);
        }
        let state = resolve::resolve(&events, &by_hash)?;
        Ok(Self {
            events,
            checkpoints,
            by_hash,
            tips,
            state,
        })
    }
}

/// Checks every event's hash, signature and links, and returns the events in
/// canonical order, Genesis first.
fn verify(events: Vec<Event>) -> Result<Vec<Event>> {
    let mut map: HashMap<[u8; 32], Event> = HashMap::with_capacity(events.len());
    for event in events {
        event.verify_crypto()?;
        map.insert(event.hash, event);
    }
    let mut genesis = false;
    for event in map.values() {
        if matches!(event.action, Action::Genesis { .. }) {
            if event.height != 0 || !event.parents.is_empty() {
                return Err(Error::InvalidGenesis);
            }
            if std::mem::replace(&mut genesis, true) {
                return Err(Error::MultipleGenesis);
            }
            continue;
        }
        let mut max = None;
        for parent in &event.parents {
            max = max.max(Some(map.get(parent).ok_or(Error::MissingParent)?.height));
        }
        if max.ok_or(Error::MissingParent)?.checked_add(1) != Some(event.height) {
            return Err(Error::InvalidHeight);
        }
    }
    if !genesis {
        return Err(Error::MissingGenesis);
    }
    let mut ordered: Vec<Event> = map.into_values().collect();
    ordered.sort_by_key(|e| (e.height, e.hash));
    Ok(ordered)
}

/// The state that the Genesis event establishes.
fn genesis(first: &Event) -> Result<WorkspaceState> {
    let Action::Genesis {
        workspace_id,
        workspace_name,
        owner_name,
        owner_device_name,
    } = &first.action
    else {
        return Err(Error::MissingGenesis);
    };
    let owner = UserId(first.actor);
    let device = DeviceInfo {
        public_key: first.actor,
        name: sanitize_name(owner_device_name)?,
        linked_at: first.timestamp,
        linked_by: first.actor,
        active: true,
    };
    let mut state = WorkspaceState {
        workspace_id: *workspace_id,
        workspace_name: sanitize_name(workspace_name)?,
        owner,
        members: BTreeMap::new(),
        invites: BTreeMap::new(),
        routes: HashMap::new(),
        paired: HashMap::new(),
        admissions: HashMap::new(),
        membership_revision: first.hash,
        by_device: HashMap::new(),
        by_pin: HashMap::new(),
        by_peer: HashMap::new(),
    };
    state.members.insert(
        owner,
        MemberInfo {
            user_id: owner,
            display_name: sanitize_name(owner_name)?,
            role: Role::Owner,
            permissions: Permissions::OWNER,
            joined_at: first.timestamp,
            added_by: owner,
            active: true,
            devices: BTreeMap::from([(first.actor, device)]),
        },
    );
    index_device(&mut state, owner, first.actor);
    state.admissions.insert(first.actor.pin(), first.hash);
    Ok(state)
}

fn index_device(state: &mut WorkspaceState, user: UserId, device: PublicKey) {
    state.by_device.insert(device, user);
    state.by_pin.insert(device.pin(), device);
    state.by_peer.insert(device.peer_id(), device);
}

/// Applies one event, or returns why it cannot take effect and leaves the
/// state unchanged.
fn apply_action(state: &mut WorkspaceState, ev: &Event) -> Result<()> {
    let actor_uid = state
        .user_for_device(&ev.actor)
        .ok_or(Error::Unauthorized)?;

    match &ev.action {
        Action::Genesis { .. } => return Err(Error::MultipleGenesis),
        Action::BindRoute { device, key } => {
            let info = state
                .member_by_device(device)
                .and_then(|m| m.devices.get(device))
                .ok_or(Error::UnknownDevice)?;
            if *device != ev.actor
                && (info.linked_by != ev.actor || state.routes.contains_key(&device.pin()))
            {
                return Err(Error::Unauthorized);
            }
            state.routes.insert(device.pin(), *key);
        }
        Action::PairDevice { device, key } => {
            if actor_uid != state.owner || state.by_device.contains_key(device) {
                return Err(Error::Unauthorized);
            }
            state.paired.insert(device.pin(), *key);
        }
        Action::AcceptMember {
            member,
            display_name,
            device_name,
            invite_id,
            approval: Approval::Direct,
        } => {
            if !state.can_accept_device(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            let uid = UserId(*member);
            if uid == state.owner {
                return Err(Error::Unauthorized);
            }
            // Reject if this device key is already actively linked to a different user.
            if let Some(existing_owner) = state.user_for_device(member)
                && existing_owner != uid
            {
                return Err(Error::DeviceInUse);
            }
            let display_name = sanitize_name(display_name)?;
            let device_name = sanitize_name(device_name)?;
            if let Some(inv) = state.invites.get_mut(invite_id) {
                inv.uses = inv.uses.saturating_add(1);
            }
            let (existing_perms, mut devices) = state
                .members
                .get(&uid)
                .map(|m| {
                    (
                        if m.active {
                            m.permissions
                        } else {
                            Permissions::default()
                        },
                        m.devices.clone(),
                    )
                })
                .unwrap_or_default();
            devices.insert(
                *member,
                DeviceInfo {
                    public_key: *member,
                    name: device_name,
                    linked_at: ev.timestamp,
                    linked_by: ev.actor,
                    active: true,
                },
            );
            state.members.insert(
                uid,
                MemberInfo {
                    user_id: uid,
                    display_name,
                    role: Role::Member,
                    permissions: existing_perms,
                    joined_at: ev.timestamp,
                    added_by: actor_uid,
                    active: true,
                    devices,
                },
            );
            index_device(state, uid, *member);
            state.admissions.insert(member.pin(), ev.hash);
        }
        Action::SetPermissions { user, permissions } => {
            if actor_uid != state.owner || *user == state.owner {
                return Err(Error::Unauthorized);
            }
            let entry = state
                .members
                .get_mut(user)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            entry.permissions = *permissions;
        }
        Action::RemoveMember { user } => {
            if actor_uid != state.owner || *user == state.owner {
                return Err(Error::Unauthorized);
            }
            let entry = state
                .members
                .get_mut(user)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            entry.active = false;
            entry.permissions = Permissions::default();
            for dev in entry.devices.values_mut() {
                state.routes.remove(&dev.public_key.pin());
                dev.active = false;
            }
        }
        Action::SetDisplayName { user, display_name } => {
            if actor_uid != *user && actor_uid != state.owner {
                return Err(Error::Unauthorized);
            }
            let display_name = sanitize_name(display_name)?;
            let entry = state
                .members
                .get_mut(user)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            entry.display_name = display_name;
        }
        Action::PublishInvite {
            invite_id,
            code_hash,
            expires_at,
            max_uses,
        } => {
            if !state.can_accept_device(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            state.invites.insert(
                *invite_id,
                InviteRecord {
                    invite_id: *invite_id,
                    code_hash: *code_hash,
                    created_by: actor_uid,
                    created_at: ev.timestamp,
                    expires_at: *expires_at,
                    max_uses: *max_uses,
                    uses: 0,
                    revoked: false,
                },
            );
        }
        Action::RevokeInvite { invite_id } => {
            if !state.can_accept_device(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            if let Some(inv) = state.invites.get_mut(invite_id) {
                inv.revoked = true;
            }
        }
        Action::LinkDevice {
            user,
            device,
            device_name,
        } => {
            // Only an active device belonging to `user` may link another device to `user`.
            if actor_uid != *user {
                return Err(Error::Unauthorized);
            }
            // Device key cannot be actively claimed by a different user.
            if let Some(existing) = state.user_for_device(device)
                && existing != *user
            {
                return Err(Error::DeviceInUse);
            }
            let device_name = sanitize_name(device_name)?;
            let entry = state
                .members
                .get_mut(user)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            entry.devices.insert(
                *device,
                DeviceInfo {
                    public_key: *device,
                    name: device_name,
                    linked_at: ev.timestamp,
                    linked_by: ev.actor,
                    active: true,
                },
            );
            index_device(state, *user, *device);
            state.admissions.insert(device.pin(), ev.hash);
        }
        Action::RevokeDevice { user, device } => {
            if actor_uid != *user && actor_uid != state.owner {
                return Err(Error::Unauthorized);
            }
            let entry = state
                .members
                .get_mut(user)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            let active_count = entry.devices.values().filter(|d| d.active).count();
            let dev = entry
                .devices
                .get_mut(device)
                .filter(|d| d.active)
                .ok_or(Error::UnknownDevice)?;
            if active_count <= 1 {
                return Err(Error::CannotRevokeLastDevice);
            }
            state.routes.remove(&device.pin());
            dev.active = false;
        }
    }
    if matches!(
        ev.action,
        Action::AcceptMember { .. }
            | Action::RemoveMember { .. }
            | Action::LinkDevice { .. }
            | Action::RevokeDevice { .. }
    ) {
        let mut h = blake3::Hasher::new_derive_key("duplex/membership/revision/v1");
        h.update(&state.membership_revision);
        h.update(&ev.hash);
        state.membership_revision = *h.finalize().as_bytes();
    }
    Ok(())
}

fn sanitize_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME_LEN {
        return Err(Error::InvalidName);
    }
    Ok(trimmed.to_owned())
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
