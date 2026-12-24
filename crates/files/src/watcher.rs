use crate::{IgnoreRules, normalize_rel_path};
use anyhow::{Result, ensure};
use blake3::Hash;
use notify::{
    Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{ModifyKind, RenameMode},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

const SUPPRESS_TTL: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
struct SuppressedEntry {
    expected_hash: Option<Hash>,
    expires: Instant,
}

/// Tracks remote-applied writes/deletions so filesystem watcher callbacks caused by
/// our own remote sync application never trigger a synchronization loop.
#[derive(Clone, Default)]
pub struct SuppressedWrites(Arc<Mutex<HashMap<String, SuppressedEntry>>>);

impl SuppressedWrites {
    pub fn suppress_write(&self, rel: &str, hash: Hash) {
        let mut map = self.0.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, v| v.expires > now);
        map.insert(
            rel.to_owned(),
            SuppressedEntry {
                expected_hash: Some(hash),
                expires: now + SUPPRESS_TTL,
            },
        );
    }

    pub fn suppress_delete(&self, rel: &str) {
        let mut map = self.0.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, v| v.expires > now);
        map.insert(
            rel.to_owned(),
            SuppressedEntry {
                expected_hash: None,
                expires: now + SUPPRESS_TTL,
            },
        );
    }

    pub fn should_ignore(&self, rel: &str, current_hash: Option<Hash>) -> bool {
        let mut map = self.0.lock().unwrap();
        let now = Instant::now();
        let Some(entry) = map.get(rel) else {
            return false;
        };
        if entry.expires <= now {
            map.remove(rel);
            return false;
        }
        if entry.expected_hash == current_hash {
            true
        } else {
            // Disk diverged from the remote-applied content; let local change through.
            map.remove(rel);
            false
        }
    }
}

/// Says where to look, not what is there. [`observe`](crate::observe) finds that out once
/// a burst of events is over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// A file or folder appeared, changed or went away.
    Changed(String),
    /// A file or folder got another name.
    Renamed { from: String, to: String },
    /// Events may have been missed, so only a full scan tells what changed.
    Rescan,
}

pub struct ProjectWatcher {
    _watcher: RecommendedWatcher,
    root: PathBuf,
    rules: Arc<RwLock<IgnoreRules>>,
    suppressed: SuppressedWrites,
}

impl ProjectWatcher {
    pub fn start(
        root: PathBuf,
        rules: IgnoreRules,
        on_event: impl Fn(WatchEvent) + Send + 'static,
    ) -> Result<Self> {
        ensure!(root.is_dir(), "Project directory does not exist");
        let rules = Arc::new(RwLock::new(rules));
        let cb_root = root.clone();
        let cb_rules = rules.clone();
        // The old name arrives first, in an event of its own.
        let mut old_name: Option<String> = None;
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else { return };
            if event.need_rescan() {
                return on_event(WatchEvent::Rescan);
            }
            let rules = cb_rules.read().unwrap();
            let relative =
                |full: &Path| normalize_rel_path(full.strip_prefix(&cb_root).ok()?).ok();
            let changed = |full: &Path, folder: bool| {
                if let Some(path) = relative(full).filter(|p| !rules.is_excluded(p, folder)) {
                    on_event(WatchEvent::Changed(path));
                }
            };
            let renamed = |from: Option<String>, full: &Path| {
                let folder = full.is_dir();
                let visible = |path: &String| !rules.is_excluded(path, folder);
                match (from.filter(visible), relative(full).filter(visible)) {
                    (Some(from), Some(to)) => on_event(WatchEvent::Renamed { from, to }),
                    (_, Some(to)) => on_event(WatchEvent::Changed(to)),
                    _ => {}
                }
            };
            match (event.kind, event.paths.as_slice()) {
                (EventKind::Modify(ModifyKind::Name(RenameMode::From)), [path]) => {
                    old_name = relative(path);
                    changed(path, false);
                }
                (EventKind::Modify(ModifyKind::Name(RenameMode::To)), [path]) => {
                    renamed(old_name.take(), path);
                }
                (EventKind::Modify(ModifyKind::Name(RenameMode::Both)), [from, to]) => {
                    renamed(relative(from), to);
                }
                (EventKind::Modify(ModifyKind::Name(_)) | EventKind::Create(_), paths) => {
                    for path in paths {
                        changed(path, path.is_dir());
                    }
                }
                // A folder only reports that something in it did.
                (EventKind::Modify(_) | EventKind::Remove(_), paths) => {
                    for path in paths.iter().filter(|path| !path.is_dir()) {
                        changed(path, false);
                    }
                }
                _ => {}
            }
        })?;
        watcher.watch(&root, RecursiveMode::Recursive)?;
        Ok(Self {
            _watcher: watcher,
            root,
            rules,
            suppressed: SuppressedWrites::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn suppressed(&self) -> SuppressedWrites {
        self.suppressed.clone()
    }

    pub fn update_rules(&self, rules: IgnoreRules) {
        *self.rules.write().unwrap() = rules;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Observed, Store, apply_atomic_bytes, apply_atomic_from_store, observe, scan_directory,
        write_conflict_copy,
    };
    use std::{collections::HashSet, fs, sync::mpsc};

    struct Watch {
        root: PathBuf,
        rules: IgnoreRules,
        watcher: ProjectWatcher,
        events: mpsc::Receiver<WatchEvent>,
    }

    impl Watch {
        fn start(root: &Path, patterns: &[&str]) -> Result<Self> {
            let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
            let rules = IgnoreRules::new(&patterns)?;
            let (tx, events) = mpsc::channel();
            let watcher = ProjectWatcher::start(root.to_owned(), rules.clone(), move |event| {
                let _ = tx.send(event);
            })?;
            Ok(Self {
                root: root.to_owned(),
                rules,
                watcher,
                events,
            })
        }

        /// Everything reported until the folder has been quiet for a moment.
        fn settle(&self) -> Observed {
            let mut events = Vec::new();
            while let Ok(event) = self.events.recv_timeout(Duration::from_millis(500)) {
                events.push(event);
            }
            observe(&self.root, &self.rules, &self.watcher.suppressed(), events)
        }
    }

    fn paths(observed: &Observed) -> HashSet<&str> {
        observed.files.iter().map(|f| f.path.as_str()).collect()
    }

    fn renamed(from: &str, to: &str) -> Vec<(String, String)> {
        vec![(from.to_owned(), to.to_owned())]
    }

    #[test]
    fn files_still_being_written_are_never_reported() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = tempfile::tempdir()?;
        let root = dir.path();
        let store = Store::new(cache.path().to_path_buf());
        // Replaces the default patterns, as any project can.
        let watch = Watch::start(root, &["*.log"])?;

        let mut expected = HashSet::new();
        for i in 0..24u8 {
            let bytes = vec![i; 200_000];
            let (hash, size) = store.import_reader(bytes.as_slice())?;
            let (created, fetched, saved) = (
                format!("{i}.txt"),
                format!("in/{i}.bin"),
                format!("saved-{i}.bin"),
            );
            apply_atomic_bytes(root, &created, &bytes, hash, None, true)?;
            apply_atomic_from_store(root, &fetched, &store, hash, size, None, true)?;
            store.save(hash, size, &root.join(&saved))?;
            let copy = write_conflict_copy(root, &created, "peer", &store, hash, size)?;
            expected.extend([created, fetched, saved, copy]);
        }
        // What a crash in the middle of a write leaves behind.
        fs::write(
            root.join("in").join(format!("{}crash", crate::TEMP_PREFIX)),
            b"half",
        )?;

        let expected: HashSet<_> = expected.iter().map(String::as_str).collect();
        let observed = watch.settle();
        assert_eq!(paths(&observed), expected);
        assert!(observed.renamed.is_empty() && observed.gone.is_empty());
        let scan = scan_directory(root, &watch.rules)?;
        let scanned: HashSet<_> = scan.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(scanned, expected);
        Ok(())
    }

    #[test]
    fn watcher_respects_exclusions_and_prevents_remote_sync_loops() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let watch = Watch::start(root, &["*.tmp", "ignored_dir/"])?;

        let remote = b"from remote peer";
        let hash = blake3::hash(remote);
        watch.watcher.suppressed().suppress_write("synced.txt", hash);
        apply_atomic_bytes(root, "synced.txt", remote, hash, None, true)?;
        fs::write(root.join("scratch.tmp"), b"temp")?;
        fs::create_dir_all(root.join("ignored_dir"))?;
        fs::write(root.join("ignored_dir/secret.txt"), b"skip")?;
        fs::write(root.join("hello.rs"), b"edited locally")?;

        let observed = watch.settle();
        assert_eq!(paths(&observed), HashSet::from(["hello.rs"]));
        assert_eq!(observed.files[0].hash, blake3::hash(b"edited locally"));
        Ok(())
    }

    /// macOS reports both names, but not that they belong together. Whoever records this
    /// recognizes the files by their content.
    #[cfg(target_os = "macos")]
    #[test]
    fn renames_leave_the_old_name_gone_and_the_files_under_the_new_one() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("docs/deep"))?;
        fs::write(root.join("a.txt"), b"a")?;
        fs::write(root.join("docs/deep/b.txt"), b"b")?;
        let watch = Watch::start(root, &["*.log"])?;
        // Changes from just before the start may still be reported.
        watch.settle();

        for (from, to, file) in [
            ("a.txt", "b.txt", "b.txt"),
            ("docs", "notes", "notes/deep/b.txt"),
        ] {
            fs::rename(root.join(from), root.join(to))?;
            let observed = watch.settle();
            assert!(observed.renamed.is_empty(), "{observed:?}");
            assert!(observed.gone.iter().any(|path| path == from), "{observed:?}");
            assert!(paths(&observed).contains(file), "{observed:?}");
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn renames_of_files_and_folders_are_one_event_each() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("docs/deep"))?;
        fs::write(root.join("a.txt"), b"a")?;
        fs::write(root.join("docs/deep/b.txt"), b"b")?;
        let watch = Watch::start(root, &["*.log"])?;

        fs::rename(root.join("a.txt"), root.join("b.txt"))?;
        let observed = watch.settle();
        assert_eq!(observed.renamed, renamed("a.txt", "b.txt"));
        assert_eq!(paths(&observed), HashSet::from(["b.txt"]));

        fs::rename(root.join("docs"), root.join("notes"))?;
        let observed = watch.settle();
        assert_eq!(observed.renamed, renamed("docs", "notes"));
        // Its files did not change, so none of them is read again.
        assert!(observed.files.is_empty());

        #[cfg(windows)]
        {
            fs::rename(root.join("notes"), root.join("Notes"))?;
            assert_eq!(watch.settle().renamed, renamed("notes", "Notes"));
            fs::rename(root.join("Notes"), root.join("notes"))?;
            watch.settle();
        }

        // The file changed just before its folder got a new name.
        fs::write(root.join("notes/deep/b.txt"), b"edited")?;
        fs::rename(root.join("notes"), root.join("text"))?;
        let observed = watch.settle();
        assert_eq!(observed.renamed, renamed("notes", "text"));
        assert_eq!(paths(&observed), HashSet::from(["text/deep/b.txt"]));

        // Out of sight, then back into it.
        fs::rename(root.join("b.txt"), root.join("b.log"))?;
        let observed = watch.settle();
        assert_eq!(observed.gone, ["b.txt"]);
        assert!(observed.renamed.is_empty() && observed.files.is_empty());
        fs::rename(root.join("b.log"), root.join("b.txt"))?;
        let observed = watch.settle();
        assert!(observed.renamed.is_empty());
        assert_eq!(paths(&observed), HashSet::from(["b.txt"]));
        Ok(())
    }

    #[test]
    fn saving_through_other_names_is_not_a_rename() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(root.join("a.txt"), b"old")?;
        let watch = Watch::start(root, &["*.log"])?;

        // Moves the old version aside, writes the new one, then drops the old one.
        fs::rename(root.join("a.txt"), root.join("a.bak"))?;
        fs::write(root.join("a.txt"), b"new")?;
        fs::remove_file(root.join("a.bak"))?;
        let observed = watch.settle();
        assert!(observed.renamed.is_empty());
        assert_eq!(paths(&observed), HashSet::from(["a.txt"]));
        assert_eq!(observed.files[0].hash, blake3::hash(b"new"));
        Ok(())
    }

    #[test]
    fn folders_that_arrive_whole_are_looked_into() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(outside.path().join("pack/deep"))?;
        fs::write(outside.path().join("pack/deep/a.txt"), b"a")?;
        let watch = Watch::start(root, &["*.log"])?;

        fs::rename(outside.path().join("pack"), root.join("pack"))?;
        assert_eq!(paths(&watch.settle()), HashSet::from(["pack/deep/a.txt"]));
        fs::rename(root.join("pack"), outside.path().join("pack"))?;
        assert_eq!(watch.settle().gone, ["pack"]);
        Ok(())
    }
}
