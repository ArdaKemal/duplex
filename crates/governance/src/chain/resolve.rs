//! Deterministic resolution of governance history.
//!
//! Devices must reach the same membership from the same events in any
//! delivery order. Two rules keep that true under concurrency:
//!
//! - An event that its author was not allowed to make stays in history
//!   without effect, so it never blocks the events after it.
//! - A revocation voids the revoked authority's events that it did not see,
//!   wherever they sort. An action that races its author's removal or
//!   downgrade never takes effect, and a stale view cannot act after removal.

use super::{Action, Event, PublicKey, Result, UserId, WorkspaceState, apply_action, genesis};
use std::collections::HashMap;

/// Authority that a revocation withdraws.
#[derive(Clone, Copy)]
enum Revoked {
    /// Every action of one device.
    Device(PublicKey),
    /// Every action of a member's devices.
    Member(UserId),
    /// A member's admissions and invites.
    Approval(UserId),
}

impl Revoked {
    fn of(action: &Action) -> Option<Self> {
        match action {
            Action::RevokeDevice { device, .. } => Some(Self::Device(*device)),
            Action::RemoveMember { user } => Some(Self::Member(*user)),
            Action::SetPermissions { user, permissions } if !permissions.accept_users => {
                Some(Self::Approval(*user))
            }
            _ => None,
        }
    }

    fn matches(self, event: &Event, member: Option<UserId>) -> bool {
        match self {
            Self::Device(device) => event.actor == device,
            Self::Member(user) => member == Some(user),
            Self::Approval(user) => {
                member == Some(user)
                    && matches!(
                        event.action,
                        Action::AcceptMember { .. }
                            | Action::AcceptReplicant { .. }
                            | Action::PublishInvite { .. }
                            | Action::RevokeInvite { .. }
                    )
            }
        }
    }
}

/// Resolves verified events given in canonical order, Genesis first.
pub(super) fn resolve(
    events: &[Event],
    by_hash: &HashMap<[u8; 32], usize>,
) -> Result<WorkspaceState> {
    let start = genesis(&events[0])?;
    let mut voided = vec![false; events.len()];
    let mut members = vec![None; events.len()];
    let mut revocations = Vec::new();
    for _ in 0..=events.len() {
        let mut state = start.clone();
        members.fill(None);
        revocations.clear();
        for (i, event) in events.iter().enumerate().skip(1) {
            members[i] = state.by_device.get(&event.actor).copied();
            if !voided[i] && apply_action(&mut state, event).is_ok() {
                revocations.extend(Revoked::of(&event.action).map(|r| (i, r)));
            }
        }
        let next = compute_voided(events, by_hash, &members, &revocations);
        if next == voided {
            return Ok(state);
        }
        voided = next;
    }
    unreachable!("governance resolution must converge within event count")
}

/// Marks events of a revoked authority that are concurrent with the revocation.
fn compute_voided(
    events: &[Event],
    by_hash: &HashMap<[u8; 32], usize>,
    members: &[Option<UserId>],
    revocations: &[(usize, Revoked)],
) -> Vec<bool> {
    let mut voided = vec![false; events.len()];
    for &(at, revoked) in revocations {
        let related = lineage(events, by_hash, at);
        for i in 1..events.len() {
            if !related[i] && revoked.matches(&events[i], members[i]) {
                voided[i] = true;
            }
        }
    }
    voided
}

/// Marks `at` and every event it descends from or that descends from it.
fn lineage(events: &[Event], by_hash: &HashMap<[u8; 32], usize>, at: usize) -> Vec<bool> {
    let mut related = vec![false; events.len()];
    related[at] = true;
    // Parents precede their children, so one forward pass finds all descendants.
    for i in at + 1..events.len() {
        related[i] = events[i].parents.iter().any(|p| related[by_hash[p]]);
    }
    let mut stack = vec![at];
    while let Some(i) = stack.pop() {
        for parent in &events[i].parents {
            let j = by_hash[parent];
            if !related[j] {
                related[j] = true;
                stack.push(j);
            }
        }
    }
    related
}
