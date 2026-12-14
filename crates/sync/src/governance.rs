use super::*;
use crate::relay_socket::RelayRouter;
use async_channel::Sender;
use duplex_chat::PendingJoinRequest;
use duplex_governance::{
    Action, Approval, Event, InviteCode, Ledger, Permissions, PublicKey, WorkspaceState, unix_now,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, RwLock, Weak},
    time::Instant,
};

pub(super) const TAG_GOVERNANCE: u8 = 4;
const MAX_JOIN_FRAME: usize = 2 * 1024 * 1024;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_FAILS: u32 = 8;

/// Live status of an outbound workspace join request (for User B's UI).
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
    Accepted(Vec<Event>),
    Declined,
}

#[derive(Serialize, Deserialize)]
struct JoinWireRequest {
    workspace_id: Uuid,
    token: [u8; 16],
    display_name: String,
}

#[derive(Serialize, Deserialize)]
enum JoinWireReply {
    Pending,
    Accepted { events: Vec<Event> },
    Declined,
    Rejected(String),
}

#[derive(Serialize, Deserialize)]
struct GovWireEvents {
    events: Vec<Event>,
}

pub(super) struct GovernanceHub {
    pub(super) ledger: RwLock<Ledger>,
    pub(super) legacy_trusted: RwLock<HashSet<Pin>>,
    pub(super) pending: RwLock<HashMap<PublicKey, PendingJoinRequest>>,
    waiters: Mutex<HashMap<PublicKey, Sender<JoinDecision>>>,
    pub(super) join_status: RwLock<JoinStatus>,
    join_generation: Mutex<u64>,
    rate_limit: Mutex<HashMap<Pin, (u32, Instant)>>,
    pub(super) active_dialers: Mutex<HashSet<Pin>>,
}

impl GovernanceHub {
    pub(super) fn new(
        ledger: Ledger,
        legacy_trusted: Vec<Pin>,
        pending_list: Vec<PendingJoinRequest>,
    ) -> Arc<Self> {
        let pending = pending_list
            .into_iter()
            .map(|r| (r.pubkey, r))
            .collect();
        Arc::new(Self {
            ledger: RwLock::new(ledger),
            legacy_trusted: RwLock::new(legacy_trusted.into_iter().collect()),
            pending: RwLock::new(pending),
            waiters: Mutex::new(HashMap::new()),
            join_status: RwLock::new(JoinStatus::Idle),
            join_generation: Mutex::new(0),
            rate_limit: Mutex::new(HashMap::new()),
            active_dialers: Mutex::new(HashSet::new()),
        })
    }

    pub(super) fn is_trusted(&self, pin: &Pin) -> bool {
        if self.legacy_trusted.read().unwrap().contains(pin) {
            return true;
        }
        self.ledger.read().unwrap().state().is_active_pin(pin)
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

    pub fn workspace_state(&self) -> WorkspaceState {
        self.gov.ledger.read().unwrap().state().clone()
    }

    pub fn pending_requests(&self) -> Vec<PendingJoinRequest> {
        let mut list: Vec<_> = self.gov.pending.read().unwrap().values().cloned().collect();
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
        let (ws_id, owner_pin) = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            ensure!(
                state.can_accept(&self.identity.public_key()),
                "You do not have permission to invite users"
            );
            (state.workspace_id, state.owner_pin())
        };
        let invite = InviteCode::generate(ws_id, owner_pin, self.identity.fingerprint(), relay)?;
        let expires_at = expires_in_secs.map(|s| unix_now().saturating_add(s));
        let event = {
            let mut ledger = self.gov.ledger.write().unwrap();
            ledger.append(
                self.identity.signer(),
                Action::PublishInvite {
                    invite_id: invite.invite_id(),
                    code_hash: invite.code_hash(),
                    expires_at,
                    max_uses,
                },
            )?
        };
        Chat::open(&self.path)?.save_governance_events(&[event])?;
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(invite)
    }

    pub fn revoke_invite(self: &Arc<Self>, invite_id: [u8; 16]) -> Result<()> {
        let event = {
            let mut ledger = self.gov.ledger.write().unwrap();
            ledger.append(self.identity.signer(), Action::RevokeInvite { invite_id })?
        };
        Chat::open(&self.path)?.save_governance_events(&[event])?;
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
        let (event, all_events) = {
            let mut ledger = self.gov.ledger.write().unwrap();
            let ev = ledger.append(
                self.identity.signer(),
                Action::AcceptMember {
                    member: req.pubkey,
                    display_name: req.display_name.clone(),
                    invite_id: req.invite_id,
                    approval: Approval::Direct,
                },
            )?;
            (ev, ledger.events().to_vec())
        };
        let mut db = Chat::open(&self.path)?;
        db.save_governance_events(&[event])?;
        db.remove_pending_join_request(&pubkey)?;
        self.gov.pending.write().unwrap().remove(&pubkey);

        if let Some(waiter) = self.gov.waiters.lock().unwrap().remove(&pubkey) {
            let _ = waiter.try_send(JoinDecision::Accepted(all_events));
        }
        self.broadcast_governance();
        self.ensure_member_dialers();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn decline_join_request(self: &Arc<Self>, pubkey: PublicKey) -> Result<()> {
        self.gov.pending.write().unwrap().remove(&pubkey);
        Chat::open(&self.path)?.remove_pending_join_request(&pubkey)?;
        if let Some(waiter) = self.gov.waiters.lock().unwrap().remove(&pubkey) {
            let _ = waiter.try_send(JoinDecision::Declined);
        }
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn set_member_permissions(
        self: &Arc<Self>,
        member: PublicKey,
        permissions: Permissions,
    ) -> Result<()> {
        let event = {
            let mut ledger = self.gov.ledger.write().unwrap();
            ledger.append(
                self.identity.signer(),
                Action::SetPermissions {
                    member,
                    permissions,
                },
            )?
        };
        Chat::open(&self.path)?.save_governance_events(&[event])?;
        self.sync_relay_workspace();
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn remove_member(self: &Arc<Self>, member: PublicKey) -> Result<()> {
        let event = {
            let mut ledger = self.gov.ledger.write().unwrap();
            ledger.append(self.identity.signer(), Action::RemoveMember { member })?
        };
        Chat::open(&self.path)?.save_governance_events(&[event])?;
        self.disconnect_peer(member.peer_id());
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    pub fn set_display_name(self: &Arc<Self>, name: String) -> Result<()> {
        let me = self.identity.public_key();
        let event = {
            let mut ledger = self.gov.ledger.write().unwrap();
            ledger.append(
                self.identity.signer(),
                Action::SetDisplayName {
                    member: me,
                    display_name: name,
                },
            )?
        };
        Chat::open(&self.path)?.save_governance_events(&[event])?;
        self.broadcast_governance();
        (self.received)(Update::Governance);
        Ok(())
    }

    /// Initiates an automatic join request to the workspace specified by `invite`.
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

    pub fn cancel_join(&self) {
        let mut g = self.gov.join_generation.lock().unwrap();
        *g += 1;
        *self.gov.join_status.write().unwrap() = JoinStatus::Idle;
        (self.received)(Update::Governance);
    }

    fn is_join_current(&self, epoch: u64) -> bool {
        *self.gov.join_generation.lock().unwrap() == epoch
    }

    async fn run_join_loop(
        self: Arc<Self>,
        epoch: u64,
        invite: InviteCode,
        display_name: String,
    ) {
        while self.is_join_current(epoch) {
            if !self.router.wait_connected(Duration::from_secs(6)).await {
                if !self.is_join_current(epoch) {
                    return;
                }
                Timer::after(Duration::from_secs(2)).await;
                continue;
            }
            // Build candidate approver list: inviter first, then owner, then any online relay approver.
            let mut targets: Vec<Pin> = vec![invite.inviter_pin];
            if !targets.contains(&invite.owner_pin) {
                targets.push(invite.owner_pin);
            }
            let online_approvers = self
                .router
                .query_approvers(invite.workspace_id, Duration::from_secs(2))
                .await;
            for p in online_approvers {
                if p != self.identity.fingerprint() && !targets.contains(&p) {
                    targets.push(p);
                }
            }

            let mut terminal = false;
            for target_pin in targets {
                if !self.is_join_current(epoch) {
                    return;
                }
                match self
                    .try_join_peer(epoch, target_pin, &invite, &display_name)
                    .await
                {
                    Ok(true) => {
                        terminal = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        eprintln!("Join attempt to {} failed: {e:#}", target_pin);
                    }
                }
            }
            if terminal || !self.is_join_current(epoch) {
                return;
            }
            Timer::after(Duration::from_secs(3)).await;
        }
    }

    /// Returns `Ok(true)` if a terminal decision (Accepted/Declined/Rejected) was reached.
    async fn try_join_peer(
        self: &Arc<Self>,
        epoch: u64,
        target_pin: Pin,
        invite: &InviteCode,
        display_name: &str,
    ) -> Result<bool> {
        let addr = self.router.virtual_addr(target_pin);
        let connecting =
            self.endpoint
                .connect_with(self.identity.client_join(target_pin)?, addr, "duplex.local")?;
        let connection = future::race(
            async { Ok::<Connection, anyhow::Error>(connecting.await?) },
            async {
                Timer::after(Duration::from_secs(6)).await;
                anyhow::bail!("Approver unreachable")
            },
        )
        .await?;

        let (mut send, mut recv) = connection.open_bi().await?;
        let req = JoinWireRequest {
            workspace_id: invite.workspace_id,
            token: invite.token,
            display_name: display_name.to_owned(),
        };
        write_join_frame(&mut send, &req).await?;
        send.finish()?;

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
                        relay: invite.relay.clone(),
                        workspace_id: invite.workspace_id,
                    };
                    (self.received)(Update::Governance);
                }
                JoinWireReply::Accepted { events } => {
                    let ledger = Ledger::from_events_anchored(events, invite.owner_pin)?;
                    ensure!(
                        ledger.state().workspace_id == invite.workspace_id,
                        "Workspace ID mismatch in accepted chain"
                    );
                    ensure!(
                        ledger.state().is_active_pin(&self.identity.fingerprint()),
                        "Local key not active in accepted chain"
                    );
                    let ws_name = ledger.state().workspace_name.clone();
                    Chat::open(&self.path)?.adopt_workspace(&ledger, &invite.relay)?;
                    *self.gov.ledger.write().unwrap() = ledger;
                    self.gov.pending.write().unwrap().clear();
                    *self.gov.join_status.write().unwrap() = JoinStatus::Accepted {
                        workspace_name: ws_name,
                    };
                    self.sync_relay_workspace();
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
        connection: Connection,
        pubkey: PublicKey,
    ) -> Result<()> {
        let pin = pubkey.pin();
        if !self.gov.check_rate_limit(pin) {
            connection.close(429u32.into(), b"rate limited");
            return Ok(());
        }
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
            AlreadyMember(Vec<Event>),
            ValidInvite([u8; 16]),
            InvalidInvite,
        }
        let check = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            if state.workspace_id != req.workspace_id {
                Check::WrongWorkspace
            } else if state.is_active_pin(&pin) {
                Check::AlreadyMember(ledger.events().to_vec())
            } else if !state.can_accept(&self.identity.public_key()) {
                Check::NotApprover
            } else if let Some(id) = state.validate_invite_token(&req.token, unix_now()) {
                Check::ValidInvite(id)
            } else {
                Check::InvalidInvite
            }
        };

        let invite_id = match check {
            Check::WrongWorkspace => {
                self.gov.record_failed_join(pin);
                write_join_frame(&mut send, &JoinWireReply::Rejected("Wrong workspace".into()))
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
            Check::AlreadyMember(events) => {
                write_join_frame(&mut send, &JoinWireReply::Accepted { events }).await?;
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

        let pending = PendingJoinRequest {
            pubkey,
            display_name,
            invite_id,
            requested_at: unix_now(),
        };
        Chat::open(&self.path)?.upsert_pending_join_request(&pending)?;
        self.gov.pending.write().unwrap().insert(pubkey, pending);
        let (tx, rx) = async_channel::bounded(1);
        self.gov.waiters.lock().unwrap().insert(pubkey, tx);
        (self.received)(Update::Governance);

        write_join_frame(&mut send, &JoinWireReply::Pending).await?;

        // Wait until approver clicks Accept/Decline, or peer disconnects.
        let decision = future::race(
            async { rx.recv().await.ok() },
            async {
                connection.closed().await;
                None
            },
        )
        .await;

        if let Some(decision) = decision {
            match decision {
                JoinDecision::Accepted(events) => {
                    write_join_frame(&mut send, &JoinWireReply::Accepted { events }).await?;
                }
                JoinDecision::Declined => {
                    write_join_frame(&mut send, &JoinWireReply::Declined).await?;
                }
            }
            let _ = send.finish();
            // Give QUIC a moment to flush the final frame before closing.
            Timer::after(Duration::from_millis(250)).await;
        }
        Ok(())
    }

    pub(super) async fn send_governance_snapshot(&self, connection: &Connection) {
        let events = self.gov.ledger.read().unwrap().events().to_vec();
        let _ = send_gov_events(connection, &events).await;
    }

    pub(super) fn broadcast_governance(self: &Arc<Self>) {
        let events = self.gov.ledger.read().unwrap().events().to_vec();
        let conns: Vec<Connection> = self
            .changes
            .1
            .read()
            .unwrap()
            .values()
            .filter_map(|list| list.last().cloned())
            .collect();
        for conn in conns {
            let events = events.clone();
            self.runtime.spawn(Box::pin(async move {
                let _ = send_gov_events(&conn, &events).await;
            }));
        }
    }

    pub(super) async fn handle_governance_stream(self: &Arc<Self>, recv: &mut RecvStream) {
        let mut len_buf = [0u8; 4];
        if recv.read_exact(&mut len_buf).await.is_err() {
            return;
        }
        let n = u32::from_be_bytes(len_buf) as usize;
        if n == 0 || n > MAX_JOIN_FRAME {
            return;
        }
        let mut buf = vec![0u8; n];
        if recv.read_exact(&mut buf).await.is_err() {
            return;
        }
        let Ok(msg) = serde_json::from_slice::<GovWireEvents>(&buf) else {
            return;
        };
        let added = {
            let mut ledger = self.gov.ledger.write().unwrap();
            match ledger.merge(msg.events) {
                Ok(added) => added,
                Err(e) => {
                    eprintln!("Rejected invalid governance events: {e}");
                    return;
                }
            }
        };
        if added.is_empty() {
            return;
        }
        if let Ok(mut db) = Chat::open(&self.path) {
            let _ = db.save_governance_events(&added);
            // Clear any pending request for a member who was just accepted by another approver.
            let state = self.gov.ledger.read().unwrap().state().clone();
            let mut pending = self.gov.pending.write().unwrap();
            let accepted_keys: Vec<PublicKey> = pending
                .keys()
                .copied()
                .filter(|k| state.member(k).is_some())
                .collect();
            for k in accepted_keys {
                pending.remove(&k);
                let _ = db.remove_pending_join_request(&k);
                if let Some(waiter) = self.gov.waiters.lock().unwrap().remove(&k) {
                    let all = self.gov.ledger.read().unwrap().events().to_vec();
                    let _ = waiter.try_send(JoinDecision::Accepted(all));
                }
            }
        }
        // Disconnect any peers who were removed in the updated chain.
        let online_peers = self.changes.online_peers();
        for peer in online_peers {
            let still_active = {
                let ledger = self.gov.ledger.read().unwrap();
                ledger.state().member_by_peer(peer).is_some()
                    || self
                        .gov
                        .legacy_trusted
                        .read()
                        .unwrap()
                        .iter()
                        .any(|p| peer_id(p) == peer)
            };
            if !still_active {
                self.disconnect_peer(peer);
            }
        }
        self.sync_relay_workspace();
        self.ensure_member_dialers();
        // Gossip newly accepted events onward to other connected peers.
        self.broadcast_governance();
        (self.received)(Update::Governance);
    }

    pub(super) fn sync_relay_workspace(&self) {
        let ledger = self.gov.ledger.read().unwrap();
        let state = ledger.state();
        let can_accept = state.can_accept(&self.identity.public_key());
        self.router
            .update_workspace(Some(state.workspace_id), can_accept);
    }

    /// Spawns background relay dialer tasks for every active workspace member (excluding self).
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
            .active_pins()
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
        // Tie-breaker: both sides dial when needed, with a slight stagger for the larger pin
        // so one side cleanly initiates without colliding.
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
                // Only log if not already connected inbound.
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

async fn send_gov_events(conn: &Connection, events: &[Event]) -> Result<()> {
    let body = serde_json::to_vec(&GovWireEvents {
        events: events.to_vec(),
    })?;
    ensure!(body.len() <= MAX_JOIN_FRAME, "Governance frame too large");
    let mut send = conn.open_uni().await?;
    send.write_all(&[TAG_GOVERNANCE]).await?;
    send.write_all(&(body.len() as u32).to_be_bytes()).await?;
    send.write_all(&body).await?;
    send.finish()?;
    Ok(())
}

// Convenience methods on `Changes` so the UI never needs to pass `Arc<Node>` around separately.
impl Changes {
    pub fn local_public_key(&self) -> Option<PublicKey> {
        Some(self.5.node()?.local_public_key())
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
        self.5
            .node()
            .is_some_and(|n| n.relay_connected())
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

    pub fn set_member_permissions(
        &self,
        member: PublicKey,
        permissions: Permissions,
    ) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .set_member_permissions(member, permissions)
    }

    pub fn remove_member(&self, member: PublicKey) -> Result<()> {
        self.5
            .node()
            .context("Sync node unavailable")?
            .remove_member(member)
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

    pub fn cancel_join(&self) {
        if let Some(node) = self.5.node() {
            node.cancel_join();
        }
    }

    pub fn router(&self) -> Option<Arc<RelayRouter>> {
        Some(self.5.node()?.router.clone())
    }
}
