//! Moves files to where the system keeps deleted ones, so that people can get them back.

use anyhow::{Result, ensure};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    path = "none.rs"
)]
mod system;

/// What the system calls it.
pub const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// A file in the recycle bin, and where it is in there if the system says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed(pub Option<PathBuf>);

impl Trashed {
    /// Takes the file out of the recycle bin again, never replacing another one.
    pub(crate) fn restore(&self, dest: &Path) -> Result<()> {
        let place = self.0.as_ref().filter(|place| place.symlink_metadata().is_ok());
        let place = place.ok_or_else(|| anyhow::anyhow!("it cannot be found in the {TRASH}"))?;
        ensure!(!dest.try_exists()?, "another file has that name");
        Ok(system::restore(place, dest)?)
    }
}

type Trash = fn(&Path) -> Result<Option<Trashed>>;

static STAND_IN: OnceLock<Trash> = OnceLock::new();

/// Has this process use something else, because tests must not fill anyone's recycle bin.
#[doc(hidden)]
pub fn replace_trash(stand_in: Trash) {
    let _ = STAND_IN.set(stand_in);
}

/// Moves a file to the recycle bin. Returns `None`, with the file still in place, where there is
/// none that would take it.
pub fn trash(path: &Path) -> Result<Option<Trashed>> {
    STAND_IN.get().copied().unwrap_or(system::trash)(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses the real recycle bin"]
    fn the_recycle_bin_takes_one_file_and_gives_it_back() -> Result<()> {
        let dir = tempfile::tempdir_in(std::env::current_dir()?)?;
        let page = dir.path().join("duplex-trash-test.html");
        // Windows considers this folder a part of the page.
        let folder = dir.path().join("duplex-trash-test_files");
        std::fs::write(&page, "page")?;
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("kept.txt"), "kept")?;

        let trashed = system::trash(&page)?.unwrap();
        assert!(!page.exists());
        assert_eq!(std::fs::read_to_string(folder.join("kept.txt"))?, "kept");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1, "left something behind");
        assert!(system::trash(&page).is_err());

        std::fs::write(&page, "another")?;
        assert!(trashed.restore(&page).is_err());
        assert_eq!(std::fs::read_to_string(&page)?, "another");
        std::fs::remove_file(&page)?;
        trashed.restore(&page)?;
        assert_eq!(std::fs::read_to_string(&page)?, "page");
        assert!(trashed.restore(&page).is_err());
        assert!(!trashed.0.unwrap().exists());
        Ok(())
    }
}
