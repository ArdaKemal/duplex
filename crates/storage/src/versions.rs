//! Tells which version of a file replaces which, whatever order they arrive in.

use duplex_core::{PeerId, Uuid};
use duplex_files::Hash;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How far someone followed each peer's changes to a file. Peers count with their journal
/// revision, so no number is ever used twice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clock(BTreeMap<Uuid, u64>);

impl Clock {
    pub fn includes(&self, other: &Self) -> bool {
        !other.0.is_empty() && other.0.iter().all(|(id, n)| self.get(PeerId(*id)) >= *n)
    }

    pub fn new(peer: PeerId, count: u64) -> Self {
        Self(BTreeMap::from([(peer.0, count)]))
    }

    pub fn get(&self, peer: PeerId) -> u64 {
        self.0.get(&peer.0).copied().unwrap_or_default()
    }

    pub fn rename_peer(&mut self, from: PeerId, to: PeerId) {
        if let Some(count) = self.0.remove(&from.0) {
            self.merge(&Self::new(to, count));
        }
    }

    pub fn merge(&mut self, other: &Self) {
        for (peer, count) in &other.0 {
            let known = self.0.entry(*peer).or_default();
            *known = (*known).max(*count);
        }
    }

    /// Adds a change of `peer` that comes after everything known so far.
    pub fn advance(&mut self, peer: PeerId, revision: u64) {
        let next = revision.max(self.get(peer) + 1);
        self.0.insert(peer.0, next);
    }
}

mod hex {
    use super::Hash;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(hash: &Hash, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hash.to_hex())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Hash, D::Error> {
        Hash::from_hex(String::deserialize(d)?).map_err(D::Error::custom)
    }
}

/// The change that made a version, and who can send its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Maker {
    count: u64,
    source: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Version {
    #[serde(with = "hex")]
    pub hash: Hash,
    pub size: u64,
    pub modified: i64,
    /// More than one if peers wrote the same content.
    makers: BTreeMap<Uuid, Maker>,
    /// Everything that was taken into account, including those changes.
    pub clock: Clock,
}

impl Version {
    /// `clock` ends with the change of `by` that made this version, unless `change` follows.
    pub fn new(hash: Hash, size: u64, modified: i64, by: PeerId, clock: Clock) -> Self {
        let mut version = Self {
            hash,
            size,
            modified,
            makers: BTreeMap::new(),
            clock,
        };
        version.set_maker(by, by.0);
        version
    }

    fn set_maker(&mut self, by: PeerId, source: Uuid) {
        let count = self.clock.get(by);
        self.makers = BTreeMap::from([(by.0, Maker { count, source })]);
    }

    /// Whoever can send the content.
    pub fn source(&self) -> Uuid {
        let maker = self.makers.values().next();
        maker.map(|maker| maker.source).unwrap_or_default()
    }

    pub fn with_source(mut self, source: Uuid) -> Self {
        for maker in self.makers.values_mut() {
            maker.source = source;
        }
        self
    }

    /// Makes this the result of a change that comes after everything in its clock.
    pub fn change(&mut self, by: PeerId, revision: u64) {
        let source = self.source();
        self.clock.advance(by, revision);
        self.set_maker(by, source);
    }

    pub fn is_from(&self, peer: PeerId) -> bool {
        self.makers.contains_key(&peer.0)
    }

    /// Leaves out the changes that `clock` knows of. Returns whether any are left.
    fn outlives(&mut self, clock: &Clock) -> bool {
        self.makers
            .retain(|peer, maker| clock.get(PeerId(*peer)) < maker.count);
        !self.makers.is_empty()
    }
}

/// What is left of a file after leaving out every version that someone replaced or deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Heads {
    /// The one to show comes first. Any others were written without knowing of it, so someone
    /// has to choose. Empty for a deleted file.
    open: Vec<Version>,
    /// Everything that deletions have taken into account.
    gone: Clock,
    /// Changes that were turned down here. They stay known, because their authors have not
    /// agreed yet, but nobody is asked about them again.
    dismissed: Clock,
    /// The part of `gone` that nobody is meant to keep a copy of.
    #[serde(default)]
    removed: Clock,
}

impl Heads {
    pub fn current(&self) -> Option<&Version> {
        self.open.first()
    }

    /// The version that competes with the one `me` wrote.
    pub fn rival(&self, me: PeerId) -> Option<&Version> {
        let dismissed = |version: &&Version| {
            let mut makers = version.makers.iter();
            makers.all(|(peer, maker)| self.dismissed.get(PeerId(*peer)) >= maker.count)
        };
        self.open
            .iter()
            .skip(1)
            .find(|version| !dismissed(version))
            .filter(|_| self.open.iter().any(|version| version.is_from(me)))
    }

    pub fn gone(&self) -> &Clock {
        &self.gone
    }

    /// Everything that led to the current state, short of the versions competing with it.
    pub fn clock(&self) -> Clock {
        let mut clock = self.gone.clone();
        if let Some(current) = self.current() {
            clock.merge(&current.clock);
        }
        clock
    }

    /// Whether that change of `by` has been heard of before, maybe by way of a later one.
    fn knows(&self, by: PeerId, count: u64) -> bool {
        self.gone.get(by) >= count || self.open.iter().any(|v| v.clock.get(by) >= count)
    }

    /// Takes a version into account. Returns false if that changes nothing.
    pub fn write(&mut self, new: Version, me: PeerId) -> bool {
        let mut changes = new.makers.iter();
        if changes.any(|(by, maker)| self.knows(PeerId(*by), maker.count)) {
            return false;
        }
        self.open.retain_mut(|v| v.outlives(&new.clock));
        match self.open.iter_mut().find(|v| v.hash == new.hash) {
            // They wrote the same, so there is nothing to choose.
            Some(same) => {
                same.makers.extend(new.makers);
                same.clock.merge(&new.clock);
            }
            None => self.open.push(new),
        }
        // Everyone without a version of their own shows the same one.
        self.open
            .sort_by_key(|v| std::cmp::Reverse((v.is_from(me), v.modified, *v.hash.as_bytes())));
        true
    }

    /// Whether any of the versions left was known of at that point.
    pub fn concerned_by(&self, clock: &Clock) -> bool {
        let mut makers = self.open.iter().flat_map(|version| &version.makers);
        makers.any(|(peer, maker)| clock.get(PeerId(*peer)) >= maker.count)
    }

    /// Takes a deletion by `by` into account. It only concerns the versions that it knew of.
    pub fn delete(&mut self, by: PeerId, clock: &Clock) -> bool {
        if self.knows(by, clock.get(by)) {
            return false;
        }
        self.open.retain_mut(|v| v.outlives(clock));
        self.gone.merge(clock);
        true
    }

    /// Notes that a deletion was meant for every disk.
    pub fn remove(&mut self, clock: &Clock) {
        self.removed.merge(clock);
    }

    /// Whether a copy of the version that `clock` belongs to has to go. A copy of an unknown
    /// version never does.
    pub fn removes(&self, clock: &Clock) -> bool {
        self.open.is_empty() && self.removed.includes(clock)
    }

    /// Settles for the current version, until someone comes up with yet another one.
    pub fn dismiss_rivals(&mut self) {
        for version in self.open.iter().skip(1) {
            for (peer, maker) in &version.makers {
                self.dismissed
                    .merge(&Clock::new(PeerId(*peer), maker.count));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: PeerId = PeerId(Uuid::from_u128(1));
    const B: PeerId = PeerId(Uuid::from_u128(2));
    const C: PeerId = PeerId(Uuid::from_u128(3));

    fn clock(counts: &[(PeerId, u64)]) -> Clock {
        Clock(counts.iter().map(|(peer, n)| (peer.0, *n)).collect())
    }

    enum Change {
        Write(&'static str, PeerId, Clock),
        Delete(PeerId, Clock),
    }
    use Change::*;

    /// What `me` is left with after hearing of the changes in every possible order.
    fn outcome(me: PeerId, changes: &[Change]) -> Vec<String> {
        fn visit(me: PeerId, left: &mut Vec<&Change>, heads: &Heads, seen: &mut Vec<Heads>) {
            if left.is_empty() {
                seen.push(heads.clone());
            }
            for i in 0..left.len() {
                let change = left.remove(i);
                let mut heads = heads.clone();
                match change {
                    Write(text, by, clock) => {
                        let hash = duplex_files::hash_bytes(text.as_bytes());
                        heads.write(Version::new(hash, 1, 0, *by, clock.clone()), me)
                    }
                    Delete(by, clock) => heads.delete(*by, clock),
                };
                visit(me, left, &heads, seen);
                left.insert(i, change);
            }
        }
        let mut seen = Vec::new();
        visit(
            me,
            &mut changes.iter().collect(),
            &Heads::default(),
            &mut seen,
        );
        let texts = |heads: &Heads| -> Vec<String> {
            heads
                .open
                .iter()
                .map(|v| v.hash.to_hex()[..8].to_owned())
                .collect()
        };
        for heads in &seen {
            assert_eq!(texts(heads), texts(&seen[0]), "depends on the order");
        }
        texts(&seen[0])
    }

    fn short(text: &str) -> String {
        duplex_files::hash_bytes(text.as_bytes()).to_hex()[..8].to_owned()
    }

    #[test]
    fn building_on_a_version_replaces_it() {
        let changes = [
            Write("one", A, clock(&[(A, 1)])),
            Write("two", B, clock(&[(A, 1), (B, 1)])),
            Write("three", C, clock(&[(A, 1), (B, 1), (C, 1)])),
        ];
        assert_eq!(outcome(A, &changes), [short("three")]);
        assert_eq!(outcome(C, &changes[..2]), [short("two")]);
    }

    #[test]
    fn competing_versions_stay_until_one_knows_of_both() {
        let mut changes = vec![
            Write("a", A, clock(&[(C, 1), (A, 1)])),
            Write("b", B, clock(&[(C, 1), (B, 1)])),
        ];
        assert_eq!(outcome(A, &changes), [short("a"), short("b")]);
        assert_eq!(outcome(B, &changes), [short("b"), short("a")]);
        assert_eq!(outcome(C, &changes).len(), 2);
        changes.push(Write("a", B, clock(&[(C, 1), (A, 1), (B, 2)])));
        for me in [A, B, C] {
            assert_eq!(outcome(me, &changes), [short("a")]);
        }
    }

    #[test]
    fn writing_the_same_is_no_reason_to_choose() {
        let mut changes = vec![
            Write("same", A, clock(&[(A, 1)])),
            Write("same", B, clock(&[(B, 1)])),
        ];
        assert_eq!(outcome(A, &changes), [short("same")]);
        // Whoever has heard of the other can go on from there for both of them.
        changes.push(Write("more", A, clock(&[(A, 2), (B, 1)])));
        assert_eq!(outcome(B, &changes), [short("more")]);
        // Otherwise it is only their own that changed.
        changes[2] = Write("more", A, clock(&[(A, 2)]));
        assert_eq!(outcome(B, &changes), [short("same"), short("more")]);
        assert_eq!(outcome(A, &changes), [short("more"), short("same")]);
    }

    #[test]
    fn deleting_takes_nothing_it_did_not_know_of() {
        let changes = [
            Write("one", A, clock(&[(A, 1)])),
            Delete(A, clock(&[(A, 2)])),
            Write("two", B, clock(&[(A, 1), (B, 1)])),
        ];
        assert_eq!(outcome(C, &changes[..2]), [""; 0]);
        assert_eq!(outcome(C, &changes), [short("two")]);
        // Giving up one side of a conflict leaves the other.
        let changes = [
            Write("mine", A, clock(&[(A, 1)])),
            Write("theirs", B, clock(&[(B, 1)])),
            Delete(A, clock(&[(A, 2)])),
        ];
        assert_eq!(outcome(A, &changes), [short("theirs")]);
        // An unrelated deletion does not protect what outlived it from a later one.
        let changes = [
            Write("old", B, clock(&[(B, 1)])),
            Delete(B, clock(&[(B, 2)])),
            Write("new", A, clock(&[(A, 1)])),
            Delete(A, clock(&[(A, 2)])),
        ];
        assert_eq!(outcome(C, &changes), [""; 0]);
    }
}
