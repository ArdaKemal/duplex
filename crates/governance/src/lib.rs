mod chain;
mod invite;
mod keys;

pub use chain::{
    Action, Approval, Event, InviteRecord, Ledger, MemberInfo, Permissions, Role, WorkspaceState,
    unix_now,
};
pub use invite::{CODE_PREFIX, InviteCode, LINK_PREFIX, derive_invite_id, hash_invite_token};
pub use keys::{ED25519_SPKI_PREFIX, PublicKey, Signer, peer_id_from_pin};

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
        let mut a = Ledger::create_genesis(&owner, ws_id, "Cactus Team", "Alice")?;
        assert!(a.state().is_owner(&owner.public_key()));
        assert!(a.state().can_accept(&owner.public_key()));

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
                invite_id: invite.invite_id(),
                approval: Approval::Direct,
            },
        )?;
        assert!(a.state().is_active_pin(&bob.pin()));
        assert!(!a.state().can_accept(&bob.public_key()));

        // Bob cannot accept Carol before being granted permission.
        let mut b = Ledger::from_events_anchored(a.events().to_vec(), owner.pin())?;
        assert!(matches!(
            b.append(
                &bob,
                Action::AcceptMember {
                    member: carol.public_key(),
                    display_name: "Carol".into(),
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
                member: bob.public_key(),
                permissions: Permissions { accept_users: true },
            },
        )?;

        // Sync chain to Bob; now Bob can accept Carol while Owner is offline!
        b.merge(a.events().to_vec())?;
        assert!(b.state().can_accept(&bob.public_key()));
        b.append(
            &bob,
            Action::AcceptMember {
                member: carol.public_key(),
                display_name: "Carol".into(),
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
                    member: carol.public_key(),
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
                    invite_id: [0; 16],
                    approval: Approval::Direct,
                }
            ),
            Err(Error::Unauthorized)
        ));

        // Tampering with an event breaks signature/hash verification.
        let mut tampered = a.events().to_vec();
        tampered[1].timestamp += 1;
        assert!(matches!(Ledger::from_events(tampered), Err(Error::InvalidHash)));

        Ok(())
    }
}
