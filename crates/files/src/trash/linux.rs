//! The trash that desktops share: <https://specifications.freedesktop.org/trash-spec/latest/>

use super::Trashed;
use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    env,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, ErrorKind, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
};

pub fn trash(path: &Path) -> Result<Option<Trashed>> {
    let path = std::path::absolute(path)?;
    let file = fs::symlink_metadata(&path)?;
    if let Some(home) = home_trash()
        && prepare(&home).is_ok()
        && fs::metadata(&home).is_ok_and(|trash| trash.dev() == file.dev())
    {
        return put(&home, &path, &path);
    }
    // Moving it to another drive would mean copying it, so each drive has a trash of its own.
    let Some(top) = top_of_drive(&path, file.dev()) else {
        return Ok(None);
    };
    let Some(trash) = drive_trash(top) else {
        return Ok(None);
    };
    put(&trash, &path, path.strip_prefix(top)?)
}

/// Takes a file out of the trash, and then the note on where it was.
pub fn restore(place: &Path, dest: &Path) -> io::Result<()> {
    renameat_with(CWD, place, CWD, dest, RenameFlags::NOREPLACE)?;
    if let (Some(name), Some(trash)) = (place.file_name(), place.ancestors().nth(2)) {
        let mut note = name.to_owned();
        note.push(".trashinfo");
        let _ = fs::remove_file(trash.join("info").join(note));
    }
    Ok(())
}

fn home_trash() -> Option<PathBuf> {
    let absolute = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let data = absolute("XDG_DATA_HOME").or_else(|| Some(absolute("HOME")?.join(".local/share")));
    Some(data?.join("Trash"))
}

fn top_of_drive(path: &Path, device: u64) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .take_while(|dir| fs::metadata(dir).is_ok_and(|dir| dir.dev() == device))
        .last()
}

/// The trash of the current user on a drive, if there can be one.
fn drive_trash(top: &Path) -> Option<PathBuf> {
    const STICKY: u32 = 0o1000;
    let user = fs::metadata("/proc/self").ok()?.uid();
    let shared = top.join(".Trash");
    let usable = fs::symlink_metadata(&shared)
        .is_ok_and(|dir| dir.is_dir() && dir.permissions().mode() & STICKY != 0);
    let own = top.join(format!(".Trash-{user}"));
    let candidates = [usable.then(|| shared.join(user.to_string())), Some(own)];
    candidates.into_iter().flatten().find(|trash| {
        prepare(trash).is_ok()
            // Anyone may have put something else there on a shared drive.
            && fs::symlink_metadata(trash).is_ok_and(|dir| dir.is_dir() && dir.uid() == user)
    })
}

fn prepare(trash: &Path) -> io::Result<()> {
    for folder in ["files", "info"] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(trash.join(folder))?;
    }
    Ok(())
}

/// Moves the file into `trash`, noting where it was.
fn put(trash: &Path, path: &Path, origin: &Path) -> Result<Option<Trashed>> {
    let name = path.file_name().context("Missing file name")?;
    let note = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        encode(origin),
        now()?
    );
    for attempt in 0..1000 {
        // Desktops show the noted name, so this one only has to be free and short enough.
        let mut name = name.to_owned();
        if attempt > 0 {
            name = format!("duplex-{}-{attempt}", std::process::id()).into();
        }
        let mut info_name = name.clone();
        info_name.push(".trashinfo");
        let info = trash.join("info").join(info_name);
        // Creating the note claims the name.
        let mut created = match OpenOptions::new().write(true).create_new(true).open(&info) {
            Ok(created) => created,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            // The name is too long with its ending.
            Err(e) if e.kind() == ErrorKind::InvalidFilename => continue,
            Err(e) => return Err(e.into()),
        };
        let target = trash.join("files").join(&name);
        let moved = created.write_all(note.as_bytes()).and_then(|()| {
            Ok(renameat_with(CWD, path, CWD, &target, RenameFlags::NOREPLACE)?)
        });
        match moved {
            Ok(()) => return Ok(Some(Trashed(Some(target)))),
            Err(e) => {
                let _ = fs::remove_file(&info);
                match e.kind() {
                    ErrorKind::AlreadyExists => continue,
                    // Two parts of one drive can still be separate, as with bind mounts.
                    ErrorKind::CrossesDevices => return Ok(None),
                    _ => return Err(e.into()),
                }
            }
        }
    }
    anyhow::bail!("no free name in the trash")
}

fn encode(path: &Path) -> String {
    let mut encoded = String::new();
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(*byte));
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// The note wants local time, which the standard library does not know.
fn now() -> Result<String> {
    let output = Command::new("date").arg("+%Y-%m-%dT%H:%M:%S").output()?;
    ensure!(output.status.success(), "could not read the time");
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trashed_files_can_be_found_again() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let trash = dir.path().join("Trash");
        prepare(&trash)?;
        let path = dir.path().join("a b%ü.txt");
        let mut last = None;
        for text in ["one", "two"] {
            fs::write(&path, text)?;
            last = put(&trash, &path, &path)?;
            assert!(!path.exists());
        }
        let first = fs::read_to_string(trash.join("files/a b%ü.txt"))?;
        assert_eq!(first, "one", "replaced a file in the trash");
        assert_eq!(fs::read_dir(trash.join("files"))?.count(), 2);
        assert_eq!(fs::read_dir(trash.join("info"))?.count(), 2);
        let note = fs::read_to_string(trash.join("info/a b%ü.txt.trashinfo"))?;
        assert!(note.starts_with("[Trash Info]\nPath=/"), "{note}");
        assert!(note.contains("/a%20b%25%C3%BC.txt\nDeletionDate=2"), "{note}");

        last.unwrap().restore(&path)?;
        assert_eq!(fs::read_to_string(&path)?, "two");
        assert_eq!(fs::read_dir(trash.join("files"))?.count(), 1);
        assert_eq!(fs::read_dir(trash.join("info"))?.count(), 1);
        Ok(())
    }
}
