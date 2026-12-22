//! Platform-specific archive extraction, atomic replacement, and relaunch.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Maximum uncompressed size of the extracted executable (256 MiB).
const MAX_EXTRACTED_BINARY_BYTES: u64 = 256 * 1024 * 1024;

/// Whether the current executable can safely replace itself in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallCapability {
    /// Self-replacement is supported.
    Supported,
    /// Running a debug build or from a Cargo `target/` directory.
    DevBuild,
    /// macOS App Translocation (quarantined read-only mount).
    Translocated,
    /// Executable directory is not writable (e.g. `/usr/bin` or `Program Files`).
    ReadOnly(PathBuf),
}

impl InstallCapability {
    pub fn can_self_update(&self) -> bool {
        matches!(self, Self::Supported)
    }

    pub fn reason(&self) -> Option<String> {
        match self {
            Self::Supported => None,
            Self::DevBuild => Some("Self-update is disabled in development builds.".into()),
            Self::Translocated => {
                Some("Move Duplex.app to Applications before updating in place.".into())
            }
            Self::ReadOnly(dir) => Some(format!(
                "Install folder is read-only ({}). Download the update manually.",
                dir.display()
            )),
        }
    }
}

pub fn detect_capability() -> InstallCapability {
    let Ok(exe) = std::env::current_exe() else {
        return InstallCapability::ReadOnly(PathBuf::from("."));
    };
    detect_capability_for(&exe, cfg!(debug_assertions))
}

pub(crate) fn detect_capability_for(exe: &Path, is_debug: bool) -> InstallCapability {
    if is_debug || looks_like_cargo_target(exe) {
        return InstallCapability::DevBuild;
    }

    #[cfg(target_os = "macos")]
    {
        if exe.to_string_lossy().contains("/AppTranslocation/") {
            return InstallCapability::Translocated;
        }
        let target_dir = enclosing_app_bundle(exe)
            .and_then(|b| b.parent().map(Path::to_path_buf))
            .or_else(|| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        if !dir_is_writable(&target_dir) {
            return InstallCapability::ReadOnly(target_dir);
        }
        return InstallCapability::Supported;
    }

    #[cfg(not(target_os = "macos"))]
    {
        let dir = exe.parent().unwrap_or_else(|| Path::new("."));
        if !dir_is_writable(dir) {
            return InstallCapability::ReadOnly(dir.to_path_buf());
        }
        InstallCapability::Supported
    }
}

fn looks_like_cargo_target(exe: &Path) -> bool {
    let components: Vec<String> = exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    components.windows(2).any(|w| {
        w[0] == "target" && (w[1] == "debug" || w[1] == "release" || w[1] == "deps")
    })
}

fn dir_is_writable(dir: &Path) -> bool {
    tempfile::NamedTempFile::new_in(dir).is_ok()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn enclosing_app_bundle(exe: &Path) -> Option<PathBuf> {
    // Standard layout: `.../Duplex.app/Contents/MacOS/Duplex`
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let bundle = contents_dir.parent()?;
    if bundle.extension()?.to_str()? != "app" {
        return None;
    }
    Some(bundle.to_path_buf())
}

/// Copies at most `MAX_EXTRACTED_BINARY_BYTES` from `reader` into `dest`,
/// failing if the stream exceeds the cap (zip/tar bomb protection).
fn copy_bounded<R: Read>(reader: R, dest: &Path) -> Result<()> {
    let mut out = fs::File::create(dest)?;
    let written = std::io::copy(&mut reader.take(MAX_EXTRACTED_BINARY_BYTES + 1), &mut out)?;
    if written > MAX_EXTRACTED_BINARY_BYTES {
        drop(out);
        let _ = fs::remove_file(dest);
        bail!(
            "extracted binary exceeds maximum allowed size ({MAX_EXTRACTED_BINARY_BYTES} bytes)"
        );
    }
    Ok(())
}

/// Extracts only the single regular file named `expected_name` from a `.zip` or
/// `.tar.gz` archive into `dest_file`, rejecting symlinks, unsafe paths, and
/// oversized payloads.
pub(crate) fn extract_single_binary(
    archive_path: &Path,
    expected_name: &str,
    dest_file: &Path,
) -> Result<()> {
    let name = archive_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name.ends_with(".zip") {
        extract_binary_from_zip(archive_path, expected_name, dest_file)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract_binary_from_tar_gz(archive_path, expected_name, dest_file)
    } else {
        bail!("unsupported update archive format: {name}");
    }
}

fn extract_binary_from_zip(archive_path: &Path, expected_name: &str, dest_file: &Path) -> Result<()> {
    let file = fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file).context("invalid zip archive")?;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if !entry.is_file() {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else {
            bail!("zip archive contains unsafe path");
        };
        if rel.file_name().and_then(|s| s.to_str()) == Some(expected_name) {
            return copy_bounded(entry, dest_file);
        }
    }
    bail!("could not find `{expected_name}` inside zip archive");
}

fn extract_binary_from_tar_gz(
    archive_path: &Path,
    expected_name: &str,
    dest_file: &Path,
) -> Result<()> {
    let file = fs::File::open(archive_path)?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    for entry in archive.entries()? {
        let entry = entry?;
        // Reject symlinks, hardlinks, device nodes, etc.
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let rel = entry.path()?.into_owned();
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!("tar archive contains unsafe path: {}", rel.display());
        }
        if rel.file_name().and_then(|s| s.to_str()) == Some(expected_name) {
            return copy_bounded(entry, dest_file);
        }
    }
    bail!("could not find `{expected_name}` inside tar.gz archive");
}

/// Applies a verified archive in place and spawns the updated app.
/// The caller should exit the current process right after this returns `Ok(())`.
pub(crate) fn apply_and_relaunch(archive_path: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("could not resolve current executable path")?;

    #[cfg(target_os = "macos")]
    {
        if let Some(bundle) = enclosing_app_bundle(&exe) {
            return apply_macos_bundle(archive_path, &bundle);
        }
    }

    let parent = exe
        .parent()
        .context("executable has no parent directory")?;
    let staging = tempfile::tempdir_in(parent).context("failed to create staging directory")?;

    let expected_name = if cfg!(windows) {
        "Duplex.exe"
    } else {
        "Duplex"
    };
    let new_bin = staging.path().join(expected_name);
    extract_single_binary(archive_path, expected_name, &new_bin)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&new_bin, fs::Permissions::from_mode(0o755))?;
    }

    self_replace::self_replace(&new_bin).context("failed to replace running executable")?;

    Command::new(&exe)
        .spawn()
        .context("failed to launch updated Duplex binary")?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_macos_bundle(archive_path: &Path, current_bundle: &Path) -> Result<()> {
    let parent = current_bundle
        .parent()
        .context("app bundle has no parent directory")?;
    let staging = tempfile::tempdir_in(parent).context("failed to create staging directory")?;

    // Require `ditto` on macOS so symlinks, resource forks, and codesign
    // metadata inside Duplex.app stay intact.
    let status = Command::new("ditto")
        .args(["-x", "-k"])
        .arg(archive_path)
        .arg(staging.path())
        .status()
        .context("failed to invoke `ditto` to extract Duplex.app")?;
    if !status.success() {
        bail!("`ditto` failed to extract Duplex.app (exit {status})");
    }

    let new_bundle = find_dir_named(staging.path(), "Duplex.app")
        .context("could not find Duplex.app inside update archive")?;

    let backup = parent.join(format!(".Duplex.app.backup.{}", std::process::id()));
    if backup.exists() {
        let _ = fs::remove_dir_all(&backup);
    }

    fs::rename(current_bundle, &backup).context("failed to stage old Duplex.app")?;
    if let Err(err) = fs::rename(&new_bundle, current_bundle) {
        let _ = fs::rename(&backup, current_bundle);
        return Err(err).context("failed to move new Duplex.app into place");
    }
    let _ = fs::remove_dir_all(&backup);

    Command::new("open")
        .arg("-n")
        .arg(current_bundle)
        .spawn()
        .context("failed to relaunch Duplex.app")?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn find_dir_named(root: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|s| s.to_str()) == Some(name) {
                return Some(path);
            }
            if let Some(found) = find_dir_named(&path, name) {
                return Some(found);
            }
        }
    }
    None
}
