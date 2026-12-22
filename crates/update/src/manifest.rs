//! Release manifest schema, Ed25519 signature verification, and SHA-256 digests.

use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::{
    digest::{Context as DigestContext, SHA256},
    signature::{ED25519, UnparsedPublicKey},
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;

/// Static release manifest published as `latest.json` on each GitHub Release.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub release_url: String,
    pub targets: BTreeMap<String, TargetAsset>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetAsset {
    pub url: String,
    /// Lowercase hex SHA-256 of the archive.
    pub sha256: String,
}

/// Returns true iff `hex` is a valid 64-character hex SHA-256 digest.
pub fn is_valid_sha256(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Verifies a raw or base64-encoded 64-byte Ed25519 signature over `payload`.
pub fn verify_ed25519(public_key: &[u8; 32], payload: &[u8], signature_raw: &[u8]) -> Result<()> {
    let sig_bytes = if signature_raw.len() == 64 {
        signature_raw.to_vec()
    } else {
        let trimmed = std::str::from_utf8(signature_raw)
            .context("signature is neither 64 raw bytes nor valid UTF-8 base64")?
            .trim();
        base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .context("invalid base64 signature")?
    };
    ensure!(
        sig_bytes.len() == 64,
        "invalid Ed25519 signature length: {}",
        sig_bytes.len()
    );
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(payload, &sig_bytes)
        .map_err(|_| anyhow::anyhow!("update manifest signature verification failed"))
}

/// Parses a 64-character hex Ed25519 public key.
pub fn parse_public_key_hex(hex: &str) -> Result<[u8; 32]> {
    let hex = hex.trim();
    ensure!(hex.len() == 64, "Ed25519 public key must be 64 hex chars");
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .context("invalid hex in Ed25519 public key")?;
    }
    Ok(out)
}

/// Computes lowercase hex SHA-256 while copying from `reader` into `writer`,
/// reporting cumulative bytes written via `on_progress`.
pub fn copy_with_sha256<R: Read, W: std::io::Write>(
    mut reader: R,
    mut writer: W,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64),
) -> Result<(u64, String)> {
    let mut ctx = DigestContext::new(&SHA256);
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0u64;
    let mut last_reported = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            bail!("update archive exceeds maximum allowed size ({max_bytes} bytes)");
        }
        ctx.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
        if total.saturating_sub(last_reported) >= 128 * 1024 {
            last_reported = total;
            on_progress(total);
        }
    }
    on_progress(total);
    let digest = ctx.finish();
    Ok((total, to_hex(digest.as_ref())))
}

#[cfg(test)]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = aws_lc_rs::digest::digest(&SHA256, bytes);
    to_hex(digest.as_ref())
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
