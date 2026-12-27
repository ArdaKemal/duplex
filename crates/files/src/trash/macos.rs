use super::Trashed;
use anyhow::{Context, Result, bail};
use objc2::rc::autoreleasepool;
use objc2_foundation::{NSFeatureUnsupportedError, NSFileManager, NSURL};
use std::{ffi::CString, io, os::unix::ffi::OsStrExt, path::Path};

pub fn restore(place: &Path, dest: &Path) -> io::Result<()> {
    let from = CString::new(place.as_os_str().as_bytes())?;
    let to = CString::new(dest.as_os_str().as_bytes())?;
    // SAFETY: renamex_np does not retain the pointers; both CStrings outlive the call.
    // Unlike std::fs::rename, it can be told never to replace a file.
    match unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

pub fn trash(path: &Path) -> Result<Option<Trashed>> {
    let path = std::path::absolute(path)?;
    // Threads of the sync engine have no pool of their own.
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(&path).context("Invalid path")?;
        let files = NSFileManager::defaultManager();
        let mut place = None;
        match files.trashItemAtURL_resultingItemURL_error(&url, Some(&mut place)) {
            Ok(()) => Ok(Some(Trashed(place.and_then(|url| url.to_file_path())))),
            // Some drives have no trash.
            Err(e) if e.code() == NSFeatureUnsupportedError => Ok(None),
            Err(e) => bail!("{}", e.localizedDescription()),
        }
    })
}
