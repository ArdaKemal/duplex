//! Local-only translation between Quinn peers and live relay routes.
//! Only the derived verification keys and challenge proofs leave this module.
use crate::{Pin, governance::GovernanceHub};
use anyhow::{Result, anyhow};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use duplex_governance::PublicKey;
use duplex_relay::{Frame, Route, auth_message};
use std::collections::{HashMap, HashSet};

pub(super) const PERIOD: i64 = 900;

pub(super) fn random_seed() -> Result<[u8; 32]> {
    let mut seed = [0; 32];
    aws_lc_rs::rand::fill(&mut seed).map_err(|_| anyhow!("Relay RNG failed"))?;
    Ok(seed)
}

fn pair(seed: &[u8; 32]) -> Result<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| anyhow!("Invalid route key"))
}

fn public(pair: &Ed25519KeyPair) -> Route {
    pair.public_key().as_ref().try_into().unwrap()
}

fn derive(secret: &[u8; 32], pin: Pin, epoch: i64) -> Result<Ed25519KeyPair> {
    let mut h = blake3::Hasher::new_keyed(secret);
    h.update(b"duplex/relay/v2/route");
    h.update(pin.as_bytes());
    h.update(&epoch.to_be_bytes());
    pair(h.finalize().as_bytes())
}

// Manual pairings share no ledger. This masks fingerprints on the wire,
// but someone with both public pins can reconstruct these legacy routes.
fn manual(a: Pin, b: Pin) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key("duplex/relay/v2/manual");
    let (a, b) = if a.as_bytes() < b.as_bytes() {
        (a, b)
    } else {
        (b, a)
    };
    h.update(a.as_bytes());
    h.update(b.as_bytes());
    *h.finalize().as_bytes()
}

#[derive(Clone, Copy)]
pub(super) struct Attempt {
    pub secret: [u8; 32],
    pub target: Pin,
    pub seed: [u8; 32],
}

impl Attempt {
    pub fn id(&self) -> Pin {
        blake3::hash(&self.seed)
    }
}

#[derive(Default)]
pub(super) struct Routes {
    outbound: HashMap<Pin, (Route, Route)>,
    members: HashMap<Route, Pin>,
    listeners: HashSet<Route>,
    return_path: Option<(Route, Pin)>,
    anonymous: Route,
    replies: HashMap<Pin, Route>,
    pub expires: Option<i64>,
}

impl Routes {
    fn expire_at(&mut self, expiry: i64) {
        self.expires = Some(self.expires.map_or(expiry, |current| current.min(expiry)));
    }

    pub fn outgoing(&self, peer: Pin) -> Option<(Route, Route)> {
        self.outbound
            .get(&peer)
            .copied()
            .or_else(|| self.replies.get(&peer).map(|dst| (self.anonymous, *dst)))
    }

    pub fn incoming(&mut self, src: Route, dst: Route) -> Option<Pin> {
        if let Some((route, id)) = self.return_path
            && route == dst
        {
            return Some(id);
        }
        if self.listeners.contains(&dst) {
            let id = blake3::hash(&src);
            if self.replies.len() >= 256 && !self.replies.contains_key(&id) {
                return None;
            }
            self.replies.insert(id, src);
            return Some(id);
        }
        self.members.get(&src).copied()
    }

    pub fn refresh(
        &mut self,
        gov: &GovernanceHub,
        me: PublicKey,
        attempt: Option<Attempt>,
        challenge: &[u8; 32],
        session: &[u8; 32],
        now: i64,
    ) -> Result<Frame> {
        let epoch = now.div_euclid(PERIOD);
        let mut next = Routes::default();
        let mut proofs = Vec::new();
        let msg = auth_message(challenge);
        let mut publish = |key: Ed25519KeyPair| {
            let route = public(&key);
            proofs.push((route, key.sign(&msg).as_ref().try_into().unwrap()));
            route
        };
        let pin = me.pin();
        next.anonymous = publish(derive(session, pin, epoch)?);
        if let Some(a) = attempt {
            let src = publish(derive(&a.seed, a.target, epoch)?);
            next.return_path = Some((src, a.id()));
            next.outbound
                .insert(a.id(), (src, public(&derive(&a.secret, a.target, epoch)?)));
        }

        // Snapshot under the locks, then derive and sign outside governance.
        let (secret, peers, mut offers) = {
            let ledger = gov.ledger.read().unwrap();
            let state = ledger.state();
            let secret =
                blake3::derive_key("duplex/relay/v2/membership", &ledger.events()[0].signature);
            let mut offers = Vec::new();
            if state.can_accept_device(&me) {
                for invite in state.invites.values().filter(|i| i.is_valid_at(now)) {
                    offers.push(invite.code_hash);
                    if let Some(exp) = invite.expires_at {
                        next.expire_at(exp);
                    }
                }
            }
            let peers = if state.is_active_pin(&pin) {
                state.active_device_pins()
            } else {
                Vec::new()
            };
            (secret, peers, offers)
        };
        for (&hash, &exp) in gov.link_tokens.lock().unwrap().iter() {
            if exp >= now {
                offers.push(hash);
                next.expire_at(exp);
            }
        }
        let manual_peers = gov.legacy_trusted.read().unwrap().clone();
        let src = publish(derive(&secret, pin, epoch)?);
        for &peer in &peers {
            if peer == pin {
                continue;
            }
            let dst = public(&derive(&secret, peer, epoch)?);
            next.members.insert(dst, peer);
            next.outbound.insert(peer, (src, dst));
        }
        for peer in manual_peers {
            let shared = manual(pin, peer);
            let src = publish(derive(&shared, pin, epoch)?);
            let dst = public(&derive(&shared, peer, epoch)?);
            next.members.insert(dst, peer);
            next.outbound.entry(peer).or_insert((src, dst));
        }
        for offer in offers {
            next.listeners.insert(publish(derive(&offer, pin, epoch)?));
        }
        next.replies = std::mem::take(&mut self.replies);
        *self = next;
        Ok(Frame::Register(proofs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duplex_core::Uuid;
    use duplex_governance::{Action, Approval, InviteCode, Ledger, Signer, unix_now};

    #[test]
    fn registration_is_opaque_and_routes_rotate_together() -> Result<()> {
        let (alice, _) = Signer::generate()?;
        let (bob, _) = Signer::generate()?;
        let ws = Uuid::new_v4();
        let mut ledger = Ledger::create_genesis(&alice, ws, "Test", "Alice", "Laptop")?;
        let invite = InviteCode::generate(ws, alice.pin(), alice.pin(), "localhost")?;
        let now = unix_now();
        ledger.append(
            &alice,
            Action::PublishInvite {
                invite_id: invite.invite_id(),
                code_hash: invite.code_hash(),
                expires_at: Some(now + 3600),
                max_uses: Some(2),
            },
        )?;
        ledger.append(
            &alice,
            Action::AcceptMember {
                member: bob.public_key(),
                display_name: "Bob".into(),
                device_name: "Desktop".into(),
                invite_id: invite.invite_id(),
                approval: Approval::Direct,
            },
        )?;
        let gov = GovernanceHub::new(ledger, vec![], vec![]);
        let mut a = Routes::default();
        let mut b = Routes::default();
        let mut previous = HashSet::new();
        for time in [now, now + PERIOD] {
            let frame = a.refresh(&gov, alice.public_key(), None, &[1; 32], &[2; 32], time)?;
            let mut wire = Vec::new();
            duplex_relay::protocol::encode_frame(&frame, &mut wire)?;
            for needle in [
                ws.as_bytes().as_slice(),
                &alice.public_key().0,
                alice.pin().as_bytes(),
                bob.pin().as_bytes(),
                &invite.token,
                &invite.code_hash(),
            ] {
                assert!(!wire.windows(needle.len()).any(|w| w == needle));
            }
            let Frame::Register(keys) = frame else {
                panic!()
            };
            for (route, _) in keys {
                assert!(previous.insert(route));
            }
            b.refresh(&gov, bob.public_key(), None, &[3; 32], &[4; 32], time)?;
            let (src, dst) = a.outgoing(bob.pin()).unwrap();
            assert_eq!(b.incoming(src, dst), Some(alice.pin()));
            assert_eq!(b.outgoing(alice.pin()), Some((dst, src)));
            let offer = public(&derive(&invite.code_hash(), alice.pin(), time / PERIOD)?);
            assert!(a.listeners.contains(&offer));
            assert!(b.listeners.is_empty());
            let mut wrong = invite.clone();
            wrong.token[0] ^= 1;
            assert!(!a.listeners.contains(&public(&derive(
                &wrong.code_hash(),
                alice.pin(),
                time / PERIOD
            )?)));
        }
        a.refresh(
            &gov,
            alice.public_key(),
            None,
            &[1; 32],
            &[2; 32],
            now + 3601,
        )?;
        assert!(a.listeners.is_empty());
        gov.ledger.write().unwrap().append(
            &alice,
            Action::RevokeInvite {
                invite_id: invite.invite_id(),
            },
        )?;
        a.refresh(&gov, alice.public_key(), None, &[1; 32], &[2; 32], now)?;
        assert!(a.listeners.is_empty());
        Ok(())
    }
}
