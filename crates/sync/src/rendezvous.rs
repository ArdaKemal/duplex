//! Local-only translation between Quinn peers and live relay routes.
//! Only the derived verification keys and challenge proofs leave this module.
use crate::{Pin, governance::GovernanceHub};
use anyhow::{Result, anyhow};
use aws_lc_rs::agreement;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use duplex_governance::PublicKey;
use duplex_relay::{Frame, Route, auth_message};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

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

/// Independent from the signing identity. Only the public half is in the DAG.
pub(super) struct RouteKey {
    secret: agreement::PrivateKey,
    pub public: [u8; 32],
}

impl RouteKey {
    pub fn new(seed: [u8; 32]) -> Result<Self> {
        let secret = agreement::PrivateKey::from_private_key(&agreement::X25519, &seed)
            .map_err(|_| anyhow!("Invalid rendezvous secret"))?;
        let public = secret
            .compute_public_key()
            .map_err(|_| anyhow!("Invalid rendezvous key"))?
            .as_ref()
            .try_into()?;
        Ok(Self { secret, public })
    }

    fn shared(
        &self,
        remote: [u8; 32],
        me: Pin,
        peer: Pin,
        admissions: Option<[[u8; 32]; 2]>,
    ) -> Result<[u8; 32]> {
        let other = agreement::UnparsedPublicKey::new(&agreement::X25519, remote);
        agreement::agree(
            &self.secret,
            &other,
            anyhow!("Invalid peer route key"),
            |secret| {
                let mut h = blake3::Hasher::new_derive_key("duplex/relay/v3/pair");
                h.update(secret);
                let pins = [me, peer];
                let keys = [self.public, remote];
                let order = if me.as_bytes() < peer.as_bytes() {
                    [0, 1]
                } else {
                    [1, 0]
                };
                for i in order {
                    h.update(pins[i].as_bytes());
                    h.update(&keys[i]);
                    if let Some(ids) = admissions {
                        h.update(&ids[i]);
                    }
                }
                Ok(*h.finalize().as_bytes())
            },
        )
    }

    pub fn validate(&self, key: [u8; 32]) -> Result<()> {
        self.shared(key, blake3::hash(&self.public), blake3::hash(&key), None)
            .map(|_| ())
    }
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

// A peer that missed a membership change cannot know the new directory-free
// address yet. Its recovery route is private to that pair and admission, and
// disappears on revocation just like its regular route.
struct Recovery {
    pair: (Route, Route),
    first_try: Option<Instant>,
    confirmed: bool,
    recovering: bool,
}

#[derive(Default)]
pub(super) struct Routes {
    outbound: HashMap<Pin, (Route, Route)>,
    recovery: HashMap<Pin, Recovery>,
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

    pub fn outgoing(&mut self, peer: Pin) -> Option<(Route, Route)> {
        if let Some(other) = self.recovery.get_mut(&peer) {
            let start = other.first_try.get_or_insert_with(Instant::now);
            if other.recovering
                || (!other.confirmed && start.elapsed() >= Duration::from_millis(500))
            {
                return Some(other.pair);
            }
        }
        self.outbound
            .get(&peer)
            .copied()
            .or_else(|| self.replies.get(&peer).map(|dst| (self.anonymous, *dst)))
    }

    pub fn incoming(&mut self, src: Route, dst: Route) -> Option<Pin> {
        if let Some((route, id)) = self.return_path
            && route == dst
        {
            // Continue on the host session route once it answers. A one-use
            // invite can disappear while QUIC still needs ACKs for the history.
            self.outbound.insert(id, (route, src));
            return Some(id);
        }
        if dst == self.anonymous {
            let id = blake3::hash(&src);
            return (self.replies.get(&id) == Some(&src)).then_some(id);
        }
        if self.listeners.contains(&dst) {
            let id = blake3::hash(&src);
            if self.replies.len() >= 256 && !self.replies.contains_key(&id) {
                return None;
            }
            self.replies.insert(id, src);
            return Some(id);
        }
        let peer = *self.members.get(&src)?;
        if let Some(other) = self.recovery.get_mut(&peer) {
            let recovering = other.pair == (dst, src);
            if !recovering && self.outbound.get(&peer) != Some(&(dst, src)) {
                return None;
            }
            other.recovering = recovering;
            other.confirmed = true;
        }
        Some(peer)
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
            let dst = match self.outbound.get(&a.id()) {
                Some((old, dst)) if *old == src => *dst,
                _ => public(&derive(&a.secret, a.target, epoch)?),
            };
            next.outbound.insert(a.id(), (src, dst));
        }

        // Snapshot under the locks, then derive and sign outside governance.
        let (peers, mut offers, revision, active) = {
            let ledger = gov.ledger.read().unwrap();
            let state = ledger.state();
            let mut offers = Vec::new();
            if state.can_accept_device(&me) {
                for invite in state.invites.values().filter(|i| i.is_valid_at(now)) {
                    offers.push(invite.code_hash);
                    if let Some(exp) = invite.expires_at {
                        next.expire_at(exp);
                    }
                }
            }
            let mut peers = Vec::new();
            if let Some(ours) = state.admission(&pin) {
                for peer in state.active_device_pins() {
                    if peer != pin
                        && let (Some(key), Some(theirs)) =
                            (state.route_key(&peer), state.admission(&peer))
                    {
                        peers.push((peer, key, Some([ours, theirs])));
                    }
                }
                for &peer in &gov.configured {
                    if let Some(key) = state.paired_key(me, &peer) {
                        peers.push((peer, key, None));
                    }
                }
            }
            (
                peers,
                offers,
                state.membership_revision(),
                state.is_active_pin(&pin),
            )
        };
        if active {
            for (&hash, &exp) in gov.link_tokens.lock().unwrap().iter() {
                if exp >= now {
                    offers.push(hash);
                    next.expire_at(exp);
                }
            }
        }
        for (peer, key, admissions) in peers {
            let Ok(shared) = gov.route_key.shared(key, pin, peer, admissions) else {
                continue;
            };
            let shared = if admissions.is_some() {
                let src = publish(derive(&shared, pin, epoch)?);
                let dst = public(&derive(&shared, peer, epoch)?);
                next.members.insert(dst, peer);
                next.recovery.insert(
                    peer,
                    Recovery {
                        pair: (src, dst),
                        first_try: None,
                        confirmed: false,
                        recovering: false,
                    },
                );
                *blake3::keyed_hash(&shared, &revision).as_bytes()
            } else {
                shared
            };
            let src = publish(derive(&shared, pin, epoch)?);
            let dst = public(&derive(&shared, peer, epoch)?);
            next.members.insert(dst, peer);
            next.outbound.insert(peer, (src, dst));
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
    fn established_join_survives_withdrawing_an_invite() {
        let mut caller = Routes::default();
        let mut host = Routes::default();
        let (request, offer) = ([1; 32], [2; 32]);
        let local = blake3::hash(&offer);
        host.anonymous = [3; 32];
        host.listeners.insert(offer);
        caller.return_path = Some((request, local));
        let id = host.incoming(request, offer).unwrap();
        let (src, dst) = host.outgoing(id).unwrap();
        assert_eq!(caller.incoming(src, dst), Some(local));
        host.listeners.clear();
        let (src, dst) = caller.outgoing(local).unwrap();
        assert_eq!(host.incoming(src, dst), Some(id));
        assert!(host.incoming([4; 32], offer).is_none());
        assert!(host.incoming([4; 32], host.anonymous).is_none());
    }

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
        let ka = RouteKey::new(random_seed()?)?;
        let kb = RouteKey::new(random_seed()?)?;
        ledger.append(
            &alice,
            Action::BindRoute {
                device: alice.public_key(),
                key: ka.public,
            },
        )?;
        ledger.append(
            &bob,
            Action::BindRoute {
                device: bob.public_key(),
                key: kb.public,
            },
        )?;
        let other = GovernanceHub::new(ledger.clone(), vec![], bob.public_key(), kb, vec![]);
        let gov = GovernanceHub::new(ledger, vec![bob.pin()], alice.public_key(), ka, vec![]);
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
            b.refresh(&other, bob.public_key(), None, &[3; 32], &[4; 32], time)?;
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
        let previous = a.outgoing(bob.pin()).unwrap();
        let (carol, _) = Signer::generate()?;
        gov.ledger.write().unwrap().append(
            &alice,
            Action::LinkDevice {
                user: duplex_governance::UserId(alice.public_key()),
                device: carol.public_key(),
                device_name: "Other".into(),
            },
        )?;
        a.refresh(&gov, alice.public_key(), None, &[1; 32], &[2; 32], now)?;
        b.refresh(&other, bob.public_key(), None, &[3; 32], &[4; 32], now)?;
        assert_ne!(a.outgoing(bob.pin()).unwrap(), previous);
        assert!(a.incoming(previous.1, previous.0).is_none());
        let recovery = b.recovery[&alice.pin()].pair;
        assert_eq!(a.incoming(recovery.0, recovery.1), Some(bob.pin()));
        assert_eq!(a.outgoing(bob.pin()), Some((recovery.1, recovery.0)));
        gov.ledger.write().unwrap().append(
            &alice,
            Action::RemoveMember {
                user: duplex_governance::UserId(bob.public_key()),
            },
        )?;
        a.refresh(&gov, alice.public_key(), None, &[1; 32], &[2; 32], now)?;
        assert!(!gov.is_trusted(&bob.pin()) && !gov.can_bootstrap(&bob.pin()));
        assert!(a.incoming(recovery.0, recovery.1).is_none());
        assert!(a.outgoing(bob.pin()).is_none());
        Ok(())
    }
}
