use super::Trashed;
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::{Component, Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, MAX_PATH},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FindClose, FindFirstFileNameW, FindNextFileNameW,
        GetFileInformationByHandle,
    },
    UI::Shell::{
        FILEOPERATION_FLAGS, FO_DELETE, FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS,
        FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW,
    },
};

pub fn trash(path: &Path) -> Result<Option<Trashed>> {
    recycle(path, FOF_ALLOWUNDO)
}

/// Takes the content of a deleted file, and then the note that Windows keeps on it.
pub fn restore(place: &Path, dest: &Path) -> io::Result<()> {
    // Unlike renaming, this never replaces a file.
    fs::hard_link(place, dest)?;
    fs::remove_file(place)?;
    let name = place.file_name().and_then(|name| name.to_str());
    if let Some(id) = name.and_then(|name| name.strip_prefix("$R")) {
        let _ = fs::remove_file(place.with_file_name(format!("$I{id}")));
    }
    Ok(())
}

fn recycle(path: &Path, undo: FILEOPERATION_FLAGS) -> Result<Option<Trashed>> {
    let path = plain(&std::path::absolute(path)?);
    ensure!(path.try_exists()?, "the file is gone");
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    if from.len() >= MAX_PATH as usize {
        return Ok(None);
    }
    // A list of paths, which ends with an empty one.
    from.extend([0, 0]);

    // Windows deletes for good what the bin cannot take, and does not say so. A second name for
    // the file tells what happened, and brings it back. Drives without such names have no bin.
    let folder = path.parent().context("Missing parent directory")?;
    let link = tempfile::Builder::new()
        .prefix(crate::TEMP_PREFIX)
        .make_in(folder, |link| fs::hard_link(&path, link));
    let Ok(link) = link else { return Ok(None) };
    let before = names(link.path())?;

    let flags = undo
        | FOF_NOCONFIRMATION
        | FOF_NOERRORUI
        | FOF_SILENT
        // Or else the folder that belongs to a saved web page goes along with it.
        | FOF_NO_CONNECTED_ELEMENTS;
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: flags as u16,
        ..Default::default()
    };
    // SAFETY: `from` ends with two nuls and outlives the call. Unused fields are null.
    let code = unsafe { SHFileOperationW(&mut operation) };
    // Whatever the answer was, only this tells whether the file is still there.
    if path.try_exists()? {
        anyhow::bail!("Windows could not move it to the Recycle Bin (error {code:#x})");
    }
    if names(link.path()).is_ok_and(|after| after >= before) {
        return Ok(Some(Trashed(place_in_bin(link.path()))));
    }
    if let Err(e) = fs::hard_link(link.path(), &path) {
        let (_, kept) = link.keep()?;
        anyhow::bail!("{e}. The file is preserved at {}", kept.display());
    }
    Ok(None)
}

/// The shell does not understand the `\\?\` that canonical paths start with.
fn plain(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_owned();
    };
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(share), _) => PathBuf::from(format!(r"\\{share}")),
        (_, Some(local)) => PathBuf::from(local),
        _ => path.to_owned(),
    }
}

/// Finds the name that a file has in the bin by way of its other one.
fn place_in_bin(link: &Path) -> Option<PathBuf> {
    // The longest path there is.
    const LENGTH: u32 = 32768;
    let Component::Prefix(drive) = link.components().next()? else {
        return None;
    };
    let wide: Vec<u16> = link.as_os_str().encode_wide().chain([0]).collect();
    let mut buffer = vec![0; LENGTH as usize];
    let mut length = LENGTH;
    // SAFETY: `wide` ends with a nul, and `length` says how much `buffer` can hold.
    let search = unsafe { FindFirstFileNameW(wide.as_ptr(), 0, &mut length, buffer.as_mut_ptr()) };
    if search == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut place = None;
    loop {
        let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
        // It starts with a separator, but without the drive.
        let name = String::from_utf16_lossy(&buffer[..end]);
        if name.to_ascii_lowercase().starts_with(r"\$recycle.bin\") {
            let mut full = drive.as_os_str().to_owned();
            full.push(name);
            place = Some(PathBuf::from(full));
            break;
        }
        length = LENGTH;
        // SAFETY: the search is open, and `length` says how much `buffer` can hold.
        if unsafe { FindNextFileNameW(search, &mut length, buffer.as_mut_ptr()) } == 0 {
            break;
        }
    }
    // SAFETY: the search is open and not used again.
    unsafe { FindClose(search) };
    place
}

/// How many names the file has on its drive, counting the one it has in the bin.
fn names(path: &Path) -> io::Result<u32> {
    let file = File::open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open and `info` is valid for writes during the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.nNumberOfLinks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_windows_deletes_for_good_comes_back() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("large.bin");
        fs::write(&path, "content")?;
        // Without the flag, it does what it does when the bin cannot take a file.
        assert_eq!(recycle(&path, 0)?, None);
        assert_eq!(fs::read_to_string(&path)?, "content");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1, "left something behind");
        Ok(())
    }

    #[test]
    fn the_shell_gets_paths_it_understands() {
        for (path, expected) in [
            (r"\\?\C:\a\b.txt", r"C:\a\b.txt"),
            (r"\\?\UNC\server\share\b.txt", r"\\server\share\b.txt"),
            (r"C:\a\b.txt", r"C:\a\b.txt"),
        ] {
            assert_eq!(plain(Path::new(path)), Path::new(expected));
        }
    }
}
