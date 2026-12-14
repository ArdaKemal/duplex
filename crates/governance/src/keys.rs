use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use duplex_core::{PeerId, Uuid};
use serde::{Deserialize, Serialize};
use std::fmt;

/// RFC 8410 SubjectPublicKeyInfo prefix for a 32-byte Ed25519 public key.
pub const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Raw 32-byte Ed25519 public key identifying a Duplex peer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PublicKey(pub [u8; 32]);

impl PublicKey {
    /// Parses a 44-byte RFC 8410 Ed25519 SPKI into a raw public key.
    pub fn from_spki(spki: &[u8]) -> Result<Self, crate::Error> {
        if spki.len() != 44 || spki[..12] != ED25519_SPKI_PREFIX {
            return Err(crate::Error::InvalidKey);
        }
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&spki[12..]);
        Ok(Self(raw))
    }

    /// Reconstructs the 44-byte RFC 8410 Ed25519 SPKI used by TLS raw public keys.
    pub fn spki(&self) -> [u8; 44] {
        let mut out = [0u8; 44];
        out[..12].copy_from_slice(&ED25519_SPKI_PREFIX);
        out[12..].copy_from_slice(&self.0);
        out
    }

    /// BLAKE3 fingerprint of the SPKI (identical to `duplex_sync::Identity::fingerprint`).
    pub fn pin(&self) -> blake3::Hash {
        blake3::hash(&self.spki())
    }

    /// Deterministic `PeerId` derived from the first 16 bytes of `pin()`.
    pub fn peer_id(&self) -> PeerId {
        let pin = self.pin();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&pin.as_bytes()[..16]);
        PeerId(Uuid::from_bytes(bytes))
    }

    /// Short human-readable key prefix (8 hex characters of the pin).
    pub fn short_id(&self) -> String {
        let hex = self.pin().to_hex();
        hex.as_str()[..8].to_owned()
    }

    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.0 {
            use fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    pub fn from_hex(hex: &str) -> Result<Self, crate::Error> {
        let hex = hex.trim();
        if hex.len() != 64 {
            return Err(crate::Error::InvalidKey);
        }
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                .map_err(|_| crate::Error::InvalidKey)?;
        }
        Ok(Self(out))
    }

    /// Verifies an Ed25519 signature over `message`.
    pub fn verify(&self, message: &[u8], sig: &[u8]) -> Result<(), crate::Error> {
        if sig.len() != 64 {
            return Err(crate::Error::InvalidSignature);
        }
        UnparsedPublicKey::new(&signature::ED25519, &self.0)
            .verify(message, sig)
            .map_err(|_| crate::Error::InvalidSignature)
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.short_id())
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Ed25519 signing identity loaded from the same PKCS#8 file used by `duplex-sync`.
pub struct Signer {
    pair: Ed25519KeyPair,
    public: PublicKey,
}

impl Signer {
    pub fn from_pkcs8(der: &[u8]) -> Result<Self, crate::Error> {
        let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(der)
            .map_err(|_| crate::Error::InvalidKey)?;
        let mut raw = [0u8; 32];
        let pub_bytes = pair.public_key().as_ref();
        if pub_bytes.len() != 32 {
            return Err(crate::Error::InvalidKey);
        }
        raw.copy_from_slice(pub_bytes);
        Ok(Self {
            pair,
            public: PublicKey(raw),
        })
    }

    pub fn generate() -> Result<(Self, Vec<u8>), crate::Error> {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
            .map_err(|_| crate::Error::InvalidKey)?;
        let bytes = pkcs8.as_ref().to_vec();
        let signer = Self::from_pkcs8(&bytes)?;
        Ok((signer, bytes))
    }

    pub fn public_key(&self) -> PublicKey {
        self.public
    }

    pub fn pin(&self) -> blake3::Hash {
        self.public.pin()
    }

    pub fn peer_id(&self) -> PeerId {
        self.public.peer_id()
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.pair.sign(message).as_ref().to_vec()
    }
}

/// Stable workspace account identity (independent of individual device keys).
/// Derived initially from the user's first device key, and remains constant even
/// as additional devices are linked or old devices are revoked.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UserId(pub PublicKey);

impl UserId {
    pub fn short_id(&self) -> String {
        self.0.short_id()
    }

    pub fn pin(&self) -> blake3::Hash {
        self.0.pin()
    }

    pub fn peer_id(&self) -> PeerId {
        self.0.peer_id()
    }
}

impl fmt::Debug for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UserId({})", self.short_id())
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_hex())
    }
}

/// Computes a `PeerId` from a 32-byte BLAKE3 pin (matching `duplex-sync`).
pub fn peer_id_from_pin(pin: &blake3::Hash) -> PeerId {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&pin.as_bytes()[..16]);
    PeerId(Uuid::from_bytes(bytes))
}
