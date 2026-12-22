//! Background application updater for Duplex.
//!
//! Uses `ureq` (synchronous HTTPS, no extra async runtime) and `aws-lc-rs`
//! (Ed25519 + SHA-256), matching `duplex-agent` so the desktop app can run
//! update checks and downloads on GPUI's background executor without blocking
//! the UI thread.

mod install;
mod manifest;
mod version;

#[cfg(test)]
mod tests;

pub use install::{InstallCapability, detect_capability};
pub use manifest::{Manifest, TargetAsset, parse_public_key_hex, verify_ed25519};
pub use version::Version;

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default GitHub repository in `owner/repo` form.
pub const DEFAULT_REPO: &str = "ArdaKemal/duplex";

/// Maximum accepted archive size (256 MiB).
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum accepted manifest size (1 MiB).
const MAX_METADATA_BYTES: u64 = 1024 * 1024;

/// Configuration for checking and downloading updates.
#[derive(Clone, Debug)]
pub struct Config {
    /// Current running version (typically `env!("CARGO_PKG_VERSION")`).
    pub current_version: String,
    /// Target triple (defaults to [`current_target()`]).
    pub target: String,
    /// URL of `latest.json` (and `${manifest_url}.sig` when `public_key` is set).
    pub manifest_url: String,
    /// Optional 32-byte Ed25519 release signing public key.
    /// When set, signature verification over `latest.json` is strictly required.
    pub public_key: Option<[u8; 32]>,
}

impl Config {
    /// Default configuration pointing at `ArdaKemal/duplex` GitHub Releases.
    ///
    /// If `DUPLEX_UPDATE_PUBKEY` (64 hex chars) is set at compile time, Ed25519
    /// verification is enforced. A non-empty but malformed key returns an error
    /// instead of silently downgrading to unsigned checks.
    pub fn for_duplex(current_version: impl Into<String>) -> Result<Self> {
        let public_key = match option_env!("DUPLEX_UPDATE_PUBKEY").map(str::trim) {
            Some(hex) if !hex.is_empty() => Some(
                parse_public_key_hex(hex)
                    .context("invalid compile-time DUPLEX_UPDATE_PUBKEY")?,
            ),
            _ => None,
        };
        Ok(Self {
            current_version: current_version.into(),
            target: current_target().to_owned(),
            manifest_url: format!(
                "https://github.com/{DEFAULT_REPO}/releases/latest/download/latest.json"
            ),
            public_key,
        })
    }
}

/// Information about a newer release available for the current platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub release_url: String,
    pub download_url: String,
    pub sha256: String,
}

/// Outcome of an update check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate,
    Available(Release),
}

/// Returns the release target triple for the current build.
pub fn current_target() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

fn is_allowed_url(url: &str) -> bool {
    if url.starts_with("https://") {
        return !url.bytes().any(|b| b.is_ascii_control() || b == b' ');
    }
    #[cfg(test)]
    if url.starts_with("http://127.0.0.1") {
        return !url.bytes().any(|b| b.is_ascii_control() || b == b' ');
    }
    false
}

fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

fn fetch_bytes(agent: &ureq::Agent, url: &str, max_bytes: u64) -> Result<Option<Vec<u8>>> {
    ensure!(is_allowed_url(url), "refusing non-HTTPS update URL: {url}");
    let mut resp = agent
        .get(url)
        .header("User-Agent", concat!("Duplex/", env!("CARGO_PKG_VERSION")))
        .call()
        .with_context(|| format!("request failed for {url}"))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        bail!("HTTP {status} fetching {url}");
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_vec()
        .with_context(|| format!("failed to read response body from {url}"))?;
    Ok(Some(body))
}

/// Checks whether a newer release is available via `latest.json`.
pub fn check(config: &Config) -> Result<CheckOutcome> {
    let current = Version::parse(&config.current_version)?;
    let agent = http_agent(Duration::from_secs(20));

    let Some(manifest_bytes) = fetch_bytes(&agent, &config.manifest_url, MAX_METADATA_BYTES)?
    else {
        if config.public_key.is_some() {
            bail!("signed manifest not found at {}", config.manifest_url);
        }
        return Ok(CheckOutcome::UpToDate);
    };

    if let Some(pk) = &config.public_key {
        let sig_url = format!("{}.sig", config.manifest_url);
        let sig_bytes = fetch_bytes(&agent, &sig_url, 4096)?
            .ok_or_else(|| anyhow!("missing release signature at {sig_url}"))?;
        verify_ed25519(pk, &manifest_bytes, &sig_bytes)?;
    }

    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).context("invalid latest.json manifest")?;
    let remote = Version::parse(&manifest.version)?;
    if remote <= current {
        return Ok(CheckOutcome::UpToDate);
    }

    ensure!(
        manifest.release_url.starts_with("https://")
            && !manifest
                .release_url
                .bytes()
                .any(|b| b.is_ascii_control() || b == b' '),
        "invalid release_url in manifest"
    );

    let asset = manifest.targets.get(&config.target).ok_or_else(|| {
        anyhow!(
            "release {} has no package for target `{}`",
            remote,
            config.target
        )
    })?;
    ensure!(
        is_allowed_url(&asset.url),
        "invalid download URL in manifest"
    );
    ensure!(
        manifest::is_valid_sha256(&asset.sha256),
        "invalid SHA-256 digest in manifest for target `{}`",
        config.target
    );

    Ok(CheckOutcome::Available(Release {
        version: remote,
        release_url: manifest.release_url,
        download_url: asset.url.clone(),
        sha256: asset.sha256.to_ascii_lowercase(),
    }))
}

/// Downloads `release` into `cache_dir`, verifies its SHA-256 digest, and
/// returns the path to the verified archive on disk.
pub fn download_and_verify(
    release: &Release,
    cache_dir: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf> {
    ensure!(
        is_allowed_url(&release.download_url),
        "refusing to download update over non-HTTPS URL"
    );
    ensure!(
        manifest::is_valid_sha256(&release.sha256),
        "invalid expected SHA-256 digest"
    );
    fs::create_dir_all(cache_dir)?;

    let filename = release
        .download_url
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && !s.contains(".."))
        .unwrap_or("duplex-update.bin");
    let final_path = cache_dir.join(filename);
    let tmp_path = cache_dir.join(format!("{filename}.part"));

    let agent = http_agent(Duration::from_secs(300));
    let mut resp = agent
        .get(&release.download_url)
        .header("User-Agent", concat!("Duplex/", env!("CARGO_PKG_VERSION")))
        .call()
        .with_context(|| format!("failed to download {}", release.download_url))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        bail!("HTTP {status} downloading {}", release.download_url);
    }

    let total_bytes = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let mut out = fs::File::create(&tmp_path)?;
    let (_, actual_sha) = manifest::copy_with_sha256(
        resp.body_mut().as_reader(),
        &mut out,
        MAX_ARCHIVE_BYTES,
        |downloaded| on_progress(downloaded, total_bytes),
    )
    .inspect_err(|_| {
        let _ = fs::remove_file(&tmp_path);
    })?;
    drop(out);

    if !actual_sha.eq_ignore_ascii_case(&release.sha256) {
        let _ = fs::remove_file(&tmp_path);
        bail!(
            "SHA-256 mismatch for {}: expected {}, got {}",
            filename,
            release.sha256,
            actual_sha
        );
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&tmp_path, &final_path)?;
    Ok(final_path)
}

/// Downloads, verifies, replaces the running installation, and launches the new
/// version. The caller should quit the current process immediately on `Ok(())`.
pub fn install_and_relaunch(
    release: &Release,
    cache_dir: &Path,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<()> {
    let cap = detect_capability();
    if let Some(reason) = cap.reason() {
        bail!("{reason}");
    }
    let archive = download_and_verify(release, cache_dir, on_progress)?;
    let res = install::apply_and_relaunch(&archive);
    let _ = fs::remove_file(&archive);
    res
}
