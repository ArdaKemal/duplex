use crate::design::confirm_alert;
use super::*;
use crate::watching::ScanRequest;
use duplex_chat::{Chat, Pin, ProjectFile};
use duplex_core::{PeerId, PinId, Project, ProjectId};
use duplex_files::{
    ApplyOutcome, Hash, IgnoreRules, Observed, ProjectWatcher, RenameOutcome, SuppressedWrites,
    WatchEvent, apply_atomic_from_store, delete_atomic, hash_file, rename_atomic, safe_join,
};
use duplex_sync::Progress;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

struct Watched {
    root: PathBuf,
    exclusions: Vec<String>,
    watcher: ProjectWatcher,
}

/// Workspace name, projects, files per project, contributors per project, and what is pinned
/// to the workspace (`None`) and to each project.
pub type Snapshot = (
    String,
    Vec<Project>,
    HashMap<ProjectId, Vec<ProjectFile>>,
    HashMap<ProjectId, Vec<PeerId>>,
    HashMap<Option<ProjectId>, Vec<Pin>>,
);

/// Totals of a project's current files, counted once per snapshot.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ProjectStats {
    pub files: usize,
    pub bytes: u64,
    pub conflicts: usize,
    /// Known files whose contents have not been fetched yet.
    pub remote: usize,
}

impl ProjectStats {
    fn count(files: &[ProjectFile]) -> Self {
        let mut stats = Self::default();
        for file in files.iter().filter(|f| !f.deleted) {
            stats.files += 1;
            stats.bytes += file.size;
            if file.conflict.is_some() {
                stats.conflicts += 1;
            } else if !file.cached {
                stats.remote += 1;
            }
        }
        stats
    }
}

pub struct Transfer {
    pub label: String,
    /// Stays the same when the file gets another name.
    id: u64,
    _task: Task<()>,
}

pub struct ProjectSync {
    pub workspace_name: String,
    pub projects: Vec<Project>,
    pub selected: Option<ProjectId>,
    pub files: HashMap<ProjectId, Vec<ProjectFile>>,
    pub contributors: HashMap<ProjectId, Vec<PeerId>>,
    pins: HashMap<Option<ProjectId>, Vec<Pin>>,
    /// Everyone who has contributed to any project.
    pub known_peers: Vec<PeerId>,
    /// Advances with every snapshot, so views can cache what they derive from one.
    pub revision: u64,
    stats: HashMap<ProjectId, ProjectStats>,
    pub transfers: HashMap<(ProjectId, String), Transfer>,
    last_transfer: u64,
    /// Conflicts that someone has decided on, until that is done.
    pub settling: HashSet<(ProjectId, String)>,
    /// Peer set and file hashes covered by the last source probe.
    source_peers: HashSet<PeerId>,
    sourced_hashes: HashSet<Hash>,
    /// Snapshot revision at the last probe, so unchanged files skip
    /// rebuilding the wanted set on every presence update.
    source_revision: u64,
    probe_task: Option<Task<()>>,
    /// Projects whose folder cannot be found on disk right now. Their files
    /// stay listed from the database; only the local copies are gone.
    missing_folders: HashSet<ProjectId>,
    watchers: HashMap<ProjectId, Watched>,
    watch_tx: async_channel::Sender<(ProjectId, WatchEvent)>,
    scan_tx: async_channel::Sender<ScanRequest>,
}

impl ProjectSync {
    pub fn new(
        snapshot: Snapshot,
        watch_tx: async_channel::Sender<(ProjectId, WatchEvent)>,
        scan_tx: async_channel::Sender<ScanRequest>,
    ) -> Self {
        let mut sync = Self {
            workspace_name: String::new(),
            projects: Vec::new(),
            selected: None,
            files: HashMap::new(),
            contributors: HashMap::new(),
            pins: HashMap::new(),
            known_peers: Vec::new(),
            revision: 0,
            stats: HashMap::new(),
            transfers: HashMap::new(),
            last_transfer: 0,
            settling: HashSet::new(),
            source_peers: HashSet::new(),
            sourced_hashes: HashSet::new(),
            source_revision: 0,
            probe_task: None,
            missing_folders: HashSet::new(),
            watchers: HashMap::new(),
            watch_tx,
            scan_tx,
        };
        sync.apply(snapshot);
        sync
    }

    pub fn apply(&mut self, snapshot: Snapshot) {
        let (workspace_name, projects, files, contributors, pins) = snapshot;
        // Refreshes reload the snapshot even when a chat or governance
        // update changed nothing here. Keeping the revision still lets
        // row/conflict caches skip their rebuilds.
        if workspace_name == self.workspace_name
            && projects.len() == self.projects.len()
            && projects.iter().zip(&self.projects).all(|(a, b)| {
                a.id == b.id
                    && a.name == b.name
                    && a.badge == b.badge
                    && a.root_dir == b.root_dir
                    && a.exclusions == b.exclusions
            })
            && files == self.files
            && contributors == self.contributors
            && pins == self.pins
        {
            return;
        }
        self.workspace_name = workspace_name;
        self.projects = projects;
        self.files = files;
        self.contributors = contributors;
        self.pins = pins;
        self.stats = self
            .files
            .iter()
            .map(|(id, files)| (*id, ProjectStats::count(files)))
            .collect();
        let mut seen = HashSet::new();
        self.known_peers = self
            .projects
            .iter()
            .filter_map(|p| self.contributors.get(&p.id))
            .flatten()
            .copied()
            .filter(|peer| seen.insert(*peer))
            .collect();
        self.revision += 1;

        let renamed: Vec<_> = self
            .transfers
            .keys()
            .filter_map(|(project, path)| {
                let to = self.renamed(*project, path)?;
                Some((*project, path.clone(), to.to_owned()))
            })
            .collect();
        for (project, from, to) in renamed {
            if let Some(transfer) = self.transfers.remove(&(project, from)) {
                self.transfers.insert((project, to), transfer);
            }
        }
    }

    /// What is pinned to a project, or to the workspace itself, in order.
    pub fn pins(&self, scope: Option<ProjectId>) -> &[Pin] {
        self.pins.get(&scope).map_or(&[], Vec::as_slice)
    }

    pub fn pin(&self, id: PinId) -> Option<&Pin> {
        self.pins.values().flatten().find(|pin| pin.id == id)
    }

    pub fn file(&self, project: ProjectId, path: &str) -> Option<&ProjectFile> {
        // The database sorts them by path, byte by byte.
        let files = self.files.get(&project)?;
        let at = files.binary_search_by(|f| f.path.as_str().cmp(path)).ok()?;
        Some(&files[at])
    }

    /// The name that a renamed file goes by now.
    pub fn renamed(&self, project: ProjectId, path: &str) -> Option<&str> {
        let mut file = self.file(project, path).filter(|f| f.deleted)?;
        // Names can go round in circles.
        for _ in 0..16 {
            file = self.file(project, file.moved_to.as_deref()?)?;
            if !file.deleted {
                return Some(&file.path);
            }
        }
        None
    }

    /// The file that a transfer is for, unless it was stopped.
    fn transfer_target(&self, id: u64) -> Option<(ProjectId, String)> {
        let mut transfers = self.transfers.iter();
        let (key, _) = transfers.find(|(_, transfer)| transfer.id == id)?;
        Some(key.clone())
    }

    /// Has the file or folder looked at as if it had just changed.
    pub fn look_again(&self, project: ProjectId, path: String) {
        let _ = self.watch_tx.try_send((project, WatchEvent::Changed(path)));
    }

    pub fn request_scan(&self, project: ProjectId, asked: bool) {
        let _ = self.scan_tx.try_send((project, asked));
    }

    pub fn stats(&self, project: ProjectId) -> ProjectStats {
        self.stats.get(&project).copied().unwrap_or_default()
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The open project, or else the first by name: which one that is must not depend on how
    /// people arrange the projects.
    pub fn selected_project(&self) -> Option<&Project> {
        let name = |p: &&Project| p.name.to_ascii_lowercase();
        self.selected
            .and_then(|id| self.project(id))
            .or_else(|| self.projects.iter().min_by_key(name))
    }

    pub fn suppressed(&self, project: ProjectId) -> Option<SuppressedWrites> {
        self.watchers.get(&project).map(|w| w.watcher.suppressed())
    }

    /// Whether the project's folder is currently missing from disk.
    pub fn folder_missing(&self, project: ProjectId) -> bool {
        self.missing_folders.contains(&project)
    }

    /// Records the folder being gone or back; true when that is a change.
    pub fn set_folder_missing(&mut self, project: ProjectId, missing: bool) -> bool {
        if missing {
            self.missing_folders.insert(project)
        } else {
            self.missing_folders.remove(&project)
        }
    }

    /// The test scheduler does not allow events from the watcher's own thread.
    #[cfg(test)]
    pub fn ignore_watchers(&mut self) {
        // Closing the old channels would be such an event as well.
        std::mem::forget(std::mem::replace(&mut self.watch_tx, async_channel::unbounded().0));
        std::mem::forget(std::mem::replace(&mut self.scan_tx, async_channel::unbounded().0));
        self.watchers.clear();
    }

    pub fn sync_watchers(&mut self) -> Option<String> {
        let active_ids: HashSet<ProjectId> = self.projects.iter().map(|p| p.id).collect();
        self.watchers.retain(|id, _| active_ids.contains(id));
        self.missing_folders.retain(|id| active_ids.contains(id));

        let mut error = None;
        for proj in &self.projects {
            let Some(root_str) = proj.root_dir.as_deref() else {
                self.watchers.remove(&proj.id);
                self.missing_folders.remove(&proj.id);
                continue;
            };
            let root = PathBuf::from(root_str);
            if !root.is_dir() {
                self.watchers.remove(&proj.id);
                if self.missing_folders.insert(proj.id) && error.is_none() {
                    error = Some(format!("Project folder missing: {}", proj.name));
                }
                continue;
            }
            self.missing_folders.remove(&proj.id);
            let rules = match IgnoreRules::new(&proj.exclusions) {
                Ok(r) => r,
                Err(e) => {
                    error = Some(format!("Invalid exclusion pattern in {}: {e}", proj.name));
                    continue;
                }
            };
            if let Some(existing) = self.watchers.get_mut(&proj.id) {
                if existing.root == root {
                    if existing.exclusions != proj.exclusions {
                        existing.watcher.update_rules(rules);
                        existing.exclusions = proj.exclusions.clone();
                    }
                    continue;
                }
            }
            let tx = self.watch_tx.clone();
            let scan_tx = self.scan_tx.clone();
            let pid = proj.id;
            match ProjectWatcher::start(root.clone(), rules, move |ev| {
                let _ = match ev {
                    WatchEvent::Rescan => scan_tx.try_send((pid, false)).is_ok(),
                    ev => tx.try_send((pid, ev)).is_ok(),
                };
            }) {
                Ok(watcher) => {
                    // Whatever happened before now went unnoticed.
                    self.request_scan(pid, false);
                    self.watchers.insert(
                        proj.id,
                        Watched {
                            root,
                            exclusions: proj.exclusions.clone(),
                            watcher,
                        },
                    );
                }
                Err(e) => {
                    error = Some(format!("Watch failed for {}: {e}", proj.name));
                }
            }
        }
        error
    }
}

pub fn load_project_snapshot(db: &Chat) -> anyhow::Result<Snapshot> {
    let workspace_name = db.workspace_name()?;
    let projects = db.projects()?;
    let mut files = HashMap::with_capacity(projects.len());
    let mut contributors = HashMap::with_capacity(projects.len());
    for proj in &projects {
        files.insert(proj.id, db.project_files(proj.id)?);
        contributors.insert(proj.id, db.project_contributors(proj.id)?);
    }
    let mut pins: HashMap<_, Vec<Pin>> = HashMap::new();
    for pin in db.pins()? {
        pins.entry(pin.project).or_default().push(pin);
    }
    Ok((workspace_name, projects, files, contributors, pins))
}

impl View {
    pub fn open_project_folder(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(dir) = self.sync.project(project).and_then(|p| p.root_dir.clone()) else {
            return;
        };
        let path = PathBuf::from(&dir);
        if let Err(e) = std::fs::create_dir_all(&path) {
            self.error = Some(format!("Could not open folder: {e}"));
            cx.notify();
            return;
        }
        if let Err(e) = crate::settings::open_path(&path) {
            self.error = Some(format!("Could not open folder: {e}"));
            cx.notify();
        }
    }

    pub fn create_project_file(
        &mut self,
        project: ProjectId,
        raw_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rel = match duplex_files::normalize_rel_path(Path::new(raw_name.trim())) {
            Ok(p) => p,
            Err(_) => {
                self.error =
                    Some("Enter a valid relative filename (e.g. notes.md or src/app.rs)".into());
                cx.notify();
                return;
            }
        };
        if self.sync.file(project, &rel).is_some_and(|f| !f.deleted) {
            self.board_ui.creating_file = None;
            self.open_file_in_editor(project, rel, window, cx);
            return;
        }
        let Some(root_dir) = self.sync.project(project).and_then(|p| p.root_dir.clone()) else {
            return;
        };
        let suppressed = self.sync.suppressed(project);
        let changes = self.changes.clone();
        let open_rel = rel.clone();
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                let root = Path::new(&root_dir);
                std::fs::create_dir_all(root)?;
                let dest = safe_join(root, &rel)?;
                if !dest.exists() {
                    let empty: &[u8] = b"";
                    let hash = duplex_files::hash_bytes(empty);
                    if let Some(sup) = suppressed {
                        sup.suppress_write(&rel, hash);
                    }
                    duplex_files::apply_atomic_bytes(root, &rel, empty, hash, None, false)?;
                }
                let (h, s, m) = hash_file(&dest)?;
                db.files.import(&dest)?;
                db.record_local_file(project, &rel, h, s, m, false)?;
                changes.wake();
                Ok(())
            },
            move |this, created, window, cx| match created {
                Ok(()) => {
                    this.board_ui.creating_file = None;
                    this.run(Command::Refresh, window, cx);
                    this.open_file_in_editor(project, open_rel, window, cx);
                }
                Err(e) => this.error = Some(format!("Could not create file: {e}")),
            },
        );
    }

    /// Renames a file within its folder, on this disk and for everyone.
    pub fn rename_project_file(
        &mut self,
        project: ProjectId,
        from: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have changed while the name was being typed.
        let settling = self.sync.settling.contains(&(project, from.clone()));
        let renamable = self
            .sync
            .file(project, &from)
            .is_some_and(|f| !f.deleted && f.cached && f.conflict.is_none());
        let Some((root, rules)) = self.folder(project).filter(|_| renamable && !settling) else {
            return;
        };
        let raw = match from.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name.to_owned(),
        };
        let Ok(to) = duplex_files::normalize_rel_path(Path::new(&raw)) else {
            self.error = Some("Enter a valid file name".into());
            return;
        };
        if to == from {
            return;
        }
        // An ignored name would delete the file for everyone else.
        if rules.is_excluded(&to, false) {
            self.error = Some(format!("{to} is ignored in this project"));
            return;
        }
        // It can be taken by a file that was not downloaded yet.
        if self.sync.file(project, &to).is_some_and(|f| !f.deleted) {
            self.error = Some(format!("{to} already exists"));
            return;
        }
        let changes = self.changes.clone();
        let (old, new) = (from.clone(), to.clone());
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                match rename_atomic(&root, &old, &new)? {
                    RenameOutcome::Renamed => {}
                    RenameOutcome::Missing => anyhow::bail!("it is no longer on disk"),
                    RenameOutcome::Occupied => anyhow::bail!("{new} already exists"),
                }
                let observed = Observed {
                    renamed: vec![(old, new)],
                    ..Observed::default()
                };
                if db.record_observed(project, &observed)?.published > 0 {
                    changes.wake();
                }
                Ok(())
            },
            move |this, renamed, window, cx| {
                if let Err(e) = renamed {
                    this.error = Some(format!("Could not rename {from}: {e}"));
                    this.sync.look_again(project, from);
                }
                // Edits that were not recorded yet moved along.
                this.sync.look_again(project, to);
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Asks before deleting a file for everyone, then removes the local copy
    /// and publishes the deletion. A copy that changed on disk since it was
    /// last synced is left alone so its edits can sync first.
    pub fn delete_project_file(
        &mut self,
        project: ProjectId,
        file: ProjectFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self
            .editor
            .as_ref()
            .is_some_and(|ed| ed.project_id == project && ed.path == file.path && ed.dirty);
        let message = if dirty {
            format!(
                "Discard unsaved changes and delete {} for everyone?",
                file.path
            )
        } else {
            format!("Delete {} for everyone?", file.path)
        };
        confirm_alert(
            window,
            cx,
            message,
            None,
            "Delete",
            true,
            move |v, w, cx| v.delete_project_file_now(project, file.clone(), w, cx),
        );
    }

    fn delete_project_file_now(
        &mut self,
        project: ProjectId,
        file: ProjectFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .sync
            .file(project, &file.path)
            .filter(|f| !f.deleted)
            .is_none()
        {
            return;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|ed| ed.project_id == project && ed.path == file.path)
        {
            self.editor = None;
            if self.panes.detail == Some(panes::Detail::File) {
                self.close_detail(cx);
            }
        }
        if self
            .opening_file
            .as_ref()
            .is_some_and(|(id, path)| *id == project && *path == file.path)
        {
            self.opening_file = None;
        }
        self.sync.transfers.remove(&(project, file.path.clone()));

        let root_dir = self.sync.project(project).and_then(|p| p.root_dir.clone());
        let suppressed = self.sync.suppressed(project);
        let changes = self.changes.clone();
        let rel = file.path.clone();
        let report = rel.clone();
        let (hash, size, modified, base_hash) =
            (file.hash, file.size, file.modified, file.base_hash);
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                if let Some(root) = root_dir {
                    if let Some(sup) = &suppressed {
                        sup.suppress_delete(&rel);
                    }
                    match delete_atomic(Path::new(&root), &rel, base_hash, false)? {
                        ApplyOutcome::Conflict { .. } => {
                            anyhow::bail!("{rel} changed on disk; let it sync, then delete again");
                        }
                        _ => {}
                    }
                }
                if db.record_local_file(project, &rel, hash, size, modified, true)? {
                    changes.wake();
                }
                Ok(())
            },
            move |this, deleted, window, cx| {
                match deleted {
                    Ok(()) => {}
                    Err(e) => {
                        this.sync.look_again(project, report.clone());
                        this.error = Some(format!("Could not delete {report}: {e}"));
                    }
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Asks before deleting a project for everyone. The folder itself stays
    /// on disk; peers keep their copies too, as with file deletions.
    pub fn delete_project(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.sync.project(project) else {
            return;
        };
        let (id, name) = (found.id, found.name.clone());
        confirm_alert(
            window,
            cx,
            format!("Delete {name} for everyone?"),
            Some("Its files stay in the project folder.".into()),
            "Delete",
            true,
            move |v, w, cx| v.delete_project_now(id, w, cx),
        );
    }

    fn delete_project_now(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sync.project(project).is_none() {
            return;
        }
        let fallback = if self.current().project == Some(project) {
            self.channels
                .iter()
                .find(|c| c.project.is_none() && c.is_default)
                .or_else(|| self.channels.iter().find(|c| c.project.is_none()))
                .map(|c| c.id)
        } else {
            None
        };
        if self.sync.selected == Some(project) {
            self.sync.selected = None;
            self.board_ui.active_category = None;
        }
        if self
            .board_ui
            .editing_project
            .as_ref()
            .is_some_and(|(id, _, _)| *id == project)
        {
            self.board_ui.editing_project = None;
        }
        if self
            .board_ui
            .editing_exclusions
            .as_ref()
            .is_some_and(|(id, _, _)| *id == project)
        {
            self.board_ui.editing_exclusions = None;
        }
        if self
            .board_ui
            .creating_file
            .as_ref()
            .is_some_and(|(id, _, _)| *id == project)
        {
            self.board_ui.creating_file = None;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|ed| ed.project_id == project)
        {
            self.editor = None;
            if self.panes.detail == Some(panes::Detail::File) {
                self.close_detail(cx);
            }
        }
        if self
            .opening_file
            .as_ref()
            .is_some_and(|(id, _)| *id == project)
        {
            self.opening_file = None;
        }
        if self.current().project == Some(project) {
            self.inspector = None;
        }
        self.sync.transfers.retain(|(pid, _), _| *pid != project);
        self.sync.settling.retain(|(pid, _)| *pid != project);

        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                if db.delete_project(project)? {
                    changes.wake();
                }
                Ok(())
            },
            move |this, deleted, window, cx| {
                if let Err(e) = deleted {
                    this.error = Some(format!("Could not delete project: {e}"));
                }
                // Back to the board, whatever was open for the deleted project.
                if let Some(channel) = fallback {
                    this.active = channel;
                    this.inspector = None;
                }
                this.screen = Screen::Board;
                this.panes.detail = None;
                this.panes.active = panes::Pane::L0;
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    pub fn import_dropped_project_files(
        &mut self,
        project: ProjectId,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root_dir) = self.sync.project(project).and_then(|p| p.root_dir.clone()) else {
            return;
        };
        let suppressed = self.sync.suppressed(project);
        let store = self.files.store.clone();
        // The copying can take a while, and needs no database.
        let copy = cx.background_executor().spawn(async move {
            let mut copied = Vec::new();
            let result = (|| -> anyhow::Result<()> {
                let root = Path::new(&root_dir);
                std::fs::create_dir_all(root)?;
                for src in paths {
                    if !src.is_file() {
                        continue;
                    }
                    let Some(fname) = src.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let (hash, size) = store.import(&src)?;
                    if let Some(sup) = &suppressed {
                        sup.suppress_write(fname, hash);
                    }
                    if let ApplyOutcome::Conflict { .. } =
                        apply_atomic_from_store(root, fname, &store, hash, size, None, false)?
                    {
                        anyhow::bail!("{fname} already exists with different contents");
                    }
                    let (hash, size, modified) = hash_file(&safe_join(root, fname)?)?;
                    copied.push((fname.to_owned(), hash, size, modified));
                }
                Ok(())
            })();
            (copied, result)
        });
        let changes = self.changes.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let (copied, result) = copy.await;
            weak.update_in(cx, |this, window, cx| {
                this.with_db(
                    window,
                    cx,
                    move |db| {
                        let mut published = false;
                        for (path, hash, size, modified) in copied {
                            published |=
                                db.record_local_file(project, &path, hash, size, modified, false)?;
                        }
                        if published {
                            changes.wake();
                        }
                        result
                    },
                    |this, result, window, cx| {
                        if let Err(e) = result {
                            this.error = Some(format!("Import failed: {e}"));
                        }
                        this.run(Command::Refresh, window, cx);
                    },
                );
            })
            .ok();
        })
        .detach();
    }

    pub fn save_project_exclusions(
        &mut self,
        project: ProjectId,
        raw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rules = match IgnoreRules::from_csv(&raw) {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(format!("Invalid exclusion pattern: {e}"));
                cx.notify();
                return;
            }
        };
        let patterns = rules.patterns().to_vec();
        self.with_db(
            window,
            cx,
            move |db| db.set_project_exclusions(project, &patterns),
            |this, saved, window, cx| {
                match saved {
                    Ok(()) => this.board_ui.editing_exclusions = None,
                    Err(e) => this.error = Some(e.to_string()),
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Whether the content can be had right now.
    pub fn is_available(&self, file: &ProjectFile) -> bool {
        file.stored || self.changes.available(file.author, file.hash)
    }

    /// Asks online peers who has the not-yet-stored project files, so a file
    /// whose last author is offline can still be fetched from a teammate.
    pub fn check_project_sources(&mut self, cx: &mut Context<Self>) {
        let peers: HashSet<PeerId> = self.changes.online_peers().into_iter().collect();
        // Files only change with a snapshot, so the same peers at the same
        // revision were already probed for exactly this wanted set.
        if peers.is_empty()
            || (peers == self.sync.source_peers
                && self.sync.source_revision == self.sync.revision)
        {
            return;
        }
        let wanted: HashSet<Hash> = self
            .sync
            .files
            .values()
            .flatten()
            .filter(|f| !f.stored && !f.deleted)
            .map(|f| f.hash)
            .chain(
                self.sync
                    .pins
                    .values()
                    .flatten()
                    .filter(|pin| !pin.stored)
                    .filter_map(|pin| pins::content(&pin.item))
                    .map(|(hash, _)| hash),
            )
            .collect();
        if wanted.is_empty() {
            self.sync.source_peers = peers;
            self.sync.sourced_hashes.clear();
            self.sync.source_revision = self.sync.revision;
            return;
        }
        if peers == self.sync.source_peers && wanted.is_subset(&self.sync.sourced_hashes) {
            self.sync.source_revision = self.sync.revision;
            return;
        }
        self.sync.source_peers = peers;
        self.sync.sourced_hashes = wanted.clone();
        self.sync.source_revision = self.sync.revision;
        let hashes: Vec<_> = wanted.into_iter().collect();
        let changes = self.changes.clone();
        let task = cx
            .background_executor()
            .spawn(async move { changes.probe_sources(&hashes).await });
        self.sync.probe_task = Some(cx.spawn(async move |weak, cx| {
            task.await;
            weak.update(cx, |v, cx| {
                // Someone may have the pictures that were missing.
                v.pins.look_again();
                cx.notify();
            })
            .ok();
        }));
    }

    /// Puts a file into the project folder, or stops doing so.
    pub fn fetch_project_file(
        &mut self,
        project: ProjectId,
        file: ProjectFile,
        open_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (project, file.path.clone());
        if self.sync.transfers.remove(&key).is_some() {
            cx.notify();
            return;
        }
        let store = self.files.store.clone();
        let changes = self.changes.clone();
        let (hash, size, author) = (file.hash, file.size, file.author);
        let label = if file.stored { "Applying…" } else { "0%" };
        self.sync.last_transfer += 1;
        let id = self.sync.last_transfer;

        let task = cx.spawn_in(window, async move |weak, cx| {
            let (tx, rx) = async_channel::bounded(1);
            let download = cx.background_executor().spawn(async move {
                let mut last = None;
                changes
                    .fetch_with_progress(&store, author, hash, size, |p| {
                        let label: String = match p {
                            Progress::Waiting => "Waiting…".into(),
                            Progress::Started(n) | Progress::Bytes(n) => {
                                format!("{}%", n.saturating_mul(100) / size.max(1))
                            }
                        };
                        if last.as_deref() != Some(label.as_str()) {
                            last = Some(label.clone());
                            let _ = tx.try_send(label);
                        }
                    })
                    .await
            });
            let prog_weak = weak.clone();
            let prog_task = cx.spawn(async move |cx| {
                while let Ok(label) = rx.recv().await {
                    let _ = prog_weak.update(cx, |v, cx| {
                        let mut transfers = v.sync.transfers.values_mut();
                        if let Some(transfer) = transfers.find(|transfer| transfer.id == id)
                            && transfer.label != label
                        {
                            transfer.label = label;
                            cx.notify();
                        }
                    });
                }
            });
            let downloaded = download.await;
            drop(prog_task);
            let _ = weak.update_in(cx, |this, window, cx| {
                this.place_download(id, downloaded.map(|()| hash), open_after, window, cx);
            });
        });

        let transfer = Transfer {
            label: label.to_owned(),
            id,
            _task: task,
        };
        self.sync.transfers.insert(key, transfer);
        cx.notify();
    }

    /// The file may have been renamed, changed or deleted while it was on its way.
    fn place_download(
        &mut self,
        id: u64,
        downloaded: anyhow::Result<Hash>,
        open_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((project, path)) = self.sync.transfer_target(id) else {
            return;
        };
        let file = self
            .sync
            .file(project, &path)
            .filter(|f| !f.deleted)
            .cloned();
        let (file, hash) = match (file, downloaded) {
            (Some(file), Ok(hash)) => (file, hash),
            (file, downloaded) => {
                self.sync.transfers.remove(&(project, path.clone()));
                if let (Some(_), Err(e)) = (file, downloaded) {
                    self.error = Some(format!("Sync failed for {path}: {e}"));
                }
                cx.notify();
                return;
            }
        };
        if file.hash != hash {
            self.sync.transfers.remove(&(project, path));
            self.fetch_project_file(project, file, open_after, window, cx);
            return;
        }
        let root = self.sync.project(project).and_then(|p| p.root_dir.clone());
        let suppressed = self.sync.suppressed(project);
        let store = self.files.store.clone();
        let target = file.clone();
        let place = cx.background_executor().spawn(async move {
            let Some(root) = root else {
                return Ok(ApplyOutcome::Applied);
            };
            if let Some(sup) = suppressed {
                sup.suppress_write(&target.path, target.hash);
            }
            apply_atomic_from_store(
                Path::new(&root),
                &target.path,
                &store,
                target.hash,
                target.size,
                target.base_hash,
                false,
            )
        });
        let task = cx.spawn_in(window, async move |weak, cx| {
            let placed = place.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.finish_download(id, project, file, placed, open_after, window, cx);
            });
        });
        if let Some(transfer) = self.sync.transfers.get_mut(&(project, path)) {
            transfer.label = "Applying…".into();
            // The task that got here ends with this, so it is safe to replace.
            transfer._task = task;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_download(
        &mut self,
        id: u64,
        project: ProjectId,
        file: ProjectFile,
        placed: anyhow::Result<ApplyOutcome>,
        open_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = move |this: &mut Self| {
            if let Some(key) = this.sync.transfer_target(id) {
                this.sync.transfers.remove(&key);
            }
        };
        match placed {
            Ok(ApplyOutcome::Applied | ApplyOutcome::AlreadyCurrent) => {
                let (path, hash) = (file.path.clone(), file.hash);
                self.with_db(
                    window,
                    cx,
                    move |db| db.mark_file_synced(project, &path, hash),
                    move |this, marked, window, cx| {
                        done(this);
                        if let Err(e) = marked {
                            this.error = Some(e.to_string());
                        }
                        this.run(Command::Refresh, window, cx);
                        if open_after
                            && this
                                .opening_file
                                .as_ref()
                                .is_some_and(|(id, path)| *id == project && *path == file.path)
                        {
                            this.resume_opening(project, file.path, window, cx);
                        }
                    },
                );
            }
            Ok(ApplyOutcome::Conflict { .. }) => {
                done(self);
                self.error = Some(format!(
                    "Conflict on {}: local file changed. Resolve without overwriting.",
                    file.path
                ));
                // The change has not been noticed yet. That makes it a version to choose from.
                self.sync.look_again(project, file.path);
            }
            Err(e) => {
                done(self);
                self.error = Some(format!("Sync failed for {}: {e}", file.path));
            }
        }
        cx.notify();
    }
}
