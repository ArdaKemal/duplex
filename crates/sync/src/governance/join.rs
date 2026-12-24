use super::*;
use async_channel::Receiver;

#[derive(Serialize, Deserialize)]
struct JoinWireRequest {
    route_key: [u8; 32],
    workspace_id: Uuid,
    display_name: String,
    #[serde(default)]
    device_name: String,
    #[serde(default)]
    replicant: bool,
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

/// An outbound request to join a workspace or link a device to an existing account.
/// Both flows differ only in credentials, targets and the wire request sent.
enum JoinAttempt {
    Join {
        invite: InviteCode,
        display_name: String,
        replicant: bool,
    },
    Link {
        link: LinkCode,
        device_name: String,
    },
}

impl JoinAttempt {
    fn workspace_id(&self) -> Uuid {
        match self {
            Self::Join { invite, .. } => invite.workspace_id,
            Self::Link { link, .. } => link.workspace_id,
        }
    }

    fn relay(&self) -> &str {
        match self {
            Self::Join { invite, .. } => &invite.relay,
            Self::Link { link, .. } => &link.relay,
        }
    }

    fn targets(&self, me: Pin) -> Vec<Pin> {
        match self {
            Self::Join { invite, .. } => {
                let mut targets = vec![invite.inviter_pin];
                if !targets.contains(&invite.owner_pin) {
                    targets.push(invite.owner_pin);
                }
                for &p in &invite.fallbacks {
                    if p != me && !targets.contains(&p) {
                        targets.push(p);
                    }
                }
                targets
            }
            Self::Link { link, .. } => vec![link.host_device_pin],
        }
    }
}

/// Outcome of validating an inbound join/link request against the ledger.
#[derive(Clone, Copy)]
enum PendingAdmission {
    Already,
    Reject(&'static str, bool),
    Join {
        invite_id: [u8; 16],
        replicant: bool,
    },
    Link,
}

impl Node {
    /// Initiates an automatic workspace join request using an `InviteCode`.
    pub(crate) fn request_join(
        self: &Arc<Self>,
        invite: InviteCode,
        display_name: String,
    ) -> Result<()> {
        self.request_join_with_role(invite, display_name, false)
    }

    /// Initiates a workspace join request as a headless sync replicant.
    pub(crate) fn request_join_replicant(
        self: &Arc<Self>,
        invite: InviteCode,
        display_name: String,
    ) -> Result<()> {
        self.request_join_with_role(invite, display_name, true)
    }

    fn request_join_with_role(
        self: &Arc<Self>,
        invite: InviteCode,
        display_name: String,
        replicant: bool,
    ) -> Result<()> {
        let name = display_name.trim().to_owned();
        ensure!(!name.is_empty(), "Display name is required");
        ensure!(
            invite.owner_pin != self.identity.fingerprint(),
            "You already own this workspace"
        );
        self.spawn_attempt(JoinAttempt::Join {
            invite,
            display_name: name,
            replicant,
        })
    }

    /// Initiates a device-linking request to an existing device of the same account.
    pub(crate) fn request_device_link(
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
        self.spawn_attempt(JoinAttempt::Link {
            link,
            device_name: name,
        })
    }

    fn spawn_attempt(self: &Arc<Self>, attempt: JoinAttempt) -> Result<()> {
        self.begin_join_attempt(attempt.relay().to_owned(), attempt.workspace_id())?;
        let node = self.clone();
        self.runtime.spawn(Box::pin(async move {
            node.run_join_loop(attempt).await;
        }));
        Ok(())
    }

    fn begin_join_attempt(self: &Arc<Self>, relay: String, workspace_id: Uuid) -> Result<()> {
        self.set_relay_url(relay.clone())?;
        *self
            .gov
            .join_status
            .write()
            .unwrap_or_else(|e| e.into_inner()) = JoinStatus::Requesting {
            relay,
            workspace_id,
        };
        (self.received)(Update::Governance);
        Ok(())
    }

    fn fail_unreachable(&self) {
        *self
            .gov
            .join_status
            .write()
            .unwrap_or_else(|e| e.into_inner()) = JoinStatus::Failed(
            "No peer responded. Check the code and make sure an approver is online.".into(),
        );
        (self.received)(Update::Governance);
    }

    async fn await_relay_connected(&self) {
        loop {
            if self.router.wait_connected(Duration::from_secs(6)).await {
                return;
            }
            Timer::after(Duration::from_secs(2)).await;
        }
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
        crate::wire::with_timeout(Duration::from_secs(6), timeout_msg, async {
            Ok::<Connection, anyhow::Error>(connecting.await?)
        })
        .await
    }

    async fn run_join_loop(self: Arc<Self>, attempt: JoinAttempt) {
        let mut consecutive_failures = 0u32;
        loop {
            self.await_relay_connected().await;
            let mut reached_peer = false;
            for target_pin in attempt.targets(self.identity.fingerprint()) {
                match self.try_peer(target_pin, &attempt).await {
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
                    *self
                        .gov
                        .join_status
                        .read()
                        .unwrap_or_else(|e| e.into_inner()),
                    JoinStatus::PendingApproval { .. }
                );
                let max_attempts = if was_pending { 5 } else { 1 };
                if consecutive_failures >= max_attempts {
                    self.fail_unreachable();
                    return;
                }
            }
            Timer::after(Duration::from_secs(2)).await;
        }
    }

    async fn try_peer(self: &Arc<Self>, target_pin: Pin, attempt: &JoinAttempt) -> Result<bool> {
        let (hash, admission, timeout_msg, workspace_id, owner_pin, relay, expected_user) =
            match attempt {
                JoinAttempt::Join { invite, .. } => (
                    invite.code_hash(),
                    Admission::Invite(invite.token),
                    "Approver unreachable",
                    invite.workspace_id,
                    invite.owner_pin,
                    invite.relay.as_str(),
                    None,
                ),
                JoinAttempt::Link { link, .. } => (
                    link.token_hash(),
                    Admission::Link(link.token),
                    "Host device unreachable",
                    link.workspace_id,
                    link.owner_pin,
                    link.relay.as_str(),
                    Some(link.user_id),
                ),
            };
        let route = self.router.bootstrap(hash, target_pin)?;
        let connection = self
            .dial_bootstrap(route.addr, target_pin, timeout_msg)
            .await?;
        self.start_rendezvous(&connection, admission, async {
            let (mut send, recv) = connection.open_bi().await?;
            match attempt {
                JoinAttempt::Join {
                    invite,
                    display_name,
                    replicant,
                } => {
                    let req = JoinWireRequest {
                        route_key: self.gov.route_key.public,
                        workspace_id: invite.workspace_id,
                        display_name: display_name.clone(),
                        device_name: if *replicant {
                            "Replicant".to_owned()
                        } else {
                            default_local_device_name()
                        },
                        replicant: *replicant,
                    };
                    crate::wire::write_json_frame(&mut send, &req, MAX_JOIN_FRAME).await?;
                }
                JoinAttempt::Link { link, device_name } => {
                    let req = LinkWireRequest {
                        route_key: self.gov.route_key.public,
                        workspace_id: link.workspace_id,
                        user_id: link.user_id,
                        device_name: device_name.clone(),
                    };
                    crate::wire::write_json_frame(&mut send, &req, MAX_JOIN_FRAME).await?;
                }
            }
            send.finish()?;
            self.await_join_decision(
                &connection,
                recv,
                workspace_id,
                owner_pin,
                relay,
                expected_user,
            )
            .await
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn await_join_decision(
        self: &Arc<Self>,
        connection: &Connection,
        mut recv: RecvStream,
        workspace_id: Uuid,
        owner_pin: Pin,
        relay: &str,
        expected_user: Option<UserId>,
    ) -> Result<bool> {
        loop {
            let reply: JoinWireReply = crate::wire::with_timeout(
                Duration::from_secs(300),
                "Waiting for approval timed out",
                crate::wire::read_json_frame(&mut recv, MAX_JOIN_FRAME),
            )
            .await?;

            match reply {
                JoinWireReply::Pending => {
                    *self
                        .gov
                        .join_status
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = JoinStatus::PendingApproval {
                        relay: relay.to_owned(),
                        workspace_id,
                    };
                    (self.received)(Update::Governance);
                }
                JoinWireReply::Accepted => {
                    let ledger = crate::wire::with_timeout(
                        Duration::from_secs(300),
                        "Governance transfer timed out",
                        replication::read_accepted(&mut recv, owner_pin),
                    )
                    .await?;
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
                        let _commit = self
                            .gov
                            .commit_lock
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        WorkspaceStore::open_existing(&self.path)?
                            .adopt_workspace(&ledger, relay)?;
                        *self.gov.ledger.write().unwrap_or_else(|e| e.into_inner()) = ledger;
                    }
                    self.disconnect_inactive();
                    self.gov
                        .pending
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear();
                    self.gov
                        .pending_links
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear();
                    *self
                        .gov
                        .join_status
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = JoinStatus::Accepted {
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
                    *self
                        .gov
                        .join_status
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = JoinStatus::Declined;
                    (self.received)(Update::Governance);
                    connection.close(0u8.into(), b"declined");
                    return Ok(true);
                }
                JoinWireReply::Rejected(reason) => {
                    *self
                        .gov
                        .join_status
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = JoinStatus::Failed(reason);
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
        let req: JoinWireRequest = crate::wire::read_json_frame(&mut recv, MAX_JOIN_FRAME).await?;

        let check = {
            let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
            let state = ledger.state();
            if state.workspace_id != req.workspace_id {
                PendingAdmission::Reject("Wrong workspace", true)
            } else if state.is_active_pin(&pin) {
                PendingAdmission::Already
            } else if !state.can_accept_device(&self.identity.public_key()) {
                PendingAdmission::Reject("Peer cannot accept users", false)
            } else if let Some(invite_id) = state.validate_invite_token(&token, unix_now()) {
                PendingAdmission::Join {
                    invite_id,
                    replicant: req.replicant,
                }
            } else {
                PendingAdmission::Reject("Invalid or expired invite code", true)
            }
        };

        self.resolve_pending_admission(
            &mut send,
            connection,
            pubkey,
            &req.display_name,
            "User",
            req.route_key,
            check,
        )
        .await
    }

    pub(super) async fn handle_link_connection(
        self: &Arc<Self>,
        connection: &Connection,
        device_pk: PublicKey,
        token: [u8; 16],
    ) -> Result<()> {
        let (mut send, mut recv) = accept_join_stream(connection, "Link stream timeout").await?;
        let req: LinkWireRequest = crate::wire::read_json_frame(&mut recv, MAX_JOIN_FRAME).await?;

        let check = {
            let ledger = self.gov.ledger.read().unwrap_or_else(|e| e.into_inner());
            let state = ledger.state();
            let my_uid = state.user_for_device(&self.identity.public_key());
            if state.workspace_id != req.workspace_id {
                PendingAdmission::Reject("Wrong workspace", true)
            } else if my_uid != Some(req.user_id) {
                PendingAdmission::Reject("Link code belongs to another account", true)
            } else if state.user_for_device(&device_pk) == Some(req.user_id) {
                PendingAdmission::Already
            } else if state.user_for_device(&device_pk).is_some() {
                PendingAdmission::Reject("Device already linked to another member", false)
            } else if self.gov.validate_link_token(&token, unix_now()) {
                PendingAdmission::Link
            } else {
                PendingAdmission::Reject("Invalid or expired device link code", true)
            }
        };

        self.resolve_pending_admission(
            &mut send,
            connection,
            device_pk,
            &req.device_name,
            "Device",
            req.route_key,
            check,
        )
        .await
    }

    /// Shared tail of join/link admission: reject or resend acceptance for
    /// non-pending outcomes, otherwise register the pending request (persisted
    /// for joins, in-memory for links) and wait for the approver's decision.
    #[allow(clippy::too_many_arguments)]
    async fn resolve_pending_admission(
        self: &Arc<Self>,
        send: &mut SendStream,
        connection: &Connection,
        pubkey: PublicKey,
        raw_name: &str,
        name_kind: &str,
        route_key: [u8; 32],
        admission: PendingAdmission,
    ) -> Result<()> {
        match admission {
            PendingAdmission::Reject(reason, penalize) => {
                if penalize {
                    self.gov.record_failed_join(pubkey.pin());
                }
                return reject_join(send, reason).await;
            }
            PendingAdmission::Already => {
                self.send_accepted(send).await?;
                let _ = send.finish();
                wait_peer_close(connection).await;
                return Ok(());
            }
            PendingAdmission::Join { .. } | PendingAdmission::Link => {}
        }

        let trimmed = raw_name.trim();
        let name = if trimmed.is_empty() {
            format!("{name_kind} {}", pubkey.short_id())
        } else {
            trimmed.chars().take(64).collect()
        };
        self.gov.route_key.validate(route_key)?;
        let (tx, rx) = async_channel::bounded(1);
        match admission {
            PendingAdmission::Join {
                invite_id,
                replicant,
            } => {
                let pending = PendingJoinRequest {
                    route_key,
                    pubkey,
                    display_name: name,
                    invite_id,
                    requested_at: unix_now(),
                    replicant,
                };
                WorkspaceStore::open_existing(&self.path)?.upsert_pending_join_request(&pending)?;
                self.gov
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pubkey, tx);
                self.gov
                    .pending
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pubkey, pending);
            }
            PendingAdmission::Link => {
                let pending = PendingLinkRequest {
                    route_key,
                    device: pubkey,
                    device_name: name,
                    requested_at: unix_now(),
                };
                self.gov
                    .pending_links
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pubkey, pending);
                self.gov
                    .link_waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pubkey, tx);
            }
            PendingAdmission::Already | PendingAdmission::Reject(..) => {
                anyhow::bail!("Invalid pending admission state")
            }
        }
        (self.received)(Update::Governance);

        self.deliver_decision(send, connection, rx).await
    }

    async fn deliver_decision(
        self: &Arc<Self>,
        send: &mut SendStream,
        connection: &Connection,
        rx: Receiver<JoinDecision>,
    ) -> Result<()> {
        crate::wire::write_json_frame(send, &JoinWireReply::Pending, MAX_JOIN_FRAME).await?;
        let decision = future::race(async { rx.recv().await.ok() }, async {
            connection.closed().await;
            None
        })
        .await;
        if let Some(decision) = decision {
            match decision {
                JoinDecision::Accepted => self.send_accepted(send).await?,
                JoinDecision::Declined => {
                    crate::wire::write_json_frame(send, &JoinWireReply::Declined, MAX_JOIN_FRAME)
                        .await?
                }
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
    crate::wire::with_timeout(Duration::from_secs(8), timeout_msg, async {
        Ok::<_, anyhow::Error>(connection.accept_bi().await?)
    })
    .await
}

async fn reject_join(send: &mut SendStream, reason: &str) -> Result<()> {
    crate::wire::write_json_frame(
        send,
        &JoinWireReply::Rejected(reason.into()),
        MAX_JOIN_FRAME,
    )
    .await?;
    let _ = send.finish();
    Ok(())
}
