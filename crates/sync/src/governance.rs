mod admission;
mod handle;
mod join;
mod persistence;
mod replication;
pub(super) use admission::Admission;
use join::{JoinWireReply, read_join_frame, write_join_frame};

use super::*;
use crate::relay_socket::RelayRouter;
use async_channel::Sender;
use duplex_governance::{
    Action, Event, InviteCode, Ledger, LinkCode, Permissions, PublicKey, UserId, WorkspaceState,
    hash_link_token, unix_now,
};
use duplex_storage::PendingJoinRequest;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, RwLock, Weak},
    time::Instant,
};

const MAX_JOIN_FRAME: usize = 2 * 1024 * 1024;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_FAILS: u32 = 8;
const LINK_TOKEN_TTL_SECS: i64 = 600;

/// Pending request from a second device asking to link to our account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLinkRequest {
    pub device: PublicKey,
    pub route_key: [u8; 32],
    pub device_name: String,
    pub requested_at: i64,
}

/// Live status of an outbound workspace join or device link request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum JoinStatus {
    #[default]
    Idle,
    Requesting {
        relay: String,
        workspace_id: Uuid,
    },
    PendingApproval {
        relay: String,
        workspace_id: Uuid,
    },
    Accepted {
        workspace_name: String,
    },
    Declined,
    Failed(String),
}

#[derive(Clone, Debug)]
enum JoinDecision {
    Accepted,
    Declined,
}

pub(super) struct GovernanceHub {
    pub(super) ledger: RwLock<Ledger>,
    /// Serializes governance commits so SQLite disk I/O never blocks `ledger` readers.
    pub(super) commit_lock: Mutex<()>,
    pub(super) configured: HashSet<Pin>,
    pub(super) local: PublicKey,
    pub(super) route_key: crate::rendezvous::RouteKey,
    pub(super) changed: event_listener::Event,
    pub(super) pending: RwLock<HashMap<PublicKey, PendingJoinRequest>>,
    waiters: Mutex<HashMap<PublicKey, Sender<JoinDecision>>>,
    /// Active ephemeral link tokens created by this device: token_hash -> expires_at.
    pub(super) link_tokens: Mutex<HashMap<[u8; 32], i64>>,
    pub(super) pending_links: RwLock<HashMap<PublicKey, PendingLinkRequest>>,
    link_waiters: Mutex<HashMap<PublicKey, Sender<JoinDecision>>>,
    pub(super) join_status: RwLock<JoinStatus>,
    join_generation: Mutex<u64>,
    rate_limit: Mutex<HashMap<Pin, (u32, Instant)>>,
}

impl GovernanceHub {
    pub(super) fn new(
        ledger: Ledger,
        configured: Vec<Pin>,
        local: PublicKey,
        route_key: crate::rendezvous::RouteKey,
        pending_list: Vec<PendingJoinRequest>,
    ) -> Arc<Self> {
        let pending = pending_list.into_iter().map(|r| (r.pubkey, r)).collect();
        Arc::new(Self {
            ledger: RwLock::new(ledger),
            commit_lock: Mutex::new(()),
            configured: configured.into_iter().collect(),
            local,
            route_key,
            changed: event_listener::Event::new(),
            pending: RwLock::new(pending),
            waiters: Mutex::new(HashMap::new()),
            link_tokens: Mutex::new(HashMap::new()),
            pending_links: RwLock::new(HashMap::new()),
            link_waiters: Mutex::new(HashMap::new()),
            join_status: RwLock::new(JoinStatus::Idle),
            join_generation: Mutex::new(0),
            rate_limit: Mutex::new(HashMap::new()),
        })
    }

    pub(super) fn is_trusted(&self, pin: &Pin) -> bool {
        let ledger = self.ledger.read().unwrap();
        self.authorized(ledger.state(), pin)
    }

    fn authorized(&self, state: &WorkspaceState, pin: &Pin) -> bool {
        state.is_active_pin(&self.local.pin())
            && (state.is_active_pin(pin)
                || (self.configured.contains(pin) && state.paired_key(self.local, pin).is_some()))
    }

    pub(super) fn can_bootstrap(&self, pin: &Pin) -> bool {
        self.configured.contains(pin)
            && self
                .ledger
                .read()
                .unwrap()
                .state()
                .can_pair(self.local, pin)
    }

    fn check_rate_limit(&self, pin: Pin) -> bool {
        let mut map = self.rate_limit.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, (_, since)| now.saturating_duration_since(*since) <= RATE_LIMIT_WINDOW);
        map.get(&pin)
            .is_none_or(|(count, _)| *count < RATE_LIMIT_MAX_FAILS)
    }

    fn record_failed_join(&self, pin: Pin) {
        let mut map = self.rate_limit.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, (_, since)| now.saturating_duration_since(*since) <= RATE_LIMIT_WINDOW);
        let entry = map.entry(pin).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
    }

    fn validate_link_token(&self, token: &[u8; 16], now: i64) -> bool {
        let hash = hash_link_token(token);
        let mut tokens = self.link_tokens.lock().unwrap();
        tokens.retain(|_, exp| *exp >= now);
        tokens.contains_key(&hash)
    }
}

/// Handle stored inside `Changes` so UI code can read governance state and invoke actions.
#[derive(Clone, Default)]
pub(super) struct GovHandle(Arc<RwLock<Option<Weak<Node>>>>);

impl GovHandle {
    pub(super) fn attach(&self, node: &Arc<Node>) {
        *self.0.write().unwrap() = Some(Arc::downgrade(node));
    }

    pub(super) fn node(&self) -> Option<Arc<Node>> {
        self.0.read().unwrap().as_ref()?.upgrade()
    }
}

impl Node {
    pub fn local_public_key(&self) -> PublicKey {
        self.identity.public_key()
    }

    pub fn local_user_id(&self) -> Option<UserId> {
        self.gov
            .ledger
            .read()
            .unwrap()
            .state()
            .user_for_device(&self.identity.public_key())
    }

    pub fn workspace_state(&self) -> WorkspaceState {
        self.gov.ledger.read().unwrap().state().clone()
    }

    pub fn pending_requests(&self) -> Vec<PendingJoinRequest> {
        let mut list: Vec<_> = self.gov.pending.read().unwrap().values().cloned().collect();
        list.sort_by_key(|r| r.requested_at);
        list
    }

    pub fn pending_link_requests(&self) -> Vec<PendingLinkRequest> {
        let mut list: Vec<_> = self
            .gov
            .pending_links
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect();
        list.sort_by_key(|r| r.requested_at);
        list
    }

    pub fn join_status(&self) -> JoinStatus {
        self.gov.join_status.read().unwrap().clone()
    }

    pub fn relay_url(&self) -> String {
        self.router.relay_url()
    }

    pub fn relay_connected(&self) -> bool {
        self.router.is_connected()
    }

    pub fn set_relay_url(self: &Arc<Self>, url: String) -> Result<()> {
        let trimmed = url.trim().to_owned();
        WorkspaceStore::open_existing(&self.path)?.set_relay_url(&trimmed)?;
        self.router.set_relay_url(trimmed);
        self.schedule_peers();
        (self.received)(Update::Relay);
        Ok(())
    }

    pub fn create_invite(
        self: &Arc<Self>,
        expires_in_secs: Option<i64>,
        max_uses: Option<u32>,
    ) -> Result<InviteCode> {
        let relay = self.router.relay_url();
        ensure!(!relay.is_empty(), "Configure a relay server address first");
        let (ws_id, owner_pin, fallbacks) = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            ensure!(
                state.can_accept_device(&self.identity.public_key()),
                "You do not have permission to invite users"
            );
            let owner = state.owner_pin();
            let me = self.identity.fingerprint();
            let fallbacks = state
                .active_device_pins()
                .into_iter()
                .filter(|p| {
                    *p != owner
                        && *p != me
                        && state.member_by_pin(p).is_some_and(|m| m.can_accept_users())
                })
                .take(duplex_governance::MAX_FALLBACKS)
                .collect();
            (state.workspace_id, owner, fallbacks)
        };
        let mut invite =
            InviteCode::generate(ws_id, owner_pin, self.identity.fingerprint(), relay)?;
        invite.fallbacks = fallbacks;
        let expires_at = expires_in_secs.map(|s| unix_now().saturating_add(s));
        self.commit_actions([Action::PublishInvite {
            invite_id: invite.invite_id(),
            code_hash: invite.code_hash(),
            expires_at,
            max_uses,
        }])?;
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(invite)
    }

    pub fn revoke_invite(self: &Arc<Self>, invite_id: [u8; 16]) -> Result<()> {
        self.commit_actions([Action::RevokeInvite { invite_id }])?;
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn accept_join_request(self: &Arc<Self>, pubkey: PublicKey) -> Result<()> {
        let req = self
            .gov
            .pending
            .read()
            .unwrap()
            .get(&pubkey)
            .cloned()
            .context("Join request no longer pending")?;
        let key = req.route_key;
        self.gov.route_key.validate(key)?;
        self.commit_actions([
            Action::AcceptMember {
                member: req.pubkey,
                display_name: req.display_name,
                device_name: "Primary device".into(),
                invite_id: req.invite_id,
            },
            Action::BindRoute {
                device: pubkey,
                key,
            },
        ])?;
        self.disconnect_inactive();
        self.broadcast_governance();
        self.schedule_peers();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn decline_join_request(self: &Arc<Self>, pubkey: PublicKey) -> Result<()> {
        WorkspaceStore::open_existing(&self.path)?.remove_pending_join_request(&pubkey)?;
        self.gov.pending.write().unwrap().remove(&pubkey);
        if let Some(waiter) = self.gov.waiters.lock().unwrap().remove(&pubkey) {
            let _ = waiter.try_send(JoinDecision::Declined);
        }
        (self.received)(Update::Governance);
        Ok(())
    }

    /// Generates a short-lived code/QR to link another device to our own account.
    pub fn create_device_link(self: &Arc<Self>) -> Result<LinkCode> {
        let relay = self.router.relay_url();
        ensure!(!relay.is_empty(), "Configure a relay server address first");
        let (ws_id, owner_pin, user_id) = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            let uid = state
                .user_for_device(&self.identity.public_key())
                .context("Local device is not active in this workspace")?;
            (state.workspace_id, state.owner_pin(), uid)
        };
        let link = LinkCode::generate(
            ws_id,
            owner_pin,
            self.identity.fingerprint(),
            user_id,
            relay,
        )?;
        let now = unix_now();
        let mut tokens = self.gov.link_tokens.lock().unwrap();
        tokens.retain(|_, exp| *exp >= now);
        tokens.insert(link.token_hash(), now + LINK_TOKEN_TTL_SECS);
        drop(tokens);
        self.router.refresh_routes();
        Ok(link)
    }

    /// Approves a pending device link request for our account and appends `Action::LinkDevice`.
    pub fn approve_device_link(self: &Arc<Self>, device: PublicKey) -> Result<()> {
        let req = self
            .gov
            .pending_links
            .read()
            .unwrap()
            .get(&device)
            .cloned()
            .context("Device link request no longer pending")?;
        let user = self
            .local_user_id()
            .context("Local device is not active in this workspace")?;
        self.gov.route_key.validate(req.route_key)?;
        self.commit_actions([
            Action::LinkDevice {
                user,
                device: req.device,
                device_name: req.device_name,
            },
            Action::BindRoute {
                device,
                key: req.route_key,
            },
        ])?;
        self.gov.pending_links.write().unwrap().remove(&device);

        if let Some(waiter) = self.gov.link_waiters.lock().unwrap().remove(&device) {
            let _ = waiter.try_send(JoinDecision::Accepted);
        }
        self.disconnect_inactive();
        self.broadcast_governance();
        self.schedule_peers();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn decline_device_link(self: &Arc<Self>, device: PublicKey) -> Result<()> {
        self.gov.pending_links.write().unwrap().remove(&device);
        if let Some(waiter) = self.gov.link_waiters.lock().unwrap().remove(&device) {
            let _ = waiter.try_send(JoinDecision::Declined);
        }
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn revoke_device(self: &Arc<Self>, user: UserId, device: PublicKey) -> Result<()> {
        self.commit_actions([Action::RevokeDevice { user, device }])?;
        self.disconnect_inactive();
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn set_member_permissions(
        self: &Arc<Self>,
        user: UserId,
        permissions: Permissions,
    ) -> Result<()> {
        self.commit_actions([Action::SetPermissions { user, permissions }])?;
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn remove_member(self: &Arc<Self>, user: UserId) -> Result<()> {
        self.commit_actions([Action::RemoveMember { user }])?;
        self.disconnect_inactive();
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn set_display_name(self: &Arc<Self>, name: String) -> Result<()> {
        let user = self
            .local_user_id()
            .context("Local device is not active in this workspace")?;
        self.commit_actions([Action::SetDisplayName {
            user,
            display_name: name,
        }])?;
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    fn broadcast_governance(&self) {
        self.router.refresh_routes();
        self.gov.changed.notify(usize::MAX);
    }

    pub(super) fn disconnect_peer(&self, peer: PeerId) {
        let conns: Vec<Connection> = self
            .changes
            .peers
            .connections
            .read()
            .unwrap()
            .get(&peer)
            .cloned()
            .unwrap_or_default();
        for c in conns {
            c.close(403u32.into(), b"removed");
        }
    }
}

pub(crate) fn default_local_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "Primary device".to_owned())
}
