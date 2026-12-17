use super::*;
use async_channel::Receiver;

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
pub(super) enum JoinWireReply {
    Pending,
    Accepted,
    Declined,
    Rejected(String),
}

impl Node {
    /// Initiates an automatic workspace join request using an `InviteCode`.
    pub fn request_join(self: &Arc<Self>, invite: InviteCode, display_name: String) -> Result<()> {
        let name = display_name.trim().to_owned();
        ensure!(!name.is_empty(), "Display name is required");
        ensure!(
            invite.owner_pin != self.identity.fingerprint(),
            "You already own this workspace"
        );
        let epoch = self.begin_join_attempt(invite.relay.clone(), invite.workspace_id)?;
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
        let name = device_name.trim();
        let name = if name.is_empty() {
            default_local_device_name()
        } else {
            name.to_owned()
        };
        ensure!(
            link.host_device_pin != self.identity.fingerprint(),
            "Cannot link a device to itself"
        );
        let epoch = self.begin_join_attempt(link.relay.clone(), link.workspace_id)?;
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

    fn begin_join_attempt(self: &Arc<Self>, relay: String, workspace_id: Uuid) -> Result<u64> {
        self.set_relay_url(relay.clone())?;
        let epoch = {
            let mut g = self.gov.join_generation.lock().unwrap();
            *g += 1;
            *g
        };
        *self.gov.join_status.write().unwrap() = JoinStatus::Requesting {
            relay,
            workspace_id,
        };
        (self.received)(Update::Governance);
        Ok(epoch)
    }

    fn is_join_current(&self, epoch: u64) -> bool {
        *self.gov.join_generation.lock().unwrap() == epoch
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

    async fn wait_for_relay(&self, epoch: u64) -> bool {
        while self.is_join_current(epoch) {
            if self.router.wait_connected(Duration::from_secs(6)).await {
                return true;
            }
            if !self.is_join_current(epoch) {
                return false;
            }
            Timer::after(Duration::from_secs(2)).await;
        }
        false
    }

    async fn dial_bootstrap(
        &self,
        addr: SocketAddr,
        target_pin: Pin,
        timeout_msg: &'static str,
    ) -> Result<Connection> {
        let connecting = self.endpoint.connect_with(
            self.identity.client_peer(target_pin)?,
            addr,
            "duplex.local",
        )?;
        future::race(
            async { Ok::<Connection, anyhow::Error>(connecting.await?) },
            async {
                Timer::after(Duration::from_secs(6)).await;
                anyhow::bail!("{timeout_msg}")
            },
        )
        .await
    }

    async fn run_join_loop(self: Arc<Self>, epoch: u64, invite: InviteCode, display_name: String) {
        let mut consecutive_failures = 0u32;
        while self.wait_for_relay(epoch).await {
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
                        duplex_core::log_warn!(
                            "join",
                            "Join attempt to {target_pin} failed: {e:#}"
                        );
                    }
                }
            }
            if reached_peer {
                consecutive_failures = 0;
            } else {
                consecutive_failures += 1;
                let was_pending = matches!(
                    *self.gov.join_status.read().unwrap(),
                    JoinStatus::PendingApproval { .. }
                );
                let max_attempts = if was_pending { 5 } else { 1 };
                if consecutive_failures >= max_attempts {
                    self.fail_unreachable(epoch);
                    return;
                }
            }
            Timer::after(Duration::from_secs(2)).await;
        }
    }

    async fn run_link_loop(self: Arc<Self>, epoch: u64, link: LinkCode, device_name: String) {
        let mut consecutive_failures = 0u32;
        while self.wait_for_relay(epoch).await {
            match self.try_link_peer(epoch, &link, &device_name).await {
                Ok(true) => return,
                Ok(false) => consecutive_failures = 0,
                Err(e) => {
                    duplex_core::log_warn!(
                        "join",
                        "Link attempt to {} failed: {e:#}",
                        link.host_device_pin
                    );
                    consecutive_failures += 1;
                    let was_pending = matches!(
                        *self.gov.join_status.read().unwrap(),
                        JoinStatus::PendingApproval { .. }
                    );
                    let max_attempts = if was_pending { 5 } else { 1 };
                    if consecutive_failures >= max_attempts {
                        self.fail_unreachable(epoch);
                        return;
                    }
                }
            }
            if !self.is_join_current(epoch) {
                return;
            }
            Timer::after(Duration::from_secs(2)).await;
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
        let connection = self
            .dial_bootstrap(route.addr, target_pin, "Approver unreachable")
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
        let connection = self
            .dial_bootstrap(
                route.addr,
                link.host_device_pin,
                "Host device unreachable",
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
                    let linked_uid = ledger
                        .state()
                        .user_for_device(&self.identity.public_key())
                        .context("Local device not active in accepted chain")?;
                    if let Some(expected) = expected_user {
                        ensure!(linked_uid == expected, "Linked user ID mismatch");
                    }
                    let ws_name = ledger.state().workspace_name.clone();
                    {
                        let _commit = self.gov.commit_lock.lock().unwrap();
                        WorkspaceStore::open_existing(&self.path)?
                            .adopt_workspace(&ledger, relay)?;
                        *self.gov.ledger.write().unwrap() = ledger;
                    }
                    self.disconnect_inactive();
                    self.gov.pending.write().unwrap().clear();
                    self.gov.pending_links.write().unwrap().clear();
                    *self.gov.join_status.write().unwrap() = JoinStatus::Accepted {
                        workspace_name: ws_name,
                    };
                    self.router.refresh_routes();
                    self.schedule_peers();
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
        let (mut send, mut recv) = accept_join_stream(connection, "Join stream timeout").await?;
        let req: JoinWireRequest = read_join_frame(&mut recv).await?;

        enum Check {
            AlreadyMember,
            ValidInvite([u8; 16]),
            Reject(&'static str, bool),
        }
        let check = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            if state.workspace_id != req.workspace_id {
                Check::Reject("Wrong workspace", true)
            } else if state.is_active_pin(&pin) {
                Check::AlreadyMember
            } else if !state.can_accept_device(&self.identity.public_key()) {
                Check::Reject("Peer cannot accept users", false)
            } else if let Some(id) = state.validate_invite_token(&token, unix_now()) {
                Check::ValidInvite(id)
            } else {
                Check::Reject("Invalid or expired invite code", true)
            }
        };

        let invite_id = match check {
            Check::Reject(reason, penalize) => {
                if penalize {
                    self.gov.record_failed_join(pin);
                }
                return reject_join(&mut send, reason).await;
            }
            Check::AlreadyMember => {
                self.send_accepted(&mut send).await?;
                let _ = send.finish();
                wait_peer_close(connection).await;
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
        WorkspaceStore::open_existing(&self.path)?.upsert_pending_join_request(&pending)?;
        let (tx, rx) = async_channel::bounded(1);
        self.gov.waiters.lock().unwrap().insert(pubkey, tx);
        self.gov.pending.write().unwrap().insert(pubkey, pending);
        (self.received)(Update::Governance);

        self.deliver_decision(&mut send, connection, rx).await
    }

    pub(super) async fn handle_link_connection(
        self: &Arc<Self>,
        connection: &Connection,
        device_pk: PublicKey,
        token: [u8; 16],
    ) -> Result<()> {
        let pin = device_pk.pin();
        let (mut send, mut recv) = accept_join_stream(connection, "Link stream timeout").await?;
        let req: LinkWireRequest = read_join_frame(&mut recv).await?;

        enum Check {
            AlreadyLinked,
            ValidToken,
            Reject(&'static str, bool),
        }
        let check = {
            let ledger = self.gov.ledger.read().unwrap();
            let state = ledger.state();
            let my_uid = state.user_for_device(&self.identity.public_key());
            if state.workspace_id != req.workspace_id {
                Check::Reject("Wrong workspace", true)
            } else if my_uid != Some(req.user_id) {
                Check::Reject("Link code belongs to another account", true)
            } else if state.user_for_device(&device_pk) == Some(req.user_id) {
                Check::AlreadyLinked
            } else if state.user_for_device(&device_pk).is_some() {
                Check::Reject("Device already linked to another member", false)
            } else if self.gov.validate_link_token(&token, unix_now()) {
                Check::ValidToken
            } else {
                Check::Reject("Invalid or expired device link code", true)
            }
        };

        match check {
            Check::Reject(reason, penalize) => {
                if penalize {
                    self.gov.record_failed_join(pin);
                }
                return reject_join(&mut send, reason).await;
            }
            Check::AlreadyLinked => {
                self.send_accepted(&mut send).await?;
                let _ = send.finish();
                wait_peer_close(connection).await;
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

        self.deliver_decision(&mut send, connection, rx).await
    }

    async fn deliver_decision(
        self: &Arc<Self>,
        send: &mut SendStream,
        connection: &Connection,
        rx: Receiver<JoinDecision>,
    ) -> Result<()> {
        write_join_frame(send, &JoinWireReply::Pending).await?;
        let decision = future::race(async { rx.recv().await.ok() }, async {
            connection.closed().await;
            None
        })
        .await;
        if let Some(decision) = decision {
            match decision {
                JoinDecision::Accepted => self.send_accepted(send).await?,
                JoinDecision::Declined => write_join_frame(send, &JoinWireReply::Declined).await?,
            }
            let _ = send.finish();
            wait_peer_close(connection).await;
        }
        Ok(())
    }
}

async fn wait_peer_close(connection: &Connection) {
    future::race(
        async {
            let _ = connection.closed().await;
        },
        async {
            Timer::after(Duration::from_secs(5)).await;
        },
    )
    .await;
}

async fn accept_join_stream(
    connection: &Connection,
    timeout_msg: &'static str,
) -> Result<(SendStream, RecvStream)> {
    future::race(
        async { Ok::<_, anyhow::Error>(connection.accept_bi().await?) },
        async {
            Timer::after(Duration::from_secs(8)).await;
            anyhow::bail!("{timeout_msg}")
        },
    )
    .await
}

async fn reject_join(send: &mut SendStream, reason: &str) -> Result<()> {
    write_join_frame(send, &JoinWireReply::Rejected(reason.into())).await?;
    let _ = send.finish();
    Ok(())
}

pub(super) async fn write_join_frame<T: Serialize>(send: &mut SendStream, val: &T) -> Result<()> {
    let data = serde_json::to_vec(val)?;
    ensure!(data.len() <= MAX_JOIN_FRAME, "Join frame too large");
    send.write_all(&(data.len() as u32).to_be_bytes()).await?;
    send.write_all(&data).await?;
    Ok(())
}

pub(super) async fn read_join_frame<T: for<'de> Deserialize<'de>>(recv: &mut RecvStream) -> Result<T> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let n = u32::from_be_bytes(len_buf) as usize;
    ensure!((1..=MAX_JOIN_FRAME).contains(&n), "Invalid join frame size");
    let mut buf = vec![0u8; n];
    recv.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
