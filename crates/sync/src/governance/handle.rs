//! Convenience forwarding on `Changes` so the UI does not pass `Arc<Node>` around separately.
use super::*;

impl Changes {
    fn gov_node(&self) -> Result<Arc<Node>> {
        self.governance.node().context("Sync node unavailable")
    }

    /// The currently selected transport for the most recent session with a device.
    pub fn peer_route(&self, peer: PeerId) -> Option<PeerRoute> {
        let addr = self
            .peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&peer)?
            .last()?
            .remote_address();
        let node = self.governance.node()?;
        Some(match node.router.pin_for(addr) {
            Some(pin) if node.router.paths.direct(pin).is_none() => PeerRoute::Relay,
            _ => PeerRoute::Direct,
        })
    }

    pub fn local_public_key(&self) -> Option<PublicKey> {
        Some(self.governance.node()?.local_public_key())
    }

    pub fn local_user_id(&self) -> Option<UserId> {
        self.governance.node()?.local_user_id()
    }

    pub fn workspace_state(&self) -> Option<WorkspaceState> {
        Some(self.governance.node()?.workspace_state())
    }

    /// `(user, display name)` for a device peer, without cloning the state.
    pub fn member_summary(&self, peer: PeerId) -> Option<(UserId, String)> {
        self.governance.node()?.member_summary(peer)
    }

    pub fn local_member(&self) -> Option<(UserId, String)> {
        self.governance.node()?.local_member()
    }

    pub fn local_member_info(&self) -> Option<MemberInfo> {
        self.governance.node()?.local_member_info()
    }

    pub fn active_member_user_ids(&self) -> Vec<UserId> {
        self.governance
            .node()
            .map(|n| n.active_member_user_ids())
            .unwrap_or_default()
    }

    pub fn can_accept_device(&self) -> bool {
        self.governance
            .node()
            .is_some_and(|n| n.can_accept_device())
    }

    /// Runs `f` against the live state without cloning it.
    pub fn with_workspace_state<R>(&self, f: impl FnOnce(&WorkspaceState) -> R) -> Option<R> {
        Some(self.governance.node()?.with_workspace_state(f))
    }

    pub fn pending_request_count(&self) -> usize {
        self.governance
            .node()
            .map(|n| n.pending_request_count())
            .unwrap_or(0)
    }

    pub fn pending_link_request_count(&self) -> usize {
        self.governance
            .node()
            .map(|n| n.pending_link_request_count())
            .unwrap_or(0)
    }

    pub fn pending_requests(&self) -> Vec<PendingJoinRequest> {
        self.governance
            .node()
            .map(|n| n.pending_requests())
            .unwrap_or_default()
    }

    pub fn pending_link_requests(&self) -> Vec<PendingLinkRequest> {
        self.governance
            .node()
            .map(|n| n.pending_link_requests())
            .unwrap_or_default()
    }

    pub fn join_status(&self) -> JoinStatus {
        self.governance
            .node()
            .map(|n| n.join_status())
            .unwrap_or(JoinStatus::Idle)
    }

    pub fn relay_url(&self) -> String {
        self.governance
            .node()
            .map(|n| n.relay_url())
            .unwrap_or_default()
    }

    pub fn relay_connected(&self) -> bool {
        self.governance.node().is_some_and(|n| n.relay_connected())
    }

    pub fn set_relay_url(&self, url: String) -> Result<()> {
        self.gov_node()?.set_relay_url(url)
    }

    pub fn create_invite(
        &self,
        expires_in_secs: Option<i64>,
        max_uses: Option<u32>,
    ) -> Result<InviteCode> {
        self.gov_node()?.create_invite(expires_in_secs, max_uses)
    }

    pub fn revoke_invite(&self, invite_id: [u8; 16]) -> Result<()> {
        self.gov_node()?.revoke_invite(invite_id)
    }

    pub fn accept_join_request(&self, pubkey: PublicKey) -> Result<()> {
        self.gov_node()?.accept_join_request(pubkey)
    }

    pub fn decline_join_request(&self, pubkey: PublicKey) -> Result<()> {
        self.gov_node()?.decline_join_request(pubkey)
    }

    pub fn create_device_link(&self) -> Result<LinkCode> {
        self.gov_node()?.create_device_link()
    }

    pub fn approve_device_link(&self, device: PublicKey) -> Result<()> {
        self.gov_node()?.approve_device_link(device)
    }

    pub fn decline_device_link(&self, device: PublicKey) -> Result<()> {
        self.gov_node()?.decline_device_link(device)
    }

    pub fn revoke_device(&self, user: UserId, device: PublicKey) -> Result<()> {
        self.gov_node()?.revoke_device(user, device)
    }

    pub fn set_member_permissions(&self, user: UserId, permissions: Permissions) -> Result<()> {
        self.gov_node()?.set_member_permissions(user, permissions)
    }

    pub fn remove_member(&self, user: UserId) -> Result<()> {
        self.gov_node()?.remove_member(user)
    }

    pub fn leave_workspace(&self) -> Result<()> {
        self.gov_node()?.leave_workspace()
    }

    pub fn set_display_name(&self, name: String) -> Result<()> {
        self.gov_node()?.set_display_name(name)
    }

    pub fn request_join(&self, invite: InviteCode, display_name: String) -> Result<()> {
        self.gov_node()?.request_join(invite, display_name)
    }

    pub fn request_join_replicant(&self, invite: InviteCode, display_name: String) -> Result<()> {
        self.gov_node()?
            .request_join_replicant(invite, display_name)
    }

    pub fn request_device_link(&self, link: LinkCode, device_name: String) -> Result<()> {
        self.gov_node()?.request_device_link(link, device_name)
    }
}
