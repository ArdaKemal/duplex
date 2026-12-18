//! Final installation of a fully written and verified file.
use crate::{ApplyOutcome, Hash, hash_file, manifest::check_conflict};
use anyhow::{Result, bail};
use std::{
    hash::{DefaultHasher, Hash as _, Hasher},
    io::ErrorKind,
    path::Path,
    sync::Mutex,
};
use tempfile::NamedTempFile;

// Serialize only the final check and installation. A lock on the old file itself
// would not protect another Duplex writer after a rename.
static WRITERS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

pub(super) fn install(
    tmp: NamedTempFile,
    dest: &Path,
    incoming: Hash,
    base: Option<Hash>,
    force: bool,
) -> Result<ApplyOutcome> {
    let mut key = DefaultHasher::new();
    dest.hash(&mut key);
    let _guard = WRITERS[key.finish() as usize % WRITERS.len()]
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if force {
        tmp.persist(dest).map_err(|e| e.error)?;
        return Ok(ApplyOutcome::Applied);
    }

    // Check *after* copying and fsync. An absent name must be created exclusively.
    if !dest.try_exists()? {
        if base.is_some() {
            bail!("File was removed while editing: {}", dest.display());
        }
        return match tmp.persist_noclobber(dest) {
            Ok(_) => Ok(ApplyOutcome::Applied),
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
                check_conflict(dest, Some(incoming), None)?
                    .ok_or_else(|| e.error.into())
            }
            Err(e) => Err(e.error.into()),
        };
    }
    if let Some(outcome) = check_conflict(dest, Some(incoming), base)? {
        return Ok(outcome);
    }
    replace(tmp, dest, base.expect("only an exact base can be replaced"))?;
    Ok(ApplyOutcome::Applied)
}

// Retain the actual displaced file if an external program wins the last race
// between the hash check and the OS operation. Never delete an unverified backup.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn verify_previous(previous: &Path, expected: Hash) -> Result<()> {
    if !hash_file(previous).is_ok_and(|(hash, _, _)| hash == expected) {
        bail!("Concurrent write detected. Previous file preserved at {}", previous.display());
    }
    std::fs::remove_file(previous)?;
    Ok(())
}

#[cfg(windows)]
fn replace(tmp: NamedTempFile, dest: &Path, expected: Hash) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let staged = tmp.into_temp_path();
    let backup = staged.with_extension("previous");
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (target, source, old) = (wide(dest), wide(&staged), wide(&backup));
    // SAFETY: all three UTF-16 buffers are nul-terminated and live for the call.
    // std::fs::rename cannot retain the file displaced by an atomic replacement.
    let ok = unsafe {
        ReplaceFileW(target.as_ptr(), source.as_ptr(), old.as_ptr(), 0,
                     std::ptr::null(), std::ptr::null())
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if backup.exists() {
            bail!("{err}. Previous file preserved at {}", backup.display());
        }
        return Err(err.into());
    }
    verify_previous(&backup, expected)
}

#[cfg(target_os = "linux")]
fn replace(tmp: NamedTempFile, dest: &Path, expected: Hash) -> Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    let staged = tmp.into_temp_path();
    renameat_with(CWD, &*staged, CWD, dest, RenameFlags::EXCHANGE)?;
    let previous = staged.keep().map_err(|err| err.error)?;
    verify_previous(&previous, expected)
}

#[cfg(target_os = "macos")]
fn replace(tmp: NamedTempFile, dest: &Path, expected: Hash) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let staged = tmp.into_temp_path();
    let c_path = |path: &Path| {
        CString::new(path.as_os_str().as_bytes()).expect("path contains no NUL on this platform")
    };
    let (from, to) = (c_path(&staged), c_path(dest));
    // SAFETY: renamex_np does not retain the pointers; both CStrings outlive the call.
    // RENAME_SWAP atomically exchanges staged and dest, like Linux's EXCHANGE
    // above, leaving the displaced file at the staged path for verification.
    let ok = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    if ok != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let previous = staged.keep().map_err(|err| err.error)?;
    verify_previous(&previous, expected)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn replace(tmp: NamedTempFile, dest: &Path, _: Hash) -> Result<()> {
    tmp.persist(dest).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{apply_atomic_bytes, hash_bytes};

    #[test]
    fn competing_writers_cannot_both_replace_one_base() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for base in [None, Some(hash_bytes(b"base"))] {
            let name = if base.is_none() { "new" } else { "existing" };
            if base.is_some() {
                std::fs::write(root.join(name), b"base")?;
            }
            std::thread::scope(|scope| {
                let tasks = [b"left".as_slice(), b"right"].map(|bytes| scope.spawn(move || {
                    apply_atomic_bytes(root, name, bytes, hash_bytes(bytes), base, false)
                }));
                let results = tasks.map(|task| task.join().unwrap().unwrap());
                assert!(matches!(results, [ApplyOutcome::Applied, ApplyOutcome::Conflict { .. }] |
                    [ApplyOutcome::Conflict { .. }, ApplyOutcome::Applied]));
            });
        }
        Ok(())
    }

    #[test]
    fn never_recreate_deleted_base_or_discard_unexpected_backup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("file");
        let base = hash_bytes(b"old");
        assert!(apply_atomic_bytes(dir.path(), "file", b"new", hash_bytes(b"new"), Some(base), false).is_err());
        assert!(!dest.exists());
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        {
            std::fs::write(&dest, b"raced")?;
            assert!(verify_previous(&dest, base).is_err());
            assert_eq!(std::fs::read(&dest)?, b"raced");
        }
        Ok(())
    }
}
