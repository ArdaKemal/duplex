use crate::{Error, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use duplex_core::Uuid;
use qrcode::{Color, EcLevel, QrCode};

const INVITE_VERSION: u8 = 1;
pub const MAX_FALLBACKS: usize = 32;
const MAX_RELAY_LEN: usize = 200;
const FLAG_FALLBACKS: u8 = 0x02;
const FLAG_SAME_INVITER: u8 = 0x01;
const INVITE_HASH_DOMAIN: &[u8] = b"duplex-invite-v1";
const INVITE_ID_DOMAIN: &[u8] = b"duplex-invite-id-v1";
pub const LINK_PREFIX: &str = "duplex://join/";
pub const CODE_PREFIX: &str = "DUPLEX-";

/// High-entropy, link- and QR-friendly workspace invite.
///
/// The 128-bit `token` prevents brute-forcing / DDoS spam of join requests,
/// while not acting as an authentication secret on its own: an Owner or
/// delegated approver must still explicitly accept the joining user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteCode {
    pub workspace_id: Uuid,
    pub owner_pin: blake3::Hash,
    pub inviter_pin: blake3::Hash,
    pub token: [u8; 16],
    pub relay: String,
    pub fallbacks: Vec<blake3::Hash>,
}

impl InviteCode {
    pub fn generate(
        workspace_id: Uuid,
        owner_pin: blake3::Hash,
        inviter_pin: blake3::Hash,
        relay: impl Into<String>,
    ) -> Result<Self> {
        let relay = relay.into().trim().to_owned();
        if relay.is_empty() || relay.len() > MAX_RELAY_LEN {
            return Err(Error::InvalidInvite);
        }
        let mut token = [0u8; 16];
        aws_lc_rs::rand::fill(&mut token).map_err(|_| Error::InvalidInvite)?;
        Ok(Self {
            workspace_id,
            owner_pin,
            inviter_pin,
            token,
            relay,
            fallbacks: Vec::new(),
        })
    }

    pub fn invite_id(&self) -> [u8; 16] {
        derive_invite_id(&self.token)
    }

    pub fn code_hash(&self) -> [u8; 32] {
        hash_invite_token(&self.token)
    }

    /// Compact binary encoding (~70-100 bytes), suitable for URLs and QR codes.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let relay_bytes = self.relay.as_bytes();
        if relay_bytes.is_empty() || relay_bytes.len() > MAX_RELAY_LEN {
            return Err(Error::InvalidInvite);
        }
        let same = self.owner_pin == self.inviter_pin;
        if self.fallbacks.len() > MAX_FALLBACKS {
            return Err(Error::InvalidInvite);
        }
        let mut flags = if same { FLAG_SAME_INVITER } else { 0 };
        if !self.fallbacks.is_empty() {
            flags |= FLAG_FALLBACKS;
        }
        let cap = 2 + 16 + 16 + 32 + if same { 0 } else { 32 } + 1 + relay_bytes.len();
        let mut buf = Vec::with_capacity(cap);
        buf.push(INVITE_VERSION);
        buf.push(flags);
        buf.extend_from_slice(self.workspace_id.as_bytes());
        buf.extend_from_slice(&self.token);
        buf.extend_from_slice(self.owner_pin.as_bytes());
        if !same {
            buf.extend_from_slice(self.inviter_pin.as_bytes());
        }
        if !self.fallbacks.is_empty() {
            buf.push(self.fallbacks.len() as u8);
            for pin in &self.fallbacks {
                buf.extend_from_slice(pin.as_bytes());
            }
        }
        buf.push(relay_bytes.len() as u8);
        buf.extend_from_slice(relay_bytes);
        Ok(buf)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 2 + 16 + 16 + 32 + 1 {
            return Err(Error::InvalidInvite);
        }
        if bytes[0] != INVITE_VERSION {
            return Err(Error::InvalidInvite);
        }
        let flags = bytes[1];
        if flags & !(FLAG_SAME_INVITER | FLAG_FALLBACKS) != 0 {
            return Err(Error::InvalidInvite);
        }
        let same = (flags & FLAG_SAME_INVITER) != 0;
        let mut cursor = 2;

        let mut ws = [0u8; 16];
        ws.copy_from_slice(&bytes[cursor..cursor + 16]);
        cursor += 16;

        let mut token = [0u8; 16];
        token.copy_from_slice(&bytes[cursor..cursor + 16]);
        cursor += 16;

        let mut owner_bytes = [0u8; 32];
        owner_bytes.copy_from_slice(&bytes[cursor..cursor + 32]);
        let owner_pin = blake3::Hash::from_bytes(owner_bytes);
        cursor += 32;

        let inviter_pin = if same {
            owner_pin
        } else {
            if bytes.len() < cursor + 32 + 1 {
                return Err(Error::InvalidInvite);
            }
            let mut inv_bytes = [0u8; 32];
            inv_bytes.copy_from_slice(&bytes[cursor..cursor + 32]);
            cursor += 32;
            blake3::Hash::from_bytes(inv_bytes)
        };

        if bytes.len() <= cursor {
            return Err(Error::InvalidInvite);
        }
        let mut fallbacks = Vec::new();
        if flags & FLAG_FALLBACKS != 0 {
            let count = bytes[cursor] as usize;
            cursor += 1;
            if !(1..=MAX_FALLBACKS).contains(&count) || bytes.len() <= cursor + count * 32 {
                return Err(Error::InvalidInvite);
            }
            for chunk in bytes[cursor..cursor + count * 32].chunks_exact(32) {
                fallbacks.push(blake3::Hash::from_bytes(chunk.try_into().unwrap()));
            }
            cursor += count * 32;
        }
        let relay_len = bytes[cursor] as usize;
        cursor += 1;
        if relay_len == 0 || relay_len > MAX_RELAY_LEN || bytes.len() != cursor + relay_len {
            return Err(Error::InvalidInvite);
        }
        let relay = std::str::from_utf8(&bytes[cursor..cursor + relay_len])
            .map_err(|_| Error::InvalidInvite)?
            .to_owned();

        Ok(Self {
            workspace_id: Uuid::from_bytes(ws),
            owner_pin,
            inviter_pin,
            token,
            relay,
            fallbacks,
        })
    }

    /// Encodes as a standalone copyable invite code (`DUPLEX-...`).
    pub fn to_code(&self) -> Result<String> {
        let encoded = URL_SAFE_NO_PAD.encode(self.to_bytes()?);
        Ok(format!("{CODE_PREFIX}{encoded}"))
    }

    /// Encodes as a shareable URI (`duplex://join/...`).
    pub fn to_link(&self) -> Result<String> {
        let encoded = URL_SAFE_NO_PAD.encode(self.to_bytes()?);
        Ok(format!("{LINK_PREFIX}{encoded}"))
    }

    /// Parses either a `duplex://join/...` link, a `DUPLEX-...` code, or a raw base64url token.
    pub fn parse(input: &str) -> Result<Self> {
        let s = input.trim();
        let payload = s
            .strip_prefix(LINK_PREFIX)
            .or_else(|| s.strip_prefix(CODE_PREFIX))
            .unwrap_or(s)
            .trim();
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| Error::InvalidInvite)?;
        Self::from_bytes(&bytes)
    }

    /// Encodes the invite link into a square QR matrix (`width`, row-major `true = dark`).
    pub fn to_qr_matrix(&self) -> Result<(usize, Vec<bool>)> {
        let link = self.to_link()?;
        let qr = QrCode::with_error_correction_level(link.as_bytes(), EcLevel::L)
            .map_err(|_| Error::InvalidInvite)?;
        let width = qr.width();
        let modules = qr
            .into_colors()
            .into_iter()
            .map(|c| c == Color::Dark)
            .collect();
        Ok((width, modules))
    }
}

pub fn hash_invite_token(token: &[u8; 16]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(INVITE_HASH_DOMAIN);
    h.update(token);
    *h.finalize().as_bytes()
}

pub fn derive_invite_id(token: &[u8; 16]) -> [u8; 16] {
    let mut h = blake3::Hasher::new();
    h.update(INVITE_ID_DOMAIN);
    h.update(token);
    let mut id = [0u8; 16];
    id.copy_from_slice(&h.finalize().as_bytes()[..16]);
    id
}
