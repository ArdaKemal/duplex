//! Concurrent governance changes reach one state on every device.

use duplex_core::Uuid;
use duplex_governance::{
    Action, Error, Event, Ledger, Permissions, Result, Signer, UserId,
};

fn key() -> Signer {
    Signer::generate().unwrap().0
}

fn accept(member: &Signer, name: &str) -> Action {
    Action::AcceptMember {
        member: member.public_key(),
        display_name: name.into(),
        device_name: "Desktop".into(),
        invite_id: [0; 16],
    }
}

fn approver(user: &Signer, accept_users: bool) -> Action {
    Action::SetPermissions {
        user: UserId(user.public_key()),
        permissions: Permissions { accept_users },
    }
}

fn remove(user: &Signer) -> Action {
    Action::RemoveMember {
        user: UserId(user.public_key()),
    }
}

fn publish_invite() -> Action {
    Action::PublishInvite {
        invite_id: [0; 16],
        code_hash: [0; 32],
        expires_at: None,
        max_uses: None,
    }
}

/// A workspace where Bob may admit members.
fn workspace(owner: &Signer, bob: &Signer) -> Result<Ledger> {
    let mut ledger = Ledger::create_genesis(owner, Uuid::new_v4(), "Team", "Owner", "Desktop")?;
    ledger.append(owner, publish_invite())?;
    ledger.append(owner, accept(bob, "Bob"))?;
    ledger.append(owner, approver(bob, true))?;
    Ok(ledger)
}

/// Both devices hold the same history and state, and so does a device that
/// verifies the history at once.
fn assert_converged(a: &Ledger, b: &Ledger) -> Result<()> {
    assert_eq!(a.events(), b.events());
    assert_eq!(a.state(), b.state());
    assert_eq!(Ledger::from_events(a.events().to_vec())?.state(), a.state());
    Ok(())
}

#[test]
fn a_downgrade_voids_the_admission_it_raced_in_either_order() -> Result<()> {
    let mut orders = [false; 2];
    for _ in 0..64 {
        let (owner, bob, carol) = (key(), key(), key());
        let mut a = workspace(&owner, &bob)?;
        let mut b = a.clone();
        let downgrade = a.append(&owner, approver(&bob, false))?;
        let admission = b.append(&bob, accept(&carol, "Carol"))?;
        a.merge(vec![admission.clone()])?;
        b.merge(vec![downgrade.clone()])?;
        assert_converged(&a, &b)?;
        assert!(!a.state().is_active_pin(&carol.pin()));
        assert!(!a.state().can_accept_device(&bob.public_key()));
        assert!(a.contains(&admission.hash));
        orders[usize::from(downgrade.hash < admission.hash)] = true;
        if orders == [true; 2] {
            return Ok(());
        }
    }
    panic!("Both canonical orders should occur");
}

#[test]
fn a_downgrade_keeps_the_admissions_it_saw() -> Result<()> {
    let (owner, bob, carol) = (key(), key(), key());
    let mut a = workspace(&owner, &bob)?;
    let mut b = a.clone();
    let admission = b.append(&bob, accept(&carol, "Carol"))?;
    a.merge(vec![admission])?;
    let downgrade = a.append(&owner, approver(&bob, false))?;
    b.merge(vec![downgrade])?;
    assert_converged(&a, &b)?;
    assert!(a.state().is_active_pin(&carol.pin()));
    assert!(!a.state().can_accept_device(&bob.public_key()));
    Ok(())
}

#[test]
fn a_removed_member_cannot_act_from_an_old_view() -> Result<()> {
    let (owner, bob, evil) = (key(), key(), key());
    let mut a = workspace(&owner, &bob)?;
    let old = a.clone();
    a.append(&owner, remove(&bob))?;
    for name in ["One", "Two", "Three"] {
        a.append(
            &owner,
            Action::SetDisplayName {
                user: UserId(owner.public_key()),
                display_name: name.into(),
            },
        )?;
    }
    // Signed on the view from before the removal, the event sorts before it.
    let backdated = old.sign_actions(&bob, [accept(&evil, "Evil")]);
    let mut late = old.clone();
    late.merge(backdated.clone())?;
    assert!(late.state().is_active_pin(&evil.pin()));
    a.merge(backdated.clone())?;
    late.merge(a.events().to_vec())?;
    assert_converged(&a, &late)?;
    assert!(!a.state().is_active_pin(&evil.pin()));
    assert!(!a.state().is_active_pin(&bob.pin()));
    assert!(a.contains(&backdated[0].hash));
    Ok(())
}

#[test]
fn a_member_admitted_again_acts_after_seeing_it() -> Result<()> {
    let (owner, bob, carol) = (key(), key(), key());
    let mut a = workspace(&owner, &bob)?;
    a.append(&owner, remove(&bob))?;
    a.append(&owner, accept(&bob, "Bob"))?;
    a.append(&owner, approver(&bob, true))?;
    let mut b = a.clone();
    b.append(&bob, accept(&carol, "Carol"))?;
    a.merge(b.events().to_vec())?;
    assert_converged(&a, &b)?;
    assert!(a.state().is_active_pin(&carol.pin()));
    Ok(())
}

#[test]
fn unauthorized_events_stay_without_blocking_later_ones() -> Result<()> {
    let (owner, bob, carol, mallory) = (key(), key(), key(), key());
    let mut a = Ledger::create_genesis(&owner, Uuid::new_v4(), "Team", "Owner", "Desktop")?;
    a.append(&owner, publish_invite())?;
    a.append(&owner, accept(&bob, "Bob"))?;
    assert!(matches!(
        a.clone().append(&bob, accept(&carol, "Carol")),
        Err(Error::Unauthorized)
    ));
    let forged = [
        a.sign_actions(&bob, [accept(&carol, "Carol")]),
        a.sign_actions(&mallory, [accept(&mallory, "Mallory")]),
    ]
    .concat();
    let mut b = a.clone();
    b.merge(forged.clone())?;
    b.append(&owner, accept(&carol, "Carol"))?;
    a.merge(b.events().to_vec())?;
    assert_converged(&a, &b)?;
    assert!(a.state().is_active_pin(&carol.pin()));
    assert!(!a.state().is_active_pin(&mallory.pin()));
    assert!(forged.iter().all(|e| a.contains(&e.hash)));
    Ok(())
}

#[test]
fn devices_revoking_each_other_leave_the_first_in_order() -> Result<()> {
    let (desktop, laptop) = (key(), key());
    let owner = UserId(desktop.public_key());
    let mut a = Ledger::create_genesis(&desktop, Uuid::new_v4(), "Team", "Owner", "Desktop")?;
    a.append(
        &desktop,
        Action::LinkDevice {
            user: owner,
            device: laptop.public_key(),
            device_name: "Laptop".into(),
        },
    )?;
    let mut b = a.clone();
    let revoke = |device: &Signer| Action::RevokeDevice {
        user: owner,
        device: device.public_key(),
    };
    let first = a.append(&desktop, revoke(&laptop))?;
    assert!(b.append(&laptop, revoke(&desktop)).is_err());
    let second = b.append(&laptop, revoke(&laptop))?;
    a.merge(vec![second.clone()])?;
    b.merge(vec![first.clone()])?;
    assert_converged(&a, &b)?;
    assert!(a.state().is_owner_device(&desktop.public_key()));
    assert!(!a.state().is_active_pin(&laptop.pin()));
    assert_eq!(a.state().member(&owner).unwrap().active_devices().len(), 1);
    Ok(())
}

#[test]
fn a_voided_removal_does_not_void_the_targets_concurrent_actions() -> Result<()> {
    let (desktop, laptop, bob, carol) = (key(), key(), key(), key());
    let owner = UserId(desktop.public_key());
    let mut base = workspace(&desktop, &bob)?;
    base.append(
        &desktop,
        Action::LinkDevice {
            user: owner,
            device: laptop.public_key(),
            device_name: "Laptop".into(),
        },
    )?;
    let (mut a, mut b, mut c) = (base.clone(), base.clone(), base);
    // Laptop removes Bob while Desktop revokes Laptop and Bob admits Carol.
    let remove_bob = a.append(&laptop, remove(&bob))?;
    let revoke_laptop = b.append(
        &desktop,
        Action::RevokeDevice {
            user: owner,
            device: laptop.public_key(),
        },
    )?;
    let admit_carol = c.append(&bob, accept(&carol, "Carol"))?;
    let all = vec![remove_bob, revoke_laptop, admit_carol];
    a.merge(all.clone())?;
    b.merge(all.clone())?;
    c.merge(all)?;
    assert_converged(&a, &b)?;
    assert_converged(&a, &c)?;
    assert!(!a.state().is_active_pin(&laptop.pin()));
    assert!(a.state().is_active_pin(&bob.pin()));
    assert!(a.state().is_active_pin(&carol.pin()));
    Ok(())
}

/// Seeded choices, so a failure names its scenario.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Owner devices hold keys 0 and 1, members 2 to 4, and keys 5 to 7 are spare.
fn any_action(rng: &mut Rng, keys: &[Signer], actor: usize) -> Action {
    let user = |i: usize| UserId(keys[if i < 2 { 0 } else { i }].public_key());
    let target = &keys[rng.below(keys.len())];
    match rng.below(7) {
        0 => accept(target, "Member"),
        1 => approver(&keys[2 + rng.below(3)], rng.below(2) == 0),
        2 => remove(&keys[2 + rng.below(3)]),
        3 => Action::SetDisplayName {
            user: user(actor),
            display_name: format!("Name {}", rng.below(100)),
        },
        4 => Action::LinkDevice {
            user: user(actor),
            device: keys[5 + rng.below(3)].public_key(),
            device_name: "Spare".into(),
        },
        5 => Action::RevokeDevice {
            user: user(rng.below(5)),
            device: target.public_key(),
        },
        _ => Action::PublishInvite {
            invite_id: [rng.below(256) as u8; 16],
            code_hash: [0; 32],
            expires_at: None,
            max_uses: None,
        },
    }
}

#[test]
fn devices_converge_in_any_delivery_order() -> Result<()> {
    for seed in 1..=24u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let keys: Vec<Signer> = (0..8).map(|_| key()).collect();
        let owner = UserId(keys[0].public_key());
        let mut base =
            Ledger::create_genesis(&keys[0], Uuid::new_v4(), "Team", "Owner", "Desktop")?;
        base.append(&keys[0], publish_invite())?;
        base.append(
            &keys[0],
            Action::LinkDevice {
                user: owner,
                device: keys[1].public_key(),
                device_name: "Laptop".into(),
            },
        )?;
        for member in &keys[2..5] {
            base.append(&keys[0], accept(member, "Member"))?;
            base.append(&keys[0], approver(member, true))?;
        }
        // Each of the first five devices acts on its own view.
        let mut views = vec![base.clone(); 5];
        let mut old = base;
        for _ in 0..40 {
            let r = rng.below(5);
            match rng.below(4) {
                0 => {
                    let s = rng.below(5);
                    let missing: Vec<Event> = views[s]
                        .events()
                        .iter()
                        .filter(|e| !views[r].contains(&e.hash))
                        .cloned()
                        .collect();
                    let mut rest = &missing[..];
                    while !rest.is_empty() {
                        let n = 1 + rng.below(rest.len());
                        views[r].merge(rest[..n].to_vec())?;
                        rest = &rest[n..];
                    }
                }
                1 => {
                    // An action signed on an old view, as a removed device could.
                    let action = any_action(&mut rng, &keys, r);
                    views[r].merge(old.events().to_vec())?;
                    views[r].merge(old.sign_actions(&keys[r], [action]))?;
                }
                _ => {
                    let action = any_action(&mut rng, &keys, r);
                    let _ = views[r].append(&keys[r], action);
                }
            }
            if rng.below(6) == 0 {
                old = views[rng.below(5)].clone();
            }
        }
        let all: Vec<Event> = views.iter().flat_map(|v| v.events().to_vec()).collect();
        for view in &mut views {
            view.merge(all.clone())?;
        }
        for view in &views[1..] {
            assert_eq!(view.events(), views[0].events(), "seed {seed}");
            assert_eq!(view.state(), views[0].state(), "seed {seed}");
        }
        let fresh = Ledger::from_events(views[0].events().to_vec())?;
        assert_eq!(fresh.state(), views[0].state(), "seed {seed}");
    }
    Ok(())
}
