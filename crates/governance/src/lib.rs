mod chain;
mod invite;
mod keys;
mod link;

pub use chain::{
    Action, DeviceInfo, Event, InviteRecord, Ledger, MemberInfo, Permissions, Role, WorkspaceState,
    unix_now,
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
            Action::PublishInvite {
                invite_id: [1; 16],
                code_hash: [2; 32],
                expires_at: None,
                max_uses: None,
            },
        )?;
        ledger.append(
            &alice_laptop,
            Action::AcceptMember {
                member: bob_desktop.public_key(),
                display_name: "Bob".into(),
                device_name: "Desktop".into(),
                invite_id: [1; 16],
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

        // Paired device (Laptop) cannot revoke the origin device (Desktop).
        assert!(matches!(
            ledger.append(
                &alice_laptop,
                Action::RevokeDevice {
                    user: alice_uid,
                    device: alice_desktop.public_key(),
                },
            ),
            Err(Error::Unauthorized)
        ));

        // Origin device (Desktop) revokes the paired device (Laptop).
        ledger.append(
            &alice_desktop,
            Action::RevokeDevice {
                user: alice_uid,
                device: alice_laptop.public_key(),
            },
        )?;
        assert!(!ledger.state().is_active_pin(&alice_laptop.pin()));
        assert!(ledger.state().is_owner_device(&alice_desktop.public_key()));
        // Origin device cannot revoke itself.
        assert!(matches!(
            ledger.append(
                &alice_desktop,
                Action::RevokeDevice {
                    user: alice_uid,
                    device: alice_desktop.public_key(),
                }
            ),
            Err(Error::Unauthorized)
        ));

        // A paired device can revoke itself (leave) without affecting the origin device.
        let (alice_phone, _) = Signer::generate()?;
        ledger.append(
            &alice_desktop,
            Action::LinkDevice {
                user: alice_uid,
                device: alice_phone.public_key(),
                device_name: "Phone".into(),
            },
        )?;
        assert!(ledger.state().is_active_pin(&alice_phone.pin()));
        ledger.append(
            &alice_phone,
            Action::RevokeDevice {
                user: alice_uid,
                device: alice_phone.public_key(),
            },
        )?;
        assert!(!ledger.state().is_active_pin(&alice_phone.pin()));
        assert!(ledger.state().is_active_pin(&alice_desktop.pin()));

        Ok(())
    }

    #[test]
    fn member_can_leave_workspace() -> Result<()> {
        let (alice, _) = Signer::generate()?;
        let (bob, _) = Signer::generate()?;
        let (carol, _) = Signer::generate()?;
        let mut ledger = Ledger::create_genesis(&alice, Uuid::new_v4(), "WS", "Alice", "Desktop")?;
        let invite = InviteCode::generate(
            ledger.state().workspace_id,
            alice.pin(),
            alice.pin(),
            "https://relay.example",
        )?;
        ledger.append(
            &alice,
            Action::PublishInvite {
                invite_id: invite.invite_id(),
                code_hash: invite.code_hash(),
                expires_at: None,
                max_uses: None,
            },
        )?;
        for (signer, name) in [(&bob, "Bob"), (&carol, "Carol")] {
            ledger.append(
                &alice,
                Action::AcceptMember {
                    member: signer.public_key(),
                    display_name: name.into(),
                    device_name: "Desktop".into(),
                    invite_id: invite.invite_id(),
                },
            )?;
        }

        // Bob cannot remove Carol, and Alice (owner) cannot remove herself.
        assert!(matches!(
            ledger.append(&bob, Action::RemoveMember { user: UserId(carol.public_key()) }),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(
            ledger.append(&alice, Action::RemoveMember { user: UserId(alice.public_key()) }),
            Err(Error::Unauthorized)
        ));

        // Bob can leave the workspace himself.
        ledger.append(&bob, Action::RemoveMember { user: UserId(bob.public_key()) })?;
        assert!(!ledger.state().is_active_pin(&bob.pin()));
        assert!(ledger.state().is_active_pin(&carol.pin()));
        Ok(())
    }

    #[test]
    fn accept_member_requires_valid_invite() -> Result<()> {
        let (owner, _) = Signer::generate()?;
        let (bob, _) = Signer::generate()?;
        let (carol, _) = Signer::generate()?;
        let (dave, _) = Signer::generate()?;
        let (erin, _) = Signer::generate()?;
        let ws_id = Uuid::new_v4();
        let mut ledger = Ledger::create_genesis(&owner, ws_id, "WS", "Alice", "Desktop")?;

        // Unknown invite_id is rejected.
        assert!(matches!(
            ledger.append(
                &owner,
                Action::AcceptMember {
                    member: bob.public_key(),
                    display_name: "Bob".into(),
                    device_name: "Desktop".into(),
                    invite_id: [9; 16],
                },
            ),
            Err(Error::InvalidInvite)
        ));

        // Single-use invite succeeds once, then rejects a second use.
        let one_use = [1; 16];
        ledger.append(
            &owner,
            Action::PublishInvite {
                invite_id: one_use,
                code_hash: [1; 32],
                expires_at: None,
                max_uses: Some(1),
            },
        )?;
        ledger.append(
            &owner,
            Action::AcceptMember {
                member: bob.public_key(),
                display_name: "Bob".into(),
                device_name: "Desktop".into(),
                invite_id: one_use,
            },
        )?;
        assert!(ledger.state().is_active_pin(&bob.pin()));
        assert!(matches!(
            ledger.append(
                &owner,
                Action::AcceptMember {
                    member: carol.public_key(),
                    display_name: "Carol".into(),
                    device_name: "Desktop".into(),
                    invite_id: one_use,
                },
            ),
            Err(Error::InvalidInvite)
        ));

        // Revoked invite is rejected even when merged from a signed event.
        let revoked_id = [2; 16];
        ledger.append(
            &owner,
            Action::PublishInvite {
                invite_id: revoked_id,
                code_hash: [2; 32],
                expires_at: None,
                max_uses: None,
            },
        )?;
        ledger.append(&owner, Action::RevokeInvite { invite_id: revoked_id })?;
        let rogue = ledger.sign_actions(
            &owner,
            [Action::AcceptMember {
                member: dave.public_key(),
                display_name: "Dave".into(),
                device_name: "Desktop".into(),
                invite_id: revoked_id,
            }],
        );
        ledger.merge(rogue)?;
        assert!(!ledger.state().is_active_pin(&dave.pin()));

        // Expired invite is rejected at apply time.
        let expired_id = [3; 16];
        ledger.append(
            &owner,
            Action::PublishInvite {
                invite_id: expired_id,
                code_hash: [3; 32],
                expires_at: Some(1),
                max_uses: None,
            },
        )?;
        assert!(matches!(
            ledger.append(
                &owner,
                Action::AcceptMember {
                    member: erin.public_key(),
                    display_name: "Erin".into(),
                    device_name: "Desktop".into(),
                    invite_id: expired_id,
                },
            ),
            Err(Error::InvalidInvite)
        ));
        Ok(())
    }

    #[test]
    fn invite_from_bytes_enforces_relay_length_bound() -> Result<()> {
        let (owner, _) = Signer::generate()?;
        let ws_id = Uuid::new_v4();
        let exact = InviteCode::generate(ws_id, owner.pin(), owner.pin(), "a".repeat(200))?;
        let encoded = exact.to_bytes()?;
        assert_eq!(InviteCode::from_bytes(&encoded)?, exact);

        // Craft a 201-byte relay payload and ensure from_bytes rejects it.
        let mut oversized = encoded[..encoded.len() - 201].to_vec();
        oversized.push(201);
        oversized.extend(std::iter::repeat_n(b'a', 201));
        assert!(matches!(
            InviteCode::from_bytes(&oversized),
            Err(Error::InvalidInvite)
        ));
        Ok(())
    }

    #[test]
    fn replicant_role_cannot_be_granted_permissions() -> Result<()> {
        let (owner, _) = Signer::generate()?;
        let (rep, _) = Signer::generate()?;
        let ws_id = Uuid::new_v4();
        let mut ledger = Ledger::create_genesis(&owner, ws_id, "Team", "Alice", "Desktop")?;
        let invite = InviteCode::generate(ws_id, owner.pin(), owner.pin(), "relay.local:443")?;
        ledger.append(
            &owner,
            Action::PublishInvite {
                invite_id: invite.invite_id(),
                code_hash: invite.code_hash(),
                expires_at: None,
                max_uses: None,
            },
        )?;
        ledger.append(
            &owner,
            Action::AcceptReplicant {
                member: rep.public_key(),
                display_name: "Office Mirror".into(),
                device_name: "Replicant".into(),
                invite_id: invite.invite_id(),
            },
        )?;
        let info = ledger
            .state()
            .member(&UserId(rep.public_key()))
            .expect("replicant active");
        assert_eq!(info.role, Role::Replicant);
        assert!(info.is_replicant());
        assert!(!info.can_accept_users());
        assert!(ledger.state().is_replicant_device(&rep.public_key()));

        // Owner cannot grant accept_users permission to a replicant.
        assert!(matches!(
            ledger.append(
                &owner,
                Action::SetPermissions {
                    user: UserId(rep.public_key()),
                    permissions: Permissions { accept_users: true },
                },
            ),
            Err(Error::Unauthorized)
        ));

        // Replicant can still be removed by owner.
        ledger.append(
            &owner,
            Action::RemoveMember {
                user: UserId(rep.public_key()),
            },
        )?;
        assert!(!ledger.state().is_active_pin(&rep.pin()));
        assert!(ledger.state().is_replicant_device(&rep.public_key()));
        Ok(())
    }
}
