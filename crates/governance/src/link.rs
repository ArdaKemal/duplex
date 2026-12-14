use crate::{Error, PublicKey, Result, UserId};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use duplex_core::Uuid;
use qrcode::{Color, EcLevel, QrCode};

const LINK_VERSION: u8 = 1;
const LINK_HASH_DOMAIN: &[u8] = b"duplex-device-link-v1";
pub const DEVICE_LINK_PREFIX: &str = "duplex://link/";
pub const DEVICE_CODE_PREFIX: &str = "DUPLEX-LINK-";

/// Short-lived pairing code for linking a second device to an existing workspace account.
///
/// The 128-bit `token` prevents unauthorized link requests; the host device still
/// prompts the user to explicitly approve the incoming device before signing
/// `Action::LinkDevice` onto the workspace chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkCode {
    pub workspace_id: Uuid,
    pub owner_pin: blake3::Hash,
    pub host_device_pin: blake3::Hash,
    pub user_id: UserId,
    pub token: [u8; 16],
    pub relay: String,
}

impl LinkCode {
    pub fn generate(
        workspace_id: Uuid,
        owner_pin: blake3::Hash,
        host_device_pin: blake3::Hash,
        user_id: UserId,
        relay: impl Into<String>,
    ) -> Result<Self> {
        let relay = relay.into().trim().to_owned();
        if relay.is_empty() || relay.len() > 200 {
            return Err(Error::InvalidInvite);
        }
        let mut token = [0u8; 16];
        aws_lc_rs::rand::fill(&mut token).map_err(|_| Error::InvalidInvite)?;
        Ok(Self {
            workspace_id,
            owner_pin,
            host_device_pin,
            user_id,
            token,
            relay,
        })
    }

    pub fn token_hash(&self) -> [u8; 32] {
        hash_link_token(&self.token)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let relay_bytes = self.relay.as_bytes();
        if relay_bytes.is_empty() || relay_bytes.len() > 200 {
            return Err(Error::InvalidInvite);
        }
        let mut buf = Vec::with_capacity(1 + 16 + 32 + 32 + 32 + 16 + 1 + relay_bytes.len());
        buf.push(LINK_VERSION);
        buf.extend_from_slice(self.workspace_id.as_bytes());
        buf.extend_from_slice(self.owner_pin.as_bytes());
        buf.extend_from_slice(self.host_device_pin.as_bytes());
        buf.extend_from_slice(&self.user_id.0.0);
        buf.extend_from_slice(&self.token);
        buf.push(relay_bytes.len() as u8);
        buf.extend_from_slice(relay_bytes);
        Ok(buf)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let min_len = 1 + 16 + 32 + 32 + 32 + 16 + 1;
        if bytes.len() < min_len || bytes[0] != LINK_VERSION {
            return Err(Error::InvalidInvite);
        }
        let mut c = 1;
        let mut ws = [0u8; 16];
        ws.copy_from_slice(&bytes[c..c + 16]);
        c += 16;

        let mut owner = [0u8; 32];
        owner.copy_from_slice(&bytes[c..c + 32]);
        c += 32;

        let mut host = [0u8; 32];
        host.copy_from_slice(&bytes[c..c + 32]);
        c += 32;

        let mut uid = [0u8; 32];
        uid.copy_from_slice(&bytes[c..c + 32]);
        c += 32;

        let mut token = [0u8; 16];
        token.copy_from_slice(&bytes[c..c + 16]);
        c += 16;

        let relay_len = bytes[c] as usize;
        c += 1;
        if relay_len == 0 || bytes.len() != c + relay_len {
            return Err(Error::InvalidInvite);
        }
        let relay = std::str::from_utf8(&bytes[c..c + relay_len])
            .map_err(|_| Error::InvalidInvite)?
            .to_owned();

        Ok(Self {
            workspace_id: Uuid::from_bytes(ws),
            owner_pin: blake3::Hash::from_bytes(owner),
            host_device_pin: blake3::Hash::from_bytes(host),
            user_id: UserId(PublicKey(uid)),
            token,
            relay,
        })
    }

    pub fn to_code(&self) -> Result<String> {
        Ok(format!(
            "{DEVICE_CODE_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(self.to_bytes()?)
        ))
    }

    pub fn to_link(&self) -> Result<String> {
        Ok(format!(
            "{DEVICE_LINK_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(self.to_bytes()?)
        ))
    }

    pub fn is_link_format(input: &str) -> bool {
        let s = input.trim();
        s.starts_with(DEVICE_LINK_PREFIX) || s.starts_with(DEVICE_CODE_PREFIX)
    }

    pub fn parse(input: &str) -> Result<Self> {
        let s = input.trim();
        let payload = s
            .strip_prefix(DEVICE_LINK_PREFIX)
            .or_else(|| s.strip_prefix(DEVICE_CODE_PREFIX))
            .unwrap_or(s)
            .trim();
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| Error::InvalidInvite)?;
        Self::from_bytes(&bytes)
    }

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

pub fn hash_link_token(token: &[u8; 16]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(LINK_HASH_DOMAIN);
    h.update(token);
    *h.finalize().as_bytes()
}
