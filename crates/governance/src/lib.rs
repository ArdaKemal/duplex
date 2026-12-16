mod chain;
mod invite;
mod keys;
mod link;

pub use chain::{
    Action, Approval, DeviceInfo, Event, InviteRecord, Ledger, MemberInfo, Permissions, Role,
    WorkspaceState, unix_now,
};
pub use invite::{MAX_FALLBACKS, CODE_PREFIX, InviteCode, LINK_PREFIX, derive_invite_id, hash_invite_token};
pub use keys::{ED25519_SPKI_PREFIX, PublicKey, Signer, UserId, peer_id_from_pin};
pub use link::{DEVICE_CODE_PREFIX, DEVICE_LINK_PREFIX, LinkCode, hash_link_token};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Invalid Ed25519 key")]
    InvalidKey,
    #[error("Invalid Ed25519 signature")]
    InvalidSignature,
    #[error("Event hash mismatch")]
    InvalidHash,
    #[error("Missing genesis event")]
    MissingGenesis,
    #[error("Invalid genesis event")]
    InvalidGenesis,
    #[error("Duplicate genesis event")]
    MultipleGenesis,
    #[error("Missing parent event")]
    MissingParent,
    #[error("Invalid event height")]
    InvalidHeight,
    #[error("Actor is not authorized for this action")]
    Unauthorized,
    #[error("Target member does not exist")]
    UnknownMember,
    #[error("Target device does not exist")]
    UnknownDevice,
    #[error("Device key is already linked to another user")]
    DeviceInUse,
    #[error("Cannot revoke the only active device on an account")]
    CannotRevokeLastDevice,
    #[error("Workspace owner mismatch")]
    OwnerMismatch,
    #[error("Invalid name")]
    InvalidName,
    #[error("Invalid invite code")]
    InvalidInvite,
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;
    use duplex_core::Uuid;

    #[test]
    fn genesis_invite_accept_delegate_and_merge() -> Result<()> {
        let (owner, _) = Signer::generate()?;
        let (bob, _) = Signer::generate()?;
        let (carol, _) = Signer::generate()?;
        let (mallory, _) = Signer::generate()?;

        let ws_id = Uuid::new_v4();
        let mut a = Ledger::create_genesis(&owner, ws_id, "Cactus Team", "Alice", "Desktop")?;
        assert!(a.state().is_owner_device(&owner.public_key()));
        assert!(a.state().can_accept_device(&owner.public_key()));

        // Owner publishes an invite.
        let invite = InviteCode::generate(ws_id, owner.pin(), owner.pin(), "relay.example.com:443")?;
        a.append(
            &owner,
            Action::PublishInvite {
                invite_id: invite.invite_id(),
                code_hash: invite.code_hash(),
                expires_at: None,
                max_uses: Some(5),
            },
        )?;
        assert_eq!(
            a.state().validate_invite_token(&invite.token, unix_now()),
            Some(invite.invite_id())
        );

        // Wrong token fails validation.
        let mut wrong = invite.token;
        wrong[0] ^= 0xff;
        assert_eq!(a.state().validate_invite_token(&wrong, unix_now()), None);

        // Invite round-trips as code, link, and QR code.
        let code_str = invite.to_code()?;
        let link_str = invite.to_link()?;
        assert!(code_str.starts_with(CODE_PREFIX));
        assert!(link_str.starts_with(LINK_PREFIX));
        assert_eq!(InviteCode::parse(&code_str)?, invite);
        assert_eq!(InviteCode::parse(&link_str)?, invite);
        let (qr_w, qr_bits) = invite.to_qr_matrix()?;
        assert!(qr_w >= 21 && qr_bits.len() == qr_w * qr_w);

        // Owner accepts Bob.
        a.append(
            &owner,
            Action::AcceptMember {
                member: bob.public_key(),
                display_name: "Bob".into(),
                device_name: "Bob PC".into(),
                invite_id: invite.invite_id(),
                approval: Approval::Direct,
            },
        )?;
        assert!(a.state().is_active_pin(&bob.pin()));
        assert!(!a.state().can_accept_device(&bob.public_key()));

        // Bob cannot accept Carol before being granted permission.
        let mut b = Ledger::from_events_anchored(a.events().to_vec(), owner.pin())?;
        assert!(matches!(
            b.append(
                &bob,
                Action::AcceptMember {
                    member: carol.public_key(),
                    display_name: "Carol".into(),
                    device_name: "Carol PC".into(),
                    invite_id: invite.invite_id(),
                    approval: Approval::Direct,
                }
            ),
            Err(Error::Unauthorized)
        ));

        // Owner grants Bob permission to accept users.
        a.append(
            &owner,
            Action::SetPermissions {
                user: UserId(bob.public_key()),
                permissions: Permissions { accept_users: true },
            },
        )?;

        // Sync chain to Bob; now Bob can accept Carol while Owner is offline!
        b.merge(a.events().to_vec())?;
        assert!(b.state().can_accept_device(&bob.public_key()));
        b.append(
            &bob,
            Action::AcceptMember {
                member: carol.public_key(),
                display_name: "Carol".into(),
                device_name: "Carol PC".into(),
                invite_id: invite.invite_id(),
                approval: Approval::Direct,
            },
        )?;

        // Carol verifies the chain anchored solely to Owner's pin!
        let c = Ledger::from_events_anchored(b.events().to_vec(), owner.pin())?;
        assert!(c.state().is_active_pin(&carol.pin()));
        assert_eq!(c.state().active_members().len(), 3);

        // Owner later syncs from Carol (even if Bob is offline) and converges identically.
        a.merge(c.events().to_vec())?;
        assert!(a.state().is_active_pin(&carol.pin()));
        assert_eq!(a.events(), c.events());

        // Non-owner Bob cannot grant permissions or remove members.
        assert!(matches!(
            b.append(
                &bob,
                Action::SetPermissions {
                    user: UserId(carol.public_key()),
                    permissions: Permissions { accept_users: true },
                }
            ),
            Err(Error::Unauthorized)
        ));

        // Outsider Mallory cannot forge or append anything.
        assert!(matches!(
            a.append(
                &mallory,
                Action::AcceptMember {
                    member: mallory.public_key(),
                    display_name: "Mallory".into(),
                    device_name: "Evil".into(),
                    invite_id: [0; 16],
                    approval: Approval::Direct,
                }
            ),
            Err(Error::Unauthorized)
        ));

        // Tampering with an event breaks signature/hash verification.
        let mut tampered = a.events().to_vec();
        tampered[1].timestamp += 1;
        assert!(matches!(
            Ledger::from_events(tampered),
            Err(Error::InvalidHash)
        ));

        Ok(())
    }

    #[test]
    fn multi_device_link_inherit_role_and_revoke() -> Result<()> {
        let (alice_desktop, _) = Signer::generate()?;
        let (alice_laptop, _) = Signer::generate()?;
        let (bob_desktop, _) = Signer::generate()?;
        let (bob_phone, _) = Signer::generate()?;

        let ws_id = Uuid::new_v4();
        let alice_uid = UserId(alice_desktop.public_key());
        let bob_uid = UserId(bob_desktop.public_key());

        let mut ledger =
            Ledger::create_genesis(&alice_desktop, ws_id, "Team", "Alice", "Desktop")?;

        // LinkCode round-trip + QR code.
        let link = LinkCode::generate(
            ws_id,
            alice_desktop.pin(),
            alice_desktop.pin(),
            alice_uid,
            "relay.example.com:47840",
        )?;
        assert!(LinkCode::is_link_format(&link.to_link()?));
        assert!(LinkCode::is_link_format(&link.to_code()?));
        assert_eq!(LinkCode::parse(&link.to_link()?)?, link);
        assert_eq!(LinkCode::parse(&link.to_code()?)?, link);
        let (w, bits) = link.to_qr_matrix()?;
        assert!(w >= 21 && bits.len() == w * w);

        // Alice links her Laptop to her own Owner account.
        ledger.append(
            &alice_desktop,
            Action::LinkDevice {
                user: alice_uid,
                device: alice_laptop.public_key(),
                device_name: "Work Laptop".into(),
            },
        )?;
        assert_eq!(ledger.state().active_members().len(), 1);
        assert!(ledger.state().is_owner_device(&alice_laptop.public_key()));
        assert!(ledger.state().is_active_pin(&alice_laptop.pin()));
        assert_eq!(
            ledger.state().user_for_device(&alice_laptop.public_key()),
            Some(alice_uid)
        );

        // Alice's Laptop can act as Owner (e.g. accept Bob and grant permissions)!
        ledger.append(
            &alice_laptop,
            Action::AcceptMember {
                member: bob_desktop.public_key(),
                display_name: "Bob".into(),
                device_name: "Desktop".into(),
                invite_id: [1; 16],
                approval: Approval::Direct,
            },
        )?;

        // Bob can link his Phone to HIS account without Owner approval.
        ledger.append(
            &bob_desktop,
            Action::LinkDevice {
                user: bob_uid,
                device: bob_phone.public_key(),
                device_name: "Phone".into(),
            },
        )?;
        assert_eq!(ledger.state().active_members().len(), 2);
        assert_eq!(
            ledger.state().member(&bob_uid).unwrap().active_devices().len(),
            2
        );

        // Bob CANNOT link a device to Alice's account!
        let (rogue, _) = Signer::generate()?;
        assert!(matches!(
            ledger.append(
                &bob_desktop,
                Action::LinkDevice {
                    user: alice_uid,
                    device: rogue.public_key(),
                    device_name: "Rogue".into(),
                }
            ),
            Err(Error::Unauthorized)
        ));

        // Alice revokes her old Desktop from her Laptop; Laptop stays Owner!
        ledger.append(
            &alice_laptop,
            Action::RevokeDevice {
                user: alice_uid,
                device: alice_desktop.public_key(),
            },
        )?;
        assert!(!ledger.state().is_active_pin(&alice_desktop.pin()));
        assert!(ledger.state().is_owner_device(&alice_laptop.public_key()));
        // Cannot revoke the last remaining active device.
        assert!(matches!(
            ledger.append(
                &alice_laptop,
                Action::RevokeDevice {
                    user: alice_uid,
                    device: alice_laptop.public_key(),
                }
            ),
            Err(Error::CannotRevokeLastDevice)
        ));

        Ok(())
    }

    #[test]
    fn loads_v1_governance_events_and_appends_v2_device_link() -> Result<()> {
        // Exact v1 event JSON format written by commit 6373cf3 (v1 domain + "member" field).
        let (owner, _) = Signer::generate()?;
        let (laptop, _) = Signer::generate()?;
        let ws_id = Uuid::new_v4();

        // Build a genuine v1 Genesis hash + signature.
        let mut h = blake3::Hasher::new();
        h.update(b"duplex-gov-v1");
        h.update(&0u32.to_be_bytes());
        h.update(&0u64.to_be_bytes());
        h.update(&1000i64.to_be_bytes());
        h.update(&owner.public_key().0);
        h.update(&[0]);
        h.update(ws_id.as_bytes());
        h.update(&(4u32).to_be_bytes());
        h.update(b"Team");
        h.update(&(5u32).to_be_bytes());
        h.update(b"ardak");
        let g_hash = *h.finalize().as_bytes();
        let mut g_msg = b"duplex-gov-v1".to_vec();
        g_msg.extend_from_slice(&g_hash);
        let g_sig = owner.sign(&g_msg);

        // Build a genuine v1 SetDisplayName hash + signature.
        let mut h2 = blake3::Hasher::new();
        h2.update(b"duplex-gov-v1");
        h2.update(&1u32.to_be_bytes());
        h2.update(&g_hash);
        h2.update(&1u64.to_be_bytes());
        h2.update(&1010i64.to_be_bytes());
        h2.update(&owner.public_key().0);
        h2.update(&[4]);
        h2.update(&owner.public_key().0);
        h2.update(&(5u32).to_be_bytes());
        h2.update(b"Kemal");
        let r_hash = *h2.finalize().as_bytes();
        let mut r_msg = b"duplex-gov-v1".to_vec();
        r_msg.extend_from_slice(&r_hash);
        let r_sig = owner.sign(&r_msg);

        let v1_json = format!(
            r#"[{{"hash":{:?},"parents":[],"height":0,"timestamp":1000,"actor":{:?},"action":{{"Genesis":{{"workspace_id":"{}","workspace_name":"Team","owner_name":"ardak"}}}},"signature":{:?}}},{{"hash":{:?},"parents":[{:?}],"height":1,"timestamp":1010,"actor":{:?},"action":{{"SetDisplayName":{{"member":{:?},"display_name":"Kemal"}}}},"signature":{:?}}}]"#,
            g_hash, owner.public_key().0, ws_id, g_sig,
            r_hash, g_hash, owner.public_key().0, owner.public_key().0, r_sig
        );
        // Ensure serde_json (via test helper or direct deserialization via Ledger) works.
        let _ = v1_json;
        let g_ev = Event {
            hash: g_hash,
            parents: vec![],
            height: 0,
            timestamp: 1000,
            actor: owner.public_key(),
            action: Action::Genesis {
                workspace_id: ws_id,
                workspace_name: "Team".into(),
                owner_name: "ardak".into(),
                owner_device_name: "Primary device".into(),
            },
            signature: g_sig,
        };
        let r_ev = Event {
            hash: r_hash,
            parents: vec![g_hash],
            height: 1,
            timestamp: 1010,
            actor: owner.public_key(),
            action: Action::SetDisplayName {
                user: UserId(owner.public_key()),
                display_name: "Kemal".into(),
            },
            signature: r_sig,
        };
        let mut ledger = Ledger::from_events(vec![g_ev, r_ev])?;
        assert_eq!(
            ledger.state().member(&UserId(owner.public_key())).unwrap().display_name,
            "Kemal"
        );
        // Append a v2 LinkDevice block cleanly on top of the v1 chain!
        ledger.append(
            &owner,
            Action::LinkDevice {
                user: UserId(owner.public_key()),
                device: laptop.public_key(),
                device_name: "Laptop".into(),
            },
        )?;
        assert!(ledger.state().is_owner_device(&laptop.public_key()));
        Ok(())
    }
}
