use crate::{Error, PublicKey, Result, Signer};
use duplex_core::Uuid;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

const GOV_DOMAIN: &[u8] = b"duplex-gov-v1";
const MAX_NAME_LEN: usize = 64;

/// Role of a member in the workspace.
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
    /// Block 0: establishes workspace id, name, and immutable Owner.
    Genesis {
        workspace_id: Uuid,
        workspace_name: String,
        owner_name: String,
    },
    /// Adds a user to the workspace (authorized by Owner or `permissions.accept_users`).
    AcceptMember {
        member: PublicKey,
        display_name: String,
        invite_id: [u8; 16],
        approval: Approval,
    },
    /// Owner updates a member's permissions.
    SetPermissions {
        member: PublicKey,
        permissions: Permissions,
    },
    /// Owner removes a member (cannot remove Owner).
    RemoveMember { member: PublicKey },
    /// Updates a member's display name (signed by self or Owner).
    SetDisplayName {
        member: PublicKey,
        display_name: String,
    },
    /// Registers an invite code hash so any authorized peer can validate join requests.
    PublishInvite {
        invite_id: [u8; 16],
        code_hash: [u8; 32],
        expires_at: Option<i64>,
        max_uses: Option<u32>,
    },
    /// Revokes an existing invite so no further requests using it are accepted.
    RevokeInvite { invite_id: [u8; 16] },
}

/// One signed, hash-chained governance event (node in the workspace Merkle DAG).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub hash: [u8; 32],
    pub parents: Vec<[u8; 32]>,
    pub height: u64,
    pub timestamp: i64,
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
        let mut h = blake3::Hasher::new();
        h.update(GOV_DOMAIN);
        h.update(&(parents.len() as u32).to_be_bytes());
        for p in parents {
            h.update(p);
        }
        h.update(&height.to_be_bytes());
        h.update(&timestamp.to_be_bytes());
        h.update(&actor.0);
        hash_action(&mut h, action);
        *h.finalize().as_bytes()
    }

    pub fn verify_crypto(&self) -> Result<()> {
        let expected = Self::compute_hash(
            &self.parents,
            self.height,
            self.timestamp,
            &self.actor,
            &self.action,
        );
        if self.hash != expected {
            return Err(Error::InvalidHash);
        }
        let mut msg = Vec::with_capacity(GOV_DOMAIN.len() + 32);
        msg.extend_from_slice(GOV_DOMAIN);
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
        let mut msg = Vec::with_capacity(GOV_DOMAIN.len() + 32);
        msg.extend_from_slice(GOV_DOMAIN);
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

fn hash_action(h: &mut blake3::Hasher, action: &Action) {
    match action {
        Action::Genesis {
            workspace_id,
            workspace_name,
            owner_name,
        } => {
            h.update(&[0]);
            h.update(workspace_id.as_bytes());
            hash_str(h, workspace_name);
            hash_str(h, owner_name);
        }
        Action::AcceptMember {
            member,
            display_name,
            invite_id,
            approval,
        } => {
            h.update(&[1]);
            h.update(&member.0);
            hash_str(h, display_name);
            h.update(invite_id);
            match approval {
                Approval::Direct => {
                    h.update(&[0]);
                }
            }
        }
        Action::SetPermissions {
            member,
            permissions,
        } => {
            h.update(&[2]);
            h.update(&member.0);
            h.update(&[u8::from(permissions.accept_users)]);
        }
        Action::RemoveMember { member } => {
            h.update(&[3]);
            h.update(&member.0);
        }
        Action::SetDisplayName {
            member,
            display_name,
        } => {
            h.update(&[4]);
            h.update(&member.0);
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
    }
}

/// Materialized view of a member derived from replaying the governance chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberInfo {
    pub public_key: PublicKey,
    pub display_name: String,
    pub role: Role,
    pub permissions: Permissions,
    pub joined_at: i64,
    pub added_by: PublicKey,
    pub active: bool,
}

impl MemberInfo {
    pub fn can_accept_users(&self) -> bool {
        self.active && (self.role == Role::Owner || self.permissions.accept_users)
    }
}

/// Materialized invite state derived from replaying the governance chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteRecord {
    pub invite_id: [u8; 16],
    pub code_hash: [u8; 32],
    pub created_by: PublicKey,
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

/// Deterministic workspace membership and permission state computed from the chain.
#[derive(Clone, Debug)]
pub struct WorkspaceState {
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub owner: PublicKey,
    pub members: BTreeMap<PublicKey, MemberInfo>,
    pub invites: BTreeMap<[u8; 16], InviteRecord>,
    by_pin: HashMap<blake3::Hash, PublicKey>,
    by_peer: HashMap<duplex_core::PeerId, PublicKey>,
}

impl WorkspaceState {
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
                .then_with(|| a.public_key.cmp(&b.public_key))
        });
        list
    }

    pub fn member(&self, key: &PublicKey) -> Option<&MemberInfo> {
        self.members.get(key).filter(|m| m.active)
    }

    pub fn member_by_pin(&self, pin: &blake3::Hash) -> Option<&MemberInfo> {
        let key = self.by_pin.get(pin)?;
        self.member(key)
    }

    pub fn member_by_peer(&self, peer: duplex_core::PeerId) -> Option<&MemberInfo> {
        let key = self.by_peer.get(&peer)?;
        self.member(key)
    }

    pub fn is_active_pin(&self, pin: &blake3::Hash) -> bool {
        self.member_by_pin(pin).is_some()
    }

    pub fn can_accept(&self, key: &PublicKey) -> bool {
        self.member(key).is_some_and(MemberInfo::can_accept_users)
    }

    pub fn is_owner(&self, key: &PublicKey) -> bool {
        self.owner == *key
    }

    pub fn active_pins(&self) -> Vec<blake3::Hash> {
        self.members
            .values()
            .filter(|m| m.active)
            .map(|m| m.public_key.pin())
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
    by_hash: HashMap<[u8; 32], usize>,
    tips: BTreeSet<[u8; 32]>,
    state: WorkspaceState,
}

impl Ledger {
    pub fn create_genesis(
        signer: &Signer,
        workspace_id: Uuid,
        workspace_name: impl Into<String>,
        owner_name: impl Into<String>,
    ) -> Result<Self> {
        let workspace_name = sanitize_name(&workspace_name.into())?;
        let owner_name = sanitize_name(&owner_name.into())?;
        let genesis = Event::sign(
            signer,
            Vec::new(),
            0,
            unix_now(),
            Action::Genesis {
                workspace_id,
                workspace_name,
                owner_name,
            },
        );
        Self::from_events(vec![genesis])
    }

    /// Verifies and replays a set of governance events starting from Genesis.
    pub fn from_events(events: Vec<Event>) -> Result<Self> {
        let (ordered, tips, state) = verify_and_replay(events)?;
        let by_hash = ordered
            .iter()
            .enumerate()
            .map(|(i, e)| (e.hash, i))
            .collect();
        Ok(Self {
            events: ordered,
            by_hash,
            tips,
            state,
        })
    }

    /// Verifies a chain and asserts it is anchored to the expected Owner's pin.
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

    /// Creates, signs, validates, and appends a new governance event on top of current DAG tips.
    pub fn append(&mut self, signer: &Signer, action: Action) -> Result<Event> {
        let parents: Vec<[u8; 32]> = self.tips.iter().copied().collect();
        let max_parent_height = parents
            .iter()
            .filter_map(|p| self.by_hash.get(p).map(|&i| self.events[i].height))
            .max()
            .unwrap_or(0);
        let height = max_parent_height + 1;
        let event = Event::sign(signer, parents, height, unix_now(), action);
        self.merge(vec![event.clone()])?;
        Ok(event)
    }

    /// Merges remote governance events into the ledger, verifying every hash, signature,
    /// parent link, and permission rule. Returns the newly added events.
    pub fn merge(&mut self, incoming: Vec<Event>) -> Result<Vec<Event>> {
        let mut added = Vec::new();
        let mut combined = self.events.clone();
        let mut seen: HashSet<[u8; 32]> = self.by_hash.keys().copied().collect();
        for ev in incoming {
            if seen.insert(ev.hash) {
                added.push(ev.clone());
                combined.push(ev);
            }
        }
        if added.is_empty() {
            return Ok(Vec::new());
        }
        let (ordered, tips, state) = verify_and_replay(combined)?;
        if state.owner != self.state.owner || state.workspace_id != self.state.workspace_id {
            return Err(Error::OwnerMismatch);
        }
        self.by_hash = ordered
            .iter()
            .enumerate()
            .map(|(i, e)| (e.hash, i))
            .collect();
        self.events = ordered;
        self.tips = tips;
        self.state = state;
        Ok(added)
    }
}

fn verify_and_replay(events: Vec<Event>) -> Result<(Vec<Event>, BTreeSet<[u8; 32]>, WorkspaceState)> {
    if events.is_empty() {
        return Err(Error::MissingGenesis);
    }

    // 1. Deduplicate and verify cryptographic integrity (hash + Ed25519 signature) of every event.
    let mut map: HashMap<[u8; 32], Event> = HashMap::with_capacity(events.len());
    for ev in events {
        ev.verify_crypto()?;
        map.insert(ev.hash, ev);
    }

    // 2. Locate the unique Genesis block and check parent links + heights.
    let mut genesis_hash = None;
    let mut referenced_parents: HashSet<[u8; 32]> = HashSet::new();
    for ev in map.values() {
        match &ev.action {
            Action::Genesis { .. } => {
                if ev.height != 0 || !ev.parents.is_empty() {
                    return Err(Error::InvalidGenesis);
                }
                if genesis_hash.replace(ev.hash).is_some() {
                    return Err(Error::MultipleGenesis);
                }
            }
            _ => {
                if ev.parents.is_empty() || ev.height == 0 {
                    return Err(Error::MissingParent);
                }
                let mut max_h = 0u64;
                for p in &ev.parents {
                    let parent = map.get(p).ok_or(Error::MissingParent)?;
                    max_h = max_h.max(parent.height);
                    referenced_parents.insert(*p);
                }
                if ev.height != max_h + 1 {
                    return Err(Error::InvalidHeight);
                }
            }
        }
    }
    let _genesis_hash = genesis_hash.ok_or(Error::MissingGenesis)?;

    // 3. Deterministic topological ordering by (height, hash).
    // Since every child has height == max(parent.height) + 1 > parent.height,
    // sorting by (height, hash) is guaranteed to be a valid topological order and cycle-free.
    let mut ordered: Vec<Event> = map.into_values().collect();
    ordered.sort_by(|a, b| a.height.cmp(&b.height).then_with(|| a.hash.cmp(&b.hash)));

    // 4. Compute DAG tips (events not referenced as any other event's parent).
    let tips: BTreeSet<[u8; 32]> = ordered
        .iter()
        .map(|e| e.hash)
        .filter(|h| !referenced_parents.contains(h))
        .collect();

    // 5. Replay actions strictly enforcing authorization rules.
    let first = &ordered[0];
    let Action::Genesis {
        workspace_id,
        workspace_name,
        owner_name,
    } = &first.action
    else {
        return Err(Error::MissingGenesis);
    };
    let workspace_name = sanitize_name(workspace_name)?;
    let owner_name = sanitize_name(owner_name)?;

    let mut state = WorkspaceState {
        workspace_id: *workspace_id,
        workspace_name,
        owner: first.actor,
        members: BTreeMap::new(),
        invites: BTreeMap::new(),
        by_pin: HashMap::new(),
        by_peer: HashMap::new(),
    };
    insert_member(
        &mut state,
        MemberInfo {
            public_key: first.actor,
            display_name: owner_name,
            role: Role::Owner,
            permissions: Permissions::OWNER,
            joined_at: first.timestamp,
            added_by: first.actor,
            active: true,
        },
    );

    for ev in &ordered[1..] {
        apply_action(&mut state, ev)?;
    }

    Ok((ordered, tips, state))
}

fn insert_member(state: &mut WorkspaceState, info: MemberInfo) {
    let key = info.public_key;
    state.by_pin.insert(key.pin(), key);
    state.by_peer.insert(key.peer_id(), key);
    state.members.insert(key, info);
}

fn apply_action(state: &mut WorkspaceState, ev: &Event) -> Result<()> {
    match &ev.action {
        Action::Genesis { .. } => return Err(Error::MultipleGenesis),
        Action::AcceptMember {
            member,
            display_name,
            invite_id,
            approval: Approval::Direct,
        } => {
            if !state.can_accept(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            if *member == state.owner {
                return Err(Error::Unauthorized);
            }
            let display_name = sanitize_name(display_name)?;
            if let Some(inv) = state.invites.get_mut(invite_id) {
                inv.uses = inv.uses.saturating_add(1);
            }
            let existing_perms = state
                .members
                .get(member)
                .filter(|m| m.active)
                .map(|m| m.permissions)
                .unwrap_or_default();
            insert_member(
                state,
                MemberInfo {
                    public_key: *member,
                    display_name,
                    role: Role::Member,
                    permissions: existing_perms,
                    joined_at: ev.timestamp,
                    added_by: ev.actor,
                    active: true,
                },
            );
        }
        Action::SetPermissions {
            member,
            permissions,
        } => {
            if !state.is_owner(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            if *member == state.owner {
                return Err(Error::Unauthorized);
            }
            let entry = state
                .members
                .get_mut(member)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            entry.permissions = *permissions;
        }
        Action::RemoveMember { member } => {
            if !state.is_owner(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            if *member == state.owner {
                return Err(Error::Unauthorized);
            }
            let entry = state
                .members
                .get_mut(member)
                .filter(|m| m.active)
                .ok_or(Error::UnknownMember)?;
            entry.active = false;
            entry.permissions = Permissions::default();
        }
        Action::SetDisplayName {
            member,
            display_name,
        } => {
            if ev.actor != *member && !state.is_owner(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            let display_name = sanitize_name(display_name)?;
            let entry = state
                .members
                .get_mut(member)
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
            if !state.can_accept(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            state.invites.insert(
                *invite_id,
                InviteRecord {
                    invite_id: *invite_id,
                    code_hash: *code_hash,
                    created_by: ev.actor,
                    created_at: ev.timestamp,
                    expires_at: *expires_at,
                    max_uses: *max_uses,
                    uses: 0,
                    revoked: false,
                },
            );
        }
        Action::RevokeInvite { invite_id } => {
            if !state.can_accept(&ev.actor) {
                return Err(Error::Unauthorized);
            }
            if let Some(inv) = state.invites.get_mut(invite_id) {
                inv.revoked = true;
            }
        }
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
