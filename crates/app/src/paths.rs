//! Where things are on this computer.

use std::{
    io,
    path::{Path, PathBuf},
};

/// Opens a folder in the platform file manager.
pub(crate) fn open_path(path: &Path) -> io::Result<std::process::Child> {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(path).spawn()
}

/// The user's home directory, resolved by std for the host platform
/// (`USERPROFILE` on Windows, `HOME` elsewhere).
pub(crate) fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// The user's Downloads folder (`~/Downloads` on Windows, macOS and Linux
/// alike), where save dialogs start.
pub(crate) fn downloads_dir() -> PathBuf {
    home_dir().join("Downloads")
}

/// Duplex's per-user data directory: `%LOCALAPPDATA%\Duplex` on Windows,
/// `~/Library/Application Support/Duplex` on macOS, and
/// `$XDG_DATA_HOME/Duplex` (default `~/.local/share/Duplex`) elsewhere.
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local).join("Duplex");
        }
        home_dir().join("AppData").join("Local").join("Duplex")
    }
    #[cfg(target_os = "macos")]
    {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join("Duplex")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            let path = PathBuf::from(xdg);
            if path.is_absolute() {
                return path.join("Duplex");
            }
        }
        home_dir().join(".local").join("share").join("Duplex")
    }
}
