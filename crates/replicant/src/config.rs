use anyhow::{Context, Result, bail, ensure};
use std::{net::SocketAddr, path::PathBuf, time::Duration};

/// Policy controlling which content-addressed blobs the replicant mirrors and retains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorPolicy {
    pub mirror_images: bool,
    pub mirror_attachments: bool,
    pub mirror_files: bool,
    /// Skip individual blobs larger than this limit.
    pub max_file_bytes: Option<u64>,
    /// Maximum total bytes retained across mirrored blob caches.
    pub max_cache_bytes: Option<u64>,
}

impl Default for MirrorPolicy {
    fn default() -> Self {
        Self {
            mirror_images: true,
            mirror_attachments: true,
            mirror_files: true,
            max_file_bytes: None,
            max_cache_bytes: None,
        }
    }
}

/// Configuration for a headless `duplex-replicant` node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplicantConfig {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub name: String,
    pub invite: Option<String>,
    pub relay: Option<String>,
    pub policy: MirrorPolicy,
    pub sweep_interval: Duration,
}

impl Default for ReplicantConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("duplex-replicant-data"),
            bind: SocketAddr::from(([0, 0, 0, 0], 0)),
            name: "Replicant".to_owned(),
            invite: None,
            relay: None,
            policy: MirrorPolicy::default(),
            sweep_interval: Duration::from_secs(15),
        }
    }
}

pub enum CliAction {
    Run(ReplicantConfig),
    Help,
}

impl ReplicantConfig {
    pub fn usage() -> &'static str {
        "\
Usage: duplex-replicant [OPTIONS]

Headless always-on sync replicant for a Duplex workspace.

Options:
  -d, --data-dir <PATH>        Data directory for identity, database, and blob cache
                               [default: ./duplex-replicant-data]
  -i, --invite <CODE|LINK>     Workspace invite code or link (required on first run;
                               also read from DUPLEX_INVITE)
  -n, --name <NAME>            Display name shown in the workspace [default: Replicant]
  -r, --relay <HOST:PORT>      Override relay server address (also read from DUPLEX_RELAY)
  -b, --bind <IP:PORT>         Local UDP bind address [default: 0.0.0.0:0]
      --no-images              Do not proactively mirror chat images
      --no-attachments         Do not proactively mirror chat attachments
      --no-files               Do not proactively mirror project file blobs
      --max-file-bytes <SIZE>  Skip blobs larger than SIZE (e.g. 64M, 1G, or raw bytes)
      --max-cache-bytes <SIZE> Cap total mirrored blob cache size (e.g. 10G, 500M)
      --sweep-secs <SECONDS>   Background mirror sweep interval [default: 15]
  -h, --help                   Show this help message"
    }

    pub fn from_env_and_args<I, S>(args: I) -> Result<CliAction>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut cfg = Self::default();
        if let Ok(inv) = std::env::var("DUPLEX_INVITE")
            && !inv.trim().is_empty()
        {
            cfg.invite = Some(inv);
        }
        if let Ok(relay) = std::env::var("DUPLEX_RELAY")
            && !relay.trim().is_empty()
        {
            cfg.relay = Some(relay);
        }

        let mut iter = args.into_iter().map(Into::into);
        // Skip argv[0].
        let _ = iter.next();

        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "-h" | "--help" => return Ok(CliAction::Help),
                "-d" | "--data-dir" => {
                    cfg.data_dir = PathBuf::from(next_value(&mut iter, &arg)?);
                }
                "-i" | "--invite" => {
                    cfg.invite = Some(next_value(&mut iter, &arg)?);
                }
                "-n" | "--name" => {
                    let name = next_value(&mut iter, &arg)?;
                    ensure!(!name.trim().is_empty(), "--name cannot be empty");
                    cfg.name = name;
                }
                "-r" | "--relay" => {
                    cfg.relay = Some(next_value(&mut iter, &arg)?);
                }
                "-b" | "--bind" => {
                    let raw = next_value(&mut iter, &arg)?;
                    cfg.bind = raw
                        .parse()
                        .with_context(|| format!("Invalid --bind address: {raw}"))?;
                }
                "--no-images" => cfg.policy.mirror_images = false,
                "--no-attachments" => cfg.policy.mirror_attachments = false,
                "--no-files" => cfg.policy.mirror_files = false,
                "--max-file-bytes" => {
                    let raw = next_value(&mut iter, &arg)?;
                    cfg.policy.max_file_bytes = Some(parse_byte_size(&raw)?);
                }
                "--max-cache-bytes" => {
                    let raw = next_value(&mut iter, &arg)?;
                    cfg.policy.max_cache_bytes = Some(parse_byte_size(&raw)?);
                }
                "--sweep-secs" => {
                    let raw = next_value(&mut iter, &arg)?;
                    let secs: u64 = raw
                        .parse()
                        .with_context(|| format!("Invalid --sweep-secs value: {raw}"))?;
                    ensure!(secs > 0, "--sweep-secs must be at least 1");
                    cfg.sweep_interval = Duration::from_secs(secs);
                }
                other => bail!("Unknown option: {other}\n\n{}", Self::usage()),
            }
        }

        Ok(CliAction::Run(cfg))
    }
}

fn next_value(iter: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    iter.next()
        .with_context(|| format!("Missing value for {flag}"))
}

/// Parses a byte size with optional binary suffix (`K`, `M`, `G`, `T`, optional `B`/`iB`).
pub fn parse_byte_size(input: &str) -> Result<u64> {
    let s = input.trim();
    ensure!(!s.is_empty(), "Byte size cannot be empty");
    let upper = s.to_ascii_uppercase();
    let trimmed = upper
        .strip_suffix("IB")
        .or_else(|| upper.strip_suffix('B'))
        .unwrap_or(&upper);

    let (num_str, mult) = if let Some(n) = trimmed.strip_suffix('K') {
        (n, 1024u64)
    } else if let Some(n) = trimmed.strip_suffix('M') {
        (n, 1024u64.pow(2))
    } else if let Some(n) = trimmed.strip_suffix('G') {
        (n, 1024u64.pow(3))
    } else if let Some(n) = trimmed.strip_suffix('T') {
        (n, 1024u64.pow(4))
    } else {
        (trimmed, 1u64)
    };

    let base: u64 = num_str
        .trim()
        .parse()
        .with_context(|| format!("Invalid byte size: {input}"))?;
    base.checked_mul(mult)
        .with_context(|| format!("Byte size overflow: {input}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_byte_sizes() {
        assert_eq!(parse_byte_size("0").unwrap(), 0);
        assert_eq!(parse_byte_size("4096").unwrap(), 4096);
        assert_eq!(parse_byte_size("64K").unwrap(), 64 * 1024);
        assert_eq!(parse_byte_size("64kib").unwrap(), 64 * 1024);
        assert_eq!(parse_byte_size("10M").unwrap(), 10 * 1024 * 1024);
        assert_eq!(parse_byte_size("2GB").unwrap(), 2 * 1024 * 1024 * 1024);
        assert!(parse_byte_size("").is_err());
        assert!(parse_byte_size("abc").is_err());
    }

    #[test]
    fn parses_cli_flags() {
        let action = ReplicantConfig::from_env_and_args([
            "duplex-replicant",
            "--data-dir",
            "/tmp/rep",
            "--name",
            "Office Mirror",
            "--bind",
            "127.0.0.1:49000",
            "--no-files",
            "--max-file-bytes",
            "32M",
            "--max-cache-bytes",
            "1G",
            "--sweep-secs",
            "5",
        ])
        .unwrap();
        let CliAction::Run(cfg) = action else {
            panic!("expected Run");
        };
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/rep"));
        assert_eq!(cfg.name, "Office Mirror");
        assert_eq!(cfg.bind, "127.0.0.1:49000".parse().unwrap());
        assert!(cfg.policy.mirror_images);
        assert!(cfg.policy.mirror_attachments);
        assert!(!cfg.policy.mirror_files);
        assert_eq!(cfg.policy.max_file_bytes, Some(32 * 1024 * 1024));
        assert_eq!(cfg.policy.max_cache_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(cfg.sweep_interval, Duration::from_secs(5));
    }
}
