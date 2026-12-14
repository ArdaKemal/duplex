use crate::{IgnoreRules, Scan, ScannedFile, SuppressedWrites, WatchEvent, normalize_rel_path};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    io::ErrorKind,
    path::Path,
};

/// What a burst of events left behind.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Observed {
    /// Files and folders that now go by another name, oldest first.
    pub renamed: Vec<(String, String)>,
    /// Files that are new or may have changed.
    pub files: Vec<ScannedFile>,
    /// Files and folders that no longer exist.
    pub gone: Vec<String>,
}

enum Found {
    File,
    Folder,
    Nothing,
    Unreadable,
}

/// Follows links and finds names in any casing only to tell that this is not `path`.
fn look(root: &Path, path: &str) -> Found {
    let found = fs::canonicalize(root.join(path)).and_then(|full| Ok((fs::metadata(&full)?, full)));
    match found {
        Ok((meta, full)) => match full.strip_prefix(root).map(normalize_rel_path) {
            Ok(Ok(actual)) if actual == path && meta.is_dir() => Found::Folder,
            Ok(Ok(actual)) if actual == path && meta.is_file() => Found::File,
            _ => Found::Nothing,
        },
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Found::Nothing
        }
        Err(_) => Found::Unreadable,
    }
}

/// Whether something goes by exactly this name, in this casing. A project folder that is not
/// there at all tells nothing about its files, so they count as present.
pub fn is_present(root: &Path, path: &str) -> bool {
    !fs::canonicalize(root).is_ok_and(|root| matches!(look(&root, path), Found::Nothing))
}

/// Reads the state that `events` ended in. Each path is looked at once, however often it
/// changed, and what matters is what is there now.
pub fn observe(
    root: &Path,
    rules: &IgnoreRules,
    suppressed: &SuppressedWrites,
    events: impl IntoIterator<Item = WatchEvent>,
) -> Observed {
    let Ok(root) = fs::canonicalize(root) else {
        return Observed::default();
    };
    let mut renamed: Vec<(String, String)> = Vec::new();
    let mut touched = BTreeSet::new();
    for event in events {
        match event {
            WatchEvent::Changed(path) => {
                touched.insert(path);
            }
            WatchEvent::Renamed { from, to } => {
                // What changed inside a folder is now found under its new name.
                let inside = format!("{from}/");
                let moved: Vec<String> = touched
                    .range(inside.clone()..)
                    .map_while(|path| path.strip_prefix(&inside))
                    .map(|rest| format!("{to}/{rest}"))
                    .collect();
                touched.extend(moved);
                renamed.push((from, to));
            }
            WatchEvent::Rescan => {}
        }
    }
    renamed.dedup();
    // Programs that save through a second file put the first name back into use.
    renamed.retain(|(from, to)| {
        let left = matches!(look(&root, from), Found::Nothing);
        if !left || !matches!(look(&root, to), Found::Folder) {
            touched.extend([from.clone(), to.clone()]);
        }
        left
    });

    let mut observed = Observed {
        renamed,
        ..Observed::default()
    };
    let mut seen = HashSet::new();
    for path in touched {
        match look(&root, &path) {
            Found::File if !seen.contains(&path) => {
                if let Ok(file) = ScannedFile::read(&root.join(&path), path) {
                    seen.insert(file.path.clone());
                    observed.files.push(file);
                }
            }
            Found::Folder => {
                let mut scan = Scan::default();
                crate::manifest::scan_folder(&root, root.join(&path), rules, &mut scan);
                scan.files.retain(|file| seen.insert(file.path.clone()));
                observed.files.append(&mut scan.files);
            }
            Found::Nothing if !suppressed.should_ignore(&path, None) => observed.gone.push(path),
            _ => {}
        }
    }
    observed
        .files
        .retain(|file| !suppressed.should_ignore(&file.path, Some(file.hash)));
    observed
}
