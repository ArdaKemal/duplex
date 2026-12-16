mod admission;
mod persistence;
mod replication;
pub(super) use admission::Admission;

use super::*;
use crate::relay_socket::RelayRouter;
use async_channel::Sender;
use duplex_chat::PendingJoinRequest;
use duplex_governance::{
    Action, Approval, Event, InviteCode, Ledger, LinkCode, Permissions, PublicKey, UserId,
    WorkspaceState, hash_link_token, unix_now,
};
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

#[derive(Serialize, Deserialize)]
struct JoinWireRequest {
    route_key: [u8; 32],
    workspace_id: Uuid,
    display_name: String,
    #[serde(default)]
    device_name: String,
}

#[derive(Serialize, Deserialize)]
struct LinkWireRequest {
    route_key: [u8; 32],
    workspace_id: Uuid,
    user_id: UserId,
    device_name: String,
}

#[derive(Serialize, Deserialize)]
enum JoinWireReply {
    Pending,
    Accepted,
    Declined,
    Rejected(String),
}

pub(super) struct GovernanceHub {
    pub(super) ledger: RwLock<Ledger>,
    pub(super) configured: HashSet<Pin>,
    pub(super) local: PublicKey,
    pub(super) route_key: crate::rendezvous::RouteKey,
    changed: event_listener::Event,
    pub(super) pending: RwLock<HashMap<PublicKey, PendingJoinRequest>>,
    waiters: Mutex<HashMap<PublicKey, Sender<JoinDecision>>>,
    /// Active ephemeral link tokens created by this device: token_hash -> expires_at.
    pub(super) link_tokens: Mutex<HashMap<[u8; 32], i64>>,
    pub(super) pending_links: RwLock<HashMap<PublicKey, PendingLinkRequest>>,
    link_waiters: Mutex<HashMap<PublicKey, Sender<JoinDecision>>>,
    pub(super) join_status: RwLock<JoinStatus>,
    join_generation: Mutex<u64>,
    rate_limit: Mutex<HashMap<Pin, (u32, Instant)>>,
    pub(super) active_dialers: Mutex<HashSet<Pin>>,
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
            active_dialers: Mutex::new(HashSet::new()),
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
        if let Some((count, since)) = map.get_mut(&pin) {
            if now.saturating_duration_since(*since) > RATE_LIMIT_WINDOW {
                *count = 0;
                *since = now;
                return true;
            }
            return *count < RATE_LIMIT_MAX_FAILS;
        }
        true
    }

    fn record_failed_join(&self, pin: Pin) {
        let mut map = self.rate_limit.lock().unwrap();
        let now = Instant::now();
        let entry = map.entry(pin).or_insert((0, now));
        if now.saturating_duration_since(entry.1) > RATE_LIMIT_WINDOW {
            *entry = (1, now);
        } else {
            entry.0 = entry.0.saturating_add(1);
        }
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

    fn node(&self) -> Option<Arc<Node>> {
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
        Chat::open(&self.path)?.set_relay_url(&trimmed)?;
        self.router.set_relay_url(trimmed);
        self.ensure_member_dialers();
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
                approval: Approval::Direct,
            },
            Action::BindRoute {
                device: pubkey,
                key,
            },
        ])?;
        self.disconnect_inactive();
        self.broadcast_governance();
        self.ensure_member_dialers();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn decline_join_request(self: &Arc<Self>, pubkey: PublicKey) -> Result<()> {
        Chat::open(&self.path)?.remove_pending_join_request(&pubkey)?;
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
        self.ensure_member_dialers();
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

    /// Initiates an automatic workspace join request using an `InviteCode`.
    pub fn request_join(self: &Arc<Self>, invite: InviteCode, display_name: String) -> Result<()> {
        let name = display_name.trim().to_owned();
        ensure!(!name.is_empty(), "Display name is required");
        ensure!(
            invite.owner_pin != self.identity.fingerprint(),
            "You already own this workspace"
        );
        self.set_relay_url(invite.relay.clone())?;
        let epoch = {
            let mut g = self.gov.join_generation.lock().unwrap();
            *g += 1;
            *g
        };
        *self.gov.join_status.write().unwrap() = JoinStatus::Requesting {
            relay: invite.relay.clone(),
            workspace_id: invite.workspace_id,
        };
        (self.received)(Update::Governance);

        let node = self.clone();
        self.runtime.spawn(Box::pin(async move {
            node.run_join_loop(epoch, invite, name).await;
        }));
        Ok(())
    }

    /// Initiates a device-linking request to an existing device of the same account.
    pub fn request_device_link(
        self: &Arc<Self>,
        link: LinkCode,
        device_name: String,
    ) -> Result<()> {
        let name = device_name.trim().to_owned();
        let name = if name.is_empty() {
            default_local_device_name()
        } else {
            name
        };
        ensure!(
            link.host_device_pin != self.identity.fingerprint(),
            "Cannot link a device to itself"
        );
        self.set_relay_url(link.relay.clone())?;
        let epoch = {
            let mut g = self.gov.join_generation.lock().unwrap();
            *g += 1;
            *g
        };
        *self.gov.join_status.write().unwrap() = JoinStatus::Requesting {
            relay: link.relay.clone(),
            workspace_id: link.workspace_id,
        };
        (self.received)(Update::Governance);

        let node = self.clone();
        self.runtime.spawn(Box::pin(async move {
            node.run_link_loop(epoch, link, name).await;
        }));
        Ok(())
    }

    pub fn cancel_join(&self) {
        let mut g = self.gov.join_generation.lock().unwrap();
        *g += 1;
        *self.gov.join_status.write().unwrap() = JoinStatus::Idle;
        (self.received)(Update::Governance);
    }

    fn is_join_current(&self, epoch: u64) -> bool {
        *self.gov.join_generation.lock().unwrap() == epoch
    }

    async fn run_join_loop(self: Arc<Self>, epoch: u64, invite: InviteCode, display_name: String) {
        while self.is_join_current(epoch) {
            if !self.router.wait_connected(Duration::from_secs(6)).await {
                if !self.is_join_current(epoch) {
                    return;
                }
                Timer::after(Duration::from_secs(2)).await;
                continue;
            }
            let mut targets: Vec<Pin> = vec![invite.inviter_pin];
            if !targets.contains(&invite.owner_pin) {
                targets.push(invite.owner_pin);
            }
            for &p in &invite.fallbacks {
                if p != self.identity.fingerprint() && !targets.contains(&p) {
                    targets.push(p);
                }
            }

            let mut reached_peer = false;
            for target_pin in targets {
                if !self.is_join_current(epoch) {
                    return;
                }
                match self
                    .try_join_peer(epoch, target_pin, &invite, &display_name)
                    .await
                {
                    Ok(true) => return,
                    Ok(false) => reached_peer = true,
                    Err(e) => {
                        eprintln!("Join attempt to {} failed: {e:#}", target_pin);
                    }
                }
            }
            if !reached_peer {
                self.fail_unreachable(epoch);
                return;
            }
            Timer::after(Duration::from_secs(3)).await;
        }
    }

    fn fail_unreachable(&self, epoch: u64) {
        let generation = self.gov.join_generation.lock().unwrap();
        if *generation != epoch {
            return;
        }
        *self.gov.join_status.write().unwrap() = JoinStatus::Failed(
            "No peer responded. Check the code and make sure an approver is online.".into(),
        );
        drop(generation);
        (self.received)(Update::Governance);
    }

    async fn run_link_loop(self: Arc<Self>, epoch: u64, link: LinkCode, device_name: String) {
        while self.is_join_current(epoch) {
            if !self.router.wait_connected(Duration::from_secs(6)).await {
                if !self.is_join_current(epoch) {
                    return;
                }
                Timer::after(Duration::from_secs(2)).await;
                continue;
            }
            match self.try_link_peer(epoch, &link, &device_name).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => {
                    eprintln!("Link attempt to {} failed: {e:#}", link.host_device_pin);
                    self.fail_unreachable(epoch);
                    return;
                }
            }
            if !self.is_join_current(epoch) {
                return;
            }
            Timer::after(Duration::from_secs(3)).await;
        }
    }

    async fn try_join_peer(
        self: &Arc<Self>,
        epoch: u64,
        target_pin: Pin,
        invite: &InviteCode,
        display_name: &str,
    ) -> Result<bool> {
        let route = self.router.bootstrap(invite.code_hash(), target_pin)?;
        let addr = route.addr;
        let connecting = self.endpoint.connect_with(
            self.identity.client_peer(target_pin)?,
            addr,
            "duplex.local",
        )?;
        let connection = future::race(
            async { Ok::<Connection, anyhow::Error>(connecting.await?) },
            async {
                Timer::after(Duration::from_secs(6)).await;
                anyhow::bail!("Approver unreachable")
            },
        )
        .await?;

        self.start_rendezvous(&connection, Admission::Invite(invite.token), async {
            let (mut send, recv) = connection.open_bi().await?;
            let req = JoinWireRequest {
                route_key: self.gov.route_key.public,
                workspace_id: invite.workspace_id,
                display_name: display_name.to_owned(),
                device_name: default_local_device_name(),
            };
            write_join_frame(&mut send, &req).await?;
            send.finish()?;

            self.await_join_decision(
                epoch,
                &connection,
                recv,
                invite.workspace_id,
                invite.owner_pin,
                &invite.relay,
                None,
            )
            .await
        })
        .await
    }

    async fn try_link_peer(
        self: &Arc<Self>,
        epoch: u64,
        link: &LinkCode,
        device_name: &str,
    ) -> Result<bool> {
        let route = self
            .router
            .bootstrap(link.token_hash(), link.host_device_pin)?;
        let addr = route.addr;
        let connecting = self.endpoint.connect_with(
            self.identity.client_peer(link.host_device_pin)?,
            addr,
            "duplex.local",
        )?;
        let connection = future::race(
            async { Ok::<Connection, anyhow::Error>(connecting.await?) },
            async {
                Timer::after(Duration::from_secs(6)).await;
                anyhow::bail!("Host device unreachable")
            },
        )
        .await?;

        self.start_rendezvous(&connection, Admission::Link(link.token), async {
            let (mut send, recv) = connection.open_bi().await?;
            let req = LinkWireRequest {
                route_key: self.gov.route_key.public,
                workspace_id: link.workspace_id,
                user_id: link.user_id,
                device_name: device_name.to_owned(),
            };
            write_join_frame(&mut send, &req).await?;
            send.finish()?;

            self.await_join_decision(
                epoch,
                &connection,
                recv,
                link.workspace_id,
                link.owner_pin,
                &link.relay,
                Some(link.user_id),
            )
            .await
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn await_join_decision(
        self: &Arc<Self>,
        epoch: u64,
        connection: &Connection,
        mut recv: RecvStream,
        workspace_id: Uuid,
        owner_pin: Pin,
        relay: &str,
        expected_user: Option<UserId>,
    ) -> Result<bool> {
        loop {
            if !self.is_join_current(epoch) {
                connection.close(0u8.into(), b"cancelled");
                return Ok(true);
            }
            let reply: JoinWireReply = future::race(read_join_frame(&mut recv), async {
                Timer::after(Duration::from_secs(300)).await;
                anyhow::bail!("Waiting for approval timed out")
            })
            .await?;

            match reply {
                JoinWireReply::Pending => {
                    *self.gov.join_status.write().unwrap() = JoinStatus::PendingApproval {
                        relay: relay.to_owned(),
                        workspace_id,
                    };
                    (self.received)(Update::Governance);
                }
                JoinWireReply::Accepted => {
                    let ledger =
                        future::race(replication::read_accepted(&mut recv, owner_pin), async {
                            Timer::after(Duration::from_secs(300)).await;
                            anyhow::bail!("Governance transfer timed out")
                        })
                        .await?;
                    if !self.is_join_current(epoch) {
                        return Ok(true);
                    }
                    ensure!(
                        ledger.state().route_key(&self.identity.fingerprint())
                            == Some(self.gov.route_key.public),
                        "Rendezvous key mismatch"
                    );
                    ensure!(
                        ledger.state().workspace_id == workspace_id,
                        "Workspace ID mismatch in accepted chain"
                    );
                    let my_pk = self.identity.public_key();
                    let linked_uid = ledger
                        .state()
                        .user_for_device(&my_pk)
                        .context("Local device not active in accepted chain")?;
                    if let Some(expected) = expected_user {
                        ensure!(linked_uid == expected, "Linked user ID mismatch");
                    }
                    let ws_name = ledger.state().workspace_name.clone();
                    {
                        let mut live = self.gov.ledger.write().unwrap();
                        Chat::open(&self.path)?.adopt_workspace(&ledger, relay)?;
                        *live = ledger;
                    }
                    self.disconnect_inactive();
                    self.gov.pending.write().unwrap().clear();
                    self.gov.pending_links.write().unwrap().clear();
                    *self.gov.join_status.write().unwrap() = JoinStatus::Accepted {
                        workspace_name: ws_name,
                    };
                    self.router.refresh_routes();
                    self.ensure_member_dialers();
                    (self.received)(Update::Governance);
                    (self.received)(Update::Chat);
                    connection.close(0u8.into(), b"accepted");
                    return Ok(true);
                }
                JoinWireReply::Declined => {
                    *self.gov.join_status.write().unwrap() = JoinStatus::Declined;
                    (self.received)(Update::Governance);
                    connection.close(0u8.into(), b"declined");
                    return Ok(true);
                }
                JoinWireReply::Rejected(reason) => {
                    *self.gov.join_status.write().unwrap() = JoinStatus::Failed(reason);
                    (self.received)(Update::Governance);
                    connection.close(0u8.into(), b"rejected");
                    return Ok(true);
                }
            }
        }
    }

    pub(super) async fn handle_join_connection(
        self: &Arc<Self>,
        connection: &Connection,
        pubkey: PublicKey,
        token: [u8; 16],
    ) -> Result<()> {
        let pin = pubkey.pin();
        let (mut send, mut recv) = future::race(
            async { Ok::<_, anyhow::Error>(connection.accept_bi().await?) },
            async {
                Timer::after(Duration::from_secs(8)).await;
                anyhow::bail!("Join stream timeout")
            },
        )
        .await?;
        let req: JoinWireRequest = read_join_frame(&mut recv).await?;

        enum Check {
            WrongWorkspace,
            NotApprover,
            AlreadyMember,
            ValidInvite([u8; 16]),
            InvalidInvite,
        }
        let check = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            if state.workspace_id != req.workspace_id {
                Check::WrongWorkspace
            } else if state.is_active_pin(&pin) {
                Check::AlreadyMember
            } else if !state.can_accept_device(&self.identity.public_key()) {
                Check::NotApprover
            } else if let Some(id) = state.validate_invite_token(&token, unix_now()) {
                Check::ValidInvite(id)
            } else {
                Check::InvalidInvite
            }
        };

        let invite_id = match check {
            Check::WrongWorkspace => {
                self.gov.record_failed_join(pin);
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Wrong workspace".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::NotApprover => {
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Peer cannot accept users".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::AlreadyMember => {
                self.send_accepted(&mut send).await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::InvalidInvite => {
                self.gov.record_failed_join(pin);
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Invalid or expired invite code".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::ValidInvite(id) => id,
        };

        let display_name = req.display_name.trim();
        let display_name = if display_name.is_empty() {
            format!("User {}", pubkey.short_id())
        } else {
            display_name.chars().take(64).collect()
        };

        self.gov.route_key.validate(req.route_key)?;
        let pending = PendingJoinRequest {
            route_key: req.route_key,
            pubkey,
            display_name,
            invite_id,
            requested_at: unix_now(),
        };
        Chat::open(&self.path)?.upsert_pending_join_request(&pending)?;
        let (tx, rx) = async_channel::bounded(1);
        self.gov.waiters.lock().unwrap().insert(pubkey, tx);
        self.gov.pending.write().unwrap().insert(pubkey, pending);
        (self.received)(Update::Governance);

        write_join_frame(&mut send, &JoinWireReply::Pending).await?;

        let decision = future::race(async { rx.recv().await.ok() }, async {
            connection.closed().await;
            None
        })
        .await;

        if let Some(decision) = decision {
            match decision {
                JoinDecision::Accepted => {
                    self.send_accepted(&mut send).await?;
                }
                JoinDecision::Declined => {
                    write_join_frame(&mut send, &JoinWireReply::Declined).await?;
                }
            }
            let _ = send.finish();
            Timer::after(Duration::from_millis(250)).await;
        }
        Ok(())
    }

    pub(super) async fn handle_link_connection(
        self: &Arc<Self>,
        connection: &Connection,
        device_pk: PublicKey,
        token: [u8; 16],
    ) -> Result<()> {
        let pin = device_pk.pin();
        let (mut send, mut recv) = future::race(
            async { Ok::<_, anyhow::Error>(connection.accept_bi().await?) },
            async {
                Timer::after(Duration::from_secs(8)).await;
                anyhow::bail!("Link stream timeout")
            },
        )
        .await?;
        let req: LinkWireRequest = read_join_frame(&mut recv).await?;

        enum Check {
            WrongWorkspace,
            WrongUser,
            AlreadyLinked,
            DeviceInUse,
            ValidToken,
            InvalidToken,
        }
        let check = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            let my_uid = state.user_for_device(&self.identity.public_key());
            if state.workspace_id != req.workspace_id {
                Check::WrongWorkspace
            } else if my_uid != Some(req.user_id) {
                Check::WrongUser
            } else if state.user_for_device(&device_pk) == Some(req.user_id) {
                Check::AlreadyLinked
            } else if state.user_for_device(&device_pk).is_some() {
                Check::DeviceInUse
            } else if self.gov.validate_link_token(&token, unix_now()) {
                Check::ValidToken
            } else {
                Check::InvalidToken
            }
        };

        match check {
            Check::WrongWorkspace => {
                self.gov.record_failed_join(pin);
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Wrong workspace".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::WrongUser => {
                self.gov.record_failed_join(pin);
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Link code belongs to another account".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::AlreadyLinked => {
                self.send_accepted(&mut send).await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::DeviceInUse => {
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Device already linked to another member".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::InvalidToken => {
                self.gov.record_failed_join(pin);
                write_join_frame(
                    &mut send,
                    &JoinWireReply::Rejected("Invalid or expired device link code".into()),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            Check::ValidToken => {}
        }

        let device_name = req.device_name.trim();
        let device_name = if device_name.is_empty() {
            format!("Device {}", device_pk.short_id())
        } else {
            device_name.chars().take(64).collect()
        };

        self.gov.route_key.validate(req.route_key)?;
        let pending = PendingLinkRequest {
            route_key: req.route_key,
            device: device_pk,
            device_name,
            requested_at: unix_now(),
        };
        self.gov
            .pending_links
            .write()
            .unwrap()
            .insert(device_pk, pending);
        let (tx, rx) = async_channel::bounded(1);
        self.gov.link_waiters.lock().unwrap().insert(device_pk, tx);
        (self.received)(Update::Governance);

        write_join_frame(&mut send, &JoinWireReply::Pending).await?;

        let decision = future::race(async { rx.recv().await.ok() }, async {
            connection.closed().await;
            None
        })
        .await;

        if let Some(decision) = decision {
            match decision {
                JoinDecision::Accepted => {
                    self.send_accepted(&mut send).await?;
                }
                JoinDecision::Declined => {
                    write_join_frame(&mut send, &JoinWireReply::Declined).await?;
                }
            }
            let _ = send.finish();
            Timer::after(Duration::from_millis(250)).await;
        }
        Ok(())
    }

    fn broadcast_governance(&self) {
        self.router.refresh_routes();
        self.gov.changed.notify(usize::MAX);
    }

    /// Spawns background relay dialer tasks for every active device across all members (including our other devices).
    pub fn ensure_member_dialers(self: &Arc<Self>) {
        if self.router.relay_url().is_empty() {
            return;
        }
        let me = self.identity.fingerprint();
        let pins: Vec<Pin> = self
            .gov
            .ledger
            .read()
            .unwrap()
            .state()
            .active_device_pins()
            .into_iter()
            .filter(|&p| p != me)
            .collect();
        let mut dialers = self.gov.active_dialers.lock().unwrap();
        for pin in pins {
            if !dialers.insert(pin) {
                continue;
            }
            let node = self.clone();
            self.runtime.spawn(Box::pin(async move {
                node.dial_member_loop(pin).await;
            }));
        }
    }

    async fn dial_member_loop(self: Arc<Self>, pin: Pin) {
        let peer = peer_id(&pin);
        let me = self.identity.fingerprint();
        let initial_delay = if me.as_bytes() < pin.as_bytes() {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(1500)
        };
        Timer::after(initial_delay).await;

        loop {
            if !self.gov.is_trusted(&pin) {
                self.gov.active_dialers.lock().unwrap().remove(&pin);
                return;
            }
            if self.router.relay_url().is_empty() {
                self.gov.active_dialers.lock().unwrap().remove(&pin);
                return;
            }
            if !self.router.is_connected() {
                self.router.wait_connected(Duration::from_secs(5)).await;
                continue;
            }
            if self.changes.online(peer) {
                Timer::after(Duration::from_secs(2)).await;
                continue;
            }
            let addr = self.router.virtual_addr(pin);
            if let Err(e) = self.connect(addr, pin).await {
                if !self.changes.online(peer) {
                    eprintln!("Relay dial {pin}: {e:#}");
                }
            }
            Timer::after(Duration::from_secs(3)).await;
        }
    }

    fn disconnect_peer(&self, peer: PeerId) {
        let conns: Vec<Connection> = self
            .changes
            .1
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

async fn write_join_frame<T: Serialize>(send: &mut SendStream, val: &T) -> Result<()> {
    let data = serde_json::to_vec(val)?;
    ensure!(data.len() <= MAX_JOIN_FRAME, "Join frame too large");
    send.write_all(&(data.len() as u32).to_be_bytes()).await?;
    send.write_all(&data).await?;
    Ok(())
}

async fn read_join_frame<T: for<'de> Deserialize<'de>>(recv: &mut RecvStream) -> Result<T> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let n = u32::from_be_bytes(len_buf) as usize;
    ensure!((1..=MAX_JOIN_FRAME).contains(&n), "Invalid join frame size");
    let mut buf = vec![0u8; n];
    recv.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

// Convenience methods on `Changes` so the UI never needs to pass `Arc<Node>` around separately.
impl Changes {
    /// The currently selected transport for the most recent session with a device.
    pub fn peer_route(&self, peer: PeerId) -> Option<PeerRoute> {
        let addr = self.1.read().unwrap().get(&peer)?.last()?.remote_address();
        let node = self.5.node()?;
        Some(match node.router.pin_for(addr) {
            Some(pin) if node.router.paths.direct(pin).is_none() => PeerRoute::Relay,
            _ => PeerRoute::Direct,
        })
    }

    pub fn local_public_key(&self) -> Option<PublicKey> {
        Some(self.5.node()?.local_public_key())
    }

    pub fn local_user_id(&self) -> Option<UserId> {
        self.5.node()?.local_user_id()
    }

    pub fn workspace_state(&self) -> Option<WorkspaceState> {
        Some(self.5.node()?.workspace_state())
    }

    pub fn pending_requests(&self) -> Vec<PendingJoinRequest> {
        self.5
            .node()
            .map(|n| n.pending_requests())
            .unwrap_or_default()
    }

    pub fn pending_link_requests(&self) -> Vec<PendingLinkRequest> {
        self.5
            .node()
            .map(|n| n.pending_link_requests())
            .unwrap_or_default()
    }

    pub fn join_status(&self) -> JoinStatus {
        self.5
            .node()
            .map(|n| n.join_status())
            .unwrap_or(JoinStatus::Idle)
    }

    pub fn relay_url(&self) -> String {
        self.5.node().map(|n| n.relay_url()).unwrap_or_default()
    }

    pub fn relay_connected(&self) -> bool {
        self.5.node().is_some_and(|n| n.relay_connected())
    }

    pub fn set_relay_url(&self, url: String) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .set_relay_url(url)
    }

    pub fn create_invite(
        &self,
        expires_in_secs: Option<i64>,
        max_uses: Option<u32>,
    ) -> Result<InviteCode> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .create_invite(expires_in_secs, max_uses)
    }

    pub fn revoke_invite(&self, invite_id: [u8; 16]) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .revoke_invite(invite_id)
    }

    pub fn accept_join_request(&self, pubkey: PublicKey) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .accept_join_request(pubkey)
    }

    pub fn decline_join_request(&self, pubkey: PublicKey) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .decline_join_request(pubkey)
    }

    pub fn create_device_link(&self) -> Result<LinkCode> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .create_device_link()
    }

    pub fn approve_device_link(&self, device: PublicKey) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .approve_device_link(device)
    }

    pub fn decline_device_link(&self, device: PublicKey) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .decline_device_link(device)
    }

    pub fn revoke_device(&self, user: UserId, device: PublicKey) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .revoke_device(user, device)
    }

    pub fn set_member_permissions(&self, user: UserId, permissions: Permissions) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .set_member_permissions(user, permissions)
    }

    pub fn remove_member(&self, user: UserId) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .remove_member(user)
    }

    pub fn set_display_name(&self, name: String) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .set_display_name(name)
    }

    pub fn request_join(&self, invite: InviteCode, display_name: String) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .request_join(invite, display_name)
    }

    pub fn request_device_link(&self, link: LinkCode, device_name: String) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .request_device_link(link, device_name)
    }

    pub fn cancel_join(&self) {
        if let Some(node) = self.5.node() {
            node.cancel_join();
        }
    }

    pub fn router(&self) -> Option<Arc<RelayRouter>> {
        Some(self.5.node()?.router.clone())
    }
}
