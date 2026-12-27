use crate::{IgnoreRules, Store, Trashed, copy_hashed, temp_in};
use anyhow::{Context, Result, bail, ensure};
use blake3::Hash;
use std::{
    fs::{self, File},
    io::Write,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    pub path: String,
    pub hash: Hash,
    pub size: u64,
    pub modified: i64,
    /// Finer than `modified`, to notice a write that follows within the same second.
    stamp: Option<SystemTime>,
}

impl ScannedFile {
    pub(crate) fn read(full: &Path, path: String) -> Result<Self> {
        // Taken before reading, so a write during it counts as a later change.
        let stamp = fs::metadata(full)?.modified().ok();
        let (hash, size, modified) = hash_file(full)?;
        Ok(Self {
            path,
            hash,
            size,
            modified,
            stamp,
        })
    }

    /// Whether the file is still the one that was read.
    pub fn is_current(&self, root: &Path) -> bool {
        safe_join(root, &self.path)
            .and_then(|full| Ok(fs::metadata(full)?))
            .is_ok_and(|m| m.is_file() && m.len() == self.size && m.modified().ok() == self.stamp)
    }
}

/// A complete look at a project folder.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Scan {
    pub files: Vec<ScannedFile>,
    /// Files and folders that exist but could not be read. Not the same as gone.
    pub unreadable: Vec<String>,
    /// Files and folders left out by the project's exclusions.
    pub excluded: Vec<String>,
}

/// Whether `path` is `parent` itself or somewhere below it.
pub fn is_within(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    AlreadyCurrent,
    Conflict { local_hash: Hash, local_size: u64 },
}

pub fn normalize_rel_path(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .context("Non-UTF-8 path segment is not supported")?;
                ensure!(!s.is_empty() && !s.contains('\0'), "Invalid path segment");
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Path must be relative to project root");
            }
        }
    }
    ensure!(!parts.is_empty(), "Empty relative path");
    Ok(parts.join("/"))
}

pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let normalized = normalize_rel_path(Path::new(rel))?;
    let mut full = root.to_path_buf();
    for part in normalized.split('/') {
        full.push(part);
    }
    // Verify canonical root containment for existing ancestor to prevent symlink escapes.
    if let Ok(canon_root) = fs::canonicalize(root) {
        let mut probe = full.as_path();
        while !probe.exists() {
            let Some(parent) = probe.parent() else { break };
            probe = parent;
        }
        if let Ok(canon_probe) = fs::canonicalize(probe) {
            ensure!(
                canon_probe.starts_with(&canon_root),
                "Path escapes project root"
            );
        }
    }
    Ok(full)
}

pub fn hash_file(path: &Path) -> Result<(Hash, u64, i64)> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "Target is not a regular file");
    let size = meta.len();
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let hash = blake3::Hasher::new().update_reader(&mut file)?.finalize();
    Ok((hash, size, modified))
}

pub fn scan_directory(root: &Path, rules: &IgnoreRules) -> Result<Scan> {
    ensure!(root.is_dir(), "Project folder does not exist");
    let mut scan = Scan::default();
    // Without its root, a project would look as if every file had been deleted.
    fs::read_dir(root)?;
    scan_folder(root, root.to_path_buf(), rules, &mut scan);
    scan.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(scan)
}

pub(crate) fn scan_folder(root: &Path, folder: PathBuf, rules: &IgnoreRules, scan: &mut Scan) {
    let relative = |full: &Path| normalize_rel_path(full.strip_prefix(root).ok()?).ok();
    let mut stack = vec![folder];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            scan.unreadable.extend(relative(&dir));
            continue;
        };
        for entry in entries {
            let Ok((ft, entry)) = entry.and_then(|entry| Ok((entry.file_type()?, entry))) else {
                scan.unreadable.extend(relative(&dir));
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let full = entry.path();
            let Some(rel) = relative(&full) else { continue };
            if rules.is_excluded(&rel, ft.is_dir()) {
                scan.excluded.push(rel);
            } else if ft.is_dir() {
                stack.push(full);
            } else if ft.is_file() {
                match ScannedFile::read(&full, rel.clone()) {
                    Ok(file) => scan.files.push(file),
                    // Deleted since the folder was listed, or in use by another program.
                    Err(_) if full.exists() => scan.unreadable.push(rel),
                    Err(_) => {}
                }
            }
        }
    }
}

pub(super) fn check_conflict(dest: &Path, incoming_hash: Option<Hash>, base_hash: Option<Hash>) -> Result<Option<ApplyOutcome>> {
    if !dest.try_exists()? {
        return Ok(None);
    }
    let (local_hash, local_size, _) = hash_file(dest)?;
    if incoming_hash == Some(local_hash) {
        return Ok(Some(ApplyOutcome::AlreadyCurrent));
    }
    match base_hash {
        Some(base) if base == local_hash => Ok(None),
        _ => Ok(Some(ApplyOutcome::Conflict {
            local_hash,
            local_size,
        })),
    }
}

/// The folder that `dest` goes into, created as needed. A missing `root` is not: with only the
/// new file in it, everything else in the project would look deleted.
fn parent_in<'a>(root: &Path, dest: &'a Path) -> Result<&'a Path> {
    ensure!(root.is_dir(), "Project folder is missing");
    let parent = dest.parent().context("Missing parent directory")?;
    fs::create_dir_all(parent)?;
    Ok(parent)
}

/// Atomically writes `bytes` to `root/rel`, verifying BLAKE3 integrity and refusing
/// silent overwrites when an existing file's hash differs from `base_hash`.
/// Pass `force = true` only for an explicitly requested unconditional replacement.
pub fn apply_atomic_bytes(
    root: &Path,
    rel: &str,
    bytes: &[u8],
    expected_hash: Hash,
    base_hash: Option<Hash>,
    force: bool,
) -> Result<ApplyOutcome> {
    ensure!(
        blake3::hash(bytes) == expected_hash,
        "Incoming content failed BLAKE3 verification"
    );
    let dest = safe_join(root, rel)?;
    if !force
        && let Some(outcome) = check_conflict(&dest, Some(expected_hash), base_hash)?
    {
        return Ok(outcome);
    }
    let parent = parent_in(root, &dest)?;
    let mut tmp = temp_in(parent)?;
    tmp.as_file_mut().write_all(bytes)?;
    tmp.as_file().sync_all()?;
    crate::commit::install(tmp, &dest, expected_hash, base_hash, force)
}

/// Atomically installs a file from the local content-addressed `Store` into `root/rel`
/// without silent overwrites.
pub fn apply_atomic_from_store(
    root: &Path,
    rel: &str,
    store: &Store,
    expected_hash: Hash,
    expected_size: u64,
    base_hash: Option<Hash>,
    force: bool,
) -> Result<ApplyOutcome> {
    let dest = safe_join(root, rel)?;
    if !force
        && let Some(outcome) = check_conflict(&dest, Some(expected_hash), base_hash)?
    {
        return Ok(outcome);
    }
    let parent = parent_in(root, &dest)?;
    let mut tmp = temp_in(parent)?;
    let source = store.open(expected_hash, expected_size)?;
    ensure!(
        copy_hashed(source, tmp.as_file_mut())? == (expected_hash, expected_size),
        "Cached blob failed BLAKE3 verification"
    );
    tmp.as_file().sync_all()?;
    crate::commit::install(tmp, &dest, expected_hash, base_hash, force)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// It can be brought back, unless that was not wanted.
    Deleted(Option<Trashed>),
    /// There is no file to delete here.
    Missing,
    /// It does not match the base, so it was left alone.
    Edited,
    /// No recycle bin would take it, so it was left alone.
    NoTrash,
}

/// Moves `root/rel` to the recycle bin if it still matches `base_hash`, and removes the folders
/// that this leaves empty. Only if it is `permanent` does it go without a recycle bin.
pub fn delete_atomic(
    root: &Path,
    rel: &str,
    base_hash: Option<Hash>,
    permanent: bool,
) -> Result<DeleteOutcome> {
    let dest = safe_join(root, rel)?;
    if !dest.try_exists()? {
        return Ok(DeleteOutcome::Missing);
    }
    if check_conflict(&dest, None, base_hash)?.is_some() {
        return Ok(DeleteOutcome::Edited);
    }
    let trashed = if permanent {
        fs::remove_file(&dest)?;
        None
    } else {
        let trashed = crate::trash::trash(&dest)?;
        if trashed.is_none() {
            return Ok(DeleteOutcome::NoTrash);
        }
        trashed
    };
    remove_empty_folders(root, &dest);
    Ok(DeleteOutcome::Deleted(trashed))
}

/// Brings a deleted file back to `root/rel`, never replacing another file.
pub fn restore_atomic(root: &Path, rel: &str, trashed: &Trashed) -> Result<()> {
    let dest = safe_join(root, rel)?;
    parent_in(root, &dest)?;
    let restored = trashed.restore(&dest);
    if restored.is_err() {
        remove_empty_folders(root, &dest);
    }
    restored
}

/// Removes the folders in `root` that `path` was the last thing in.
fn remove_empty_folders(root: &Path, path: &Path) {
    let mut folder = path.parent();
    // Stops at the first folder that still has something in it.
    while let Some(dir) = folder.filter(|dir| *dir != root && fs::remove_dir(dir).is_ok()) {
        folder = dir.parent();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameOutcome {
    Renamed,
    /// There is no file to rename here.
    Missing,
    /// Another file already has the new name.
    Occupied,
}

/// Gives `root/from` the name `root/to`, never replacing another file. Folders are created
/// as needed, and those left empty are removed.
pub fn rename_atomic(root: &Path, from: &str, to: &str) -> Result<RenameOutcome> {
    let source = safe_join(root, from)?;
    let dest = safe_join(root, to)?;
    let found = fs::symlink_metadata(&source).is_ok_and(|m| m.is_file());
    if fs::symlink_metadata(&dest).is_ok() {
        // Windows finds `Notes.md` under the name `notes.md` too.
        if !found || fs::canonicalize(&source)? != fs::canonicalize(&dest)? {
            return Ok(RenameOutcome::Occupied);
        }
        let mut path = root.to_path_buf();
        for (old, new) in from.split('/').zip(to.split('/')) {
            let current = path.join(old);
            path.push(new);
            if old != new {
                fs::rename(current, &path)?;
            }
        }
        return Ok(RenameOutcome::Renamed);
    }
    if !found {
        return Ok(RenameOutcome::Missing);
    }
    fs::create_dir_all(dest.parent().context("Missing parent directory")?)?;
    fs::rename(&source, &dest)?;
    remove_empty_folders(root, &source);
    Ok(RenameOutcome::Renamed)
}

/// Writes a non-clobbering conflict copy alongside `rel` (e.g. `main.conflict-a1b2.rs`).
/// Uses the copy that is already there if it has the same content.
pub fn write_conflict_copy(
    root: &Path,
    rel: &str,
    tag: &str,
    store: &Store,
    hash: Hash,
    size: u64,
) -> Result<String> {
    let normalized = normalize_rel_path(Path::new(rel))?;
    let p = Path::new(&normalized);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());
    let parent = p.parent().and_then(|s| s.to_str()).unwrap_or("");
    let clean_tag: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(12)
        .collect();
    let tag = if clean_tag.is_empty() { "peer" } else { &clean_tag };

    for attempt in 0..100u32 {
        let suffix = if attempt == 0 {
            format!("conflict-{tag}")
        } else {
            format!("conflict-{tag}-{attempt}")
        };
        let file_name = match ext {
            Some(e) => format!("{stem}.{suffix}.{e}"),
            None => format!("{stem}.{suffix}"),
        };
        let candidate_rel = if parent.is_empty() {
            file_name
        } else {
            format!("{parent}/{file_name}")
        };
        let dest = safe_join(root, &candidate_rel)?;
        if dest.exists() {
            if hash_file(&dest).is_ok_and(|(found, _, _)| found == hash) {
                return Ok(candidate_rel);
            }
            continue;
        }
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        store.save(hash, size, &dest)?;
        return Ok(candidate_rel);
    }
    bail!("Could not allocate conflict copy filename")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_apply_prevents_silent_overwrite_and_detects_conflicts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();

        let v1 = b"version one";
        let h1 = blake3::hash(v1);
        assert_eq!(
            apply_atomic_bytes(root, "src/app.txt", v1, h1, None, false)?,
            ApplyOutcome::Applied
        );
        // Re-applying identical content is a no-op
        assert_eq!(
            apply_atomic_bytes(root, "src/app.txt", v1, h1, None, false)?,
            ApplyOutcome::AlreadyCurrent
        );

        // Local edits file independently
        let local_edit = b"local divergent edit";
        let local_hash = blake3::hash(local_edit);
        fs::write(root.join("src/app.txt"), local_edit)?;

        // Remote sends v2 based on h1 -> must detect conflict, NOT overwrite!
        let v2 = b"remote divergent edit";
        let h2 = blake3::hash(v2);
        assert_eq!(
            apply_atomic_bytes(root, "src/app.txt", v2, h2, Some(h1), false)?,
            ApplyOutcome::Conflict {
                local_hash,
                local_size: local_edit.len() as u64,
            }
        );
        assert_eq!(fs::read(root.join("src/app.txt"))?, local_edit);

        // Explicit force resolution succeeds atomically
        assert_eq!(
            apply_atomic_bytes(root, "src/app.txt", v2, h2, Some(h1), true)?,
            ApplyOutcome::Applied
        );
        assert_eq!(fs::read(root.join("src/app.txt"))?, v2);
        Ok(())
    }

    #[test]
    fn renames_never_replace_another_file_and_tidy_up() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("docs/deep"))?;
        fs::write(root.join("docs/deep/a.md"), b"a")?;
        fs::write(root.join("taken.md"), b"mine")?;

        assert_eq!(
            rename_atomic(root, "docs/deep/a.md", "taken.md")?,
            RenameOutcome::Occupied
        );
        assert_eq!(fs::read(root.join("taken.md"))?, b"mine");
        assert_eq!(
            rename_atomic(root, "nothing.md", "taken.md")?,
            RenameOutcome::Occupied
        );
        assert_eq!(
            rename_atomic(root, "nothing.md", "new.md")?,
            RenameOutcome::Missing
        );
        assert_eq!(
            rename_atomic(root, "docs/deep/a.md", "notes/b.md")?,
            RenameOutcome::Renamed
        );
        assert_eq!(fs::read(root.join("notes/b.md"))?, b"a");
        assert!(!root.join("docs").exists());

        // Only the casing changes, of the folder as well as the file.
        assert_eq!(
            rename_atomic(root, "notes/b.md", "Notes/B.md")?,
            RenameOutcome::Renamed
        );
        let scan = scan_directory(root, &IgnoreRules::default())?;
        let names: Vec<_> = scan.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["Notes/B.md", "taken.md"]);
        assert!(rename_atomic(root, "taken.md", "../out.md").is_err());
        Ok(())
    }

    #[test]
    fn rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        assert!(safe_join(dir.path(), "../escape.txt").is_err());
        assert!(safe_join(dir.path(), "/abs/path.txt").is_err());
    }
}
