//! Notices what happens in project folders, while Duplex runs and while it was closed.

use super::*;
use crate::worker::Worker;
use duplex_files::{
    IgnoreRules, Observed, ProjectWatcher, Scan, SuppressedWrites, WatchEvent, observe,
    scan_directory,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

/// A burst is over once nothing has happened for this long.
const QUIET: Duration = Duration::from_millis(150);
/// Nobody waits longer than this many of those, even if it never gets quiet.
const ROUNDS: usize = 10;

/// A project to scan, and whether someone asked for it.
type ScanRequest = (ProjectId, bool);

struct Watched {
    root: PathBuf,
    exclusions: Vec<String>,
    watcher: ProjectWatcher,
}

/// The project folders that are watched.
pub struct Watching {
    watchers: HashMap<ProjectId, Watched>,
    /// Projects whose folder cannot be found on disk right now. Their files
    /// stay listed from the database; only the local copies are gone.
    missing_folders: HashSet<ProjectId>,
    watch_tx: async_channel::Sender<(ProjectId, WatchEvent)>,
    scan_tx: async_channel::Sender<ScanRequest>,
}

impl Watching {
    /// Watches nothing yet, but listens.
    pub fn start(cx: &mut Context<Worker>) -> Self {
        // Unbounded, because an event that does not fit would be an edit that never syncs.
        let (watch_tx, watch_rx) = async_channel::unbounded();
        let (scan_tx, scan_rx) = async_channel::unbounded();
        listen(watch_rx, cx);
        run_scanner(scan_rx, cx);
        Self {
            watchers: HashMap::new(),
            missing_folders: HashSet::new(),
            watch_tx,
            scan_tx,
        }
    }

    /// Has the file or folder looked at as if it had just changed.
    pub fn look_again(&self, project: ProjectId, path: String) {
        let _ = self
            .watch_tx
            .try_send((project, WatchEvent::Changed(path)));
    }

    pub fn request_scan(&self, project: ProjectId, asked: bool) {
        let _ = self.scan_tx.try_send((project, asked));
    }

    pub fn suppressed(&self, project: ProjectId) -> Option<SuppressedWrites> {
        self.watchers.get(&project).map(|w| w.watcher.suppressed())
    }

    /// Whether the project's folder is currently missing from disk.
    pub fn folder_missing(&self, project: ProjectId) -> bool {
        self.missing_folders.contains(&project)
    }

    /// The test scheduler does not allow events from the watcher's own thread.
    #[cfg(test)]
    pub fn ignore(&mut self) {
        // Closing the old channels would be such an event as well.
        std::mem::forget(std::mem::replace(
            &mut self.watch_tx,
            async_channel::unbounded().0,
        ));
        std::mem::forget(std::mem::replace(
            &mut self.scan_tx,
            async_channel::unbounded().0,
        ));
        self.watchers.clear();
    }

    /// Watches the folders of these projects and no others, and says if one cannot be.
    pub fn follow(&mut self, projects: &[Project]) -> Option<String> {
        let active_ids: HashSet<ProjectId> = projects.iter().map(|p| p.id).collect();
        self.watchers.retain(|id, _| active_ids.contains(id));
        self.missing_folders.retain(|id| active_ids.contains(id));

        let mut error = None;
        for proj in projects {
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
            if let Some(existing) = self.watchers.get_mut(&proj.id)
                && existing.root == root
            {
                if existing.exclusions != proj.exclusions {
                    existing.watcher.update_rules(rules);
                    existing.exclusions = proj.exclusions.clone();
                }
                continue;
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

/// Records changes burst by burst, in the order they happened.
fn listen(events: async_channel::Receiver<(ProjectId, WatchEvent)>, cx: &mut Context<Worker>) {
    cx.spawn(async move |weak, cx| {
        while let Ok(first) = events.recv().await {
            let mut burst: Vec<(ProjectId, Vec<WatchEvent>)> = Vec::new();
            let mut add = |(project, event)| match burst.iter_mut().find(|b| b.0 == project) {
                Some((_, events)) => events.push(event),
                None => burst.push((project, vec![event])),
            };
            add(first);
            for _ in 0..ROUNDS {
                cx.background_executor().timer(QUIET).await;
                let mut quiet = true;
                while let Ok(event) = events.try_recv() {
                    add(event);
                    quiet = false;
                }
                if quiet {
                    break;
                }
            }
            for (project, events) in burst {
                let Ok(look) = weak.update(cx, |worker, cx| worker.look(project, events, cx))
                else {
                    return;
                };
                let Some(look) = look else { continue };
                let observed = look.await;
                let Ok(record) = weak.update(cx, |worker, cx| {
                    worker.record_observed(project, observed, cx)
                }) else {
                    return;
                };
                if let Some(record) = record {
                    record.await;
                }
            }
        }
    })
    .detach();
}

/// Scans whole projects, one at a time. The rest of the app goes on meanwhile.
fn run_scanner(requests: async_channel::Receiver<ScanRequest>, cx: &mut Context<Worker>) {
    cx.spawn(async move |weak, cx| {
        while let Ok(first) = requests.recv().await {
            let mut wanted: Vec<ScanRequest> = vec![first];
            while let Ok((project, asked)) = requests.try_recv() {
                match wanted.iter_mut().find(|(id, _)| *id == project) {
                    Some((_, was_asked)) => *was_asked |= asked,
                    None => wanted.push((project, asked)),
                }
            }
            for (project, asked) in wanted {
                let Ok(scan) = weak.update(cx, |worker, cx| worker.scan(project, asked, cx)) else {
                    return;
                };
                let Some(scan) = scan else { continue };
                let scan = scan.await;
                let Ok(record) =
                    weak.update(cx, |worker, cx| worker.record_scan(project, scan, cx))
                else {
                    return;
                };
                if let Some(record) = record {
                    record.await;
                }
            }
        }
    })
    .detach();
}

/// Where a project is on this device, and what in it does not belong to it.
pub fn folder(project: &Project) -> Option<(PathBuf, IgnoreRules)> {
    let rules = IgnoreRules::new(&project.exclusions).ok()?;
    Some((PathBuf::from(project.root_dir.as_ref()?), rules))
}

impl Worker {
    fn look(
        &self,
        project: ProjectId,
        events: Vec<WatchEvent>,
        cx: &App,
    ) -> Option<Task<Observed>> {
        let (root, rules) = self.folder(project)?;
        let suppressed = self.watching.suppressed(project).unwrap_or_default();
        Some(cx.background_spawn(async move { observe(&root, &rules, &suppressed, events) }))
    }

    fn folder(&self, project: ProjectId) -> Option<(PathBuf, IgnoreRules)> {
        folder(self.projects.iter().find(|p| p.id == project)?)
    }

    fn record_observed(
        &mut self,
        project: ProjectId,
        observed: Observed,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        // A burst that leaves nothing behind because the folder itself is
        // gone: say so instead of silently keeping the cached listing.
        let known = self.projects.iter().find(|p| p.id == project)?;
        let missing = known
            .root_dir
            .as_deref()
            .is_some_and(|root| !Path::new(root).is_dir());
        if missing {
            if self.watching.missing_folders.insert(project) {
                let error = format!("Project folder missing: {}", known.name);
                self.fail(error, cx);
            }
            return None;
        }
        self.watching.missing_folders.remove(&project);
        if observed == Observed::default() {
            return None;
        }
        let (db, changes) = (self.db.clone(), self.changes.clone());
        let record = cx.background_spawn(async move {
            let recorded = db.lock().await.record_observed(project, &observed)?;
            if recorded.published > 0 {
                changes.wake();
            }
            anyhow::Ok(recorded)
        });
        Some(cx.spawn(async move |weak, cx| {
            let recorded = record.await;
            weak.update(cx, |worker, cx| {
                match recorded {
                    Ok(recorded) => {
                        for path in recorded.unknown {
                            worker.watching.look_again(project, path);
                        }
                    }
                    Err(e) => worker.fail(e.to_string(), cx),
                }
                worker.recorded(cx);
            })
            .ok();
        }))
    }

    fn scan(
        &self,
        project: ProjectId,
        asked: bool,
        cx: &App,
    ) -> Option<Task<anyhow::Result<Scan>>> {
        let (root, rules) = self.folder(project)?;
        Some(cx.background_spawn(async move {
            let mut scan = scan_directory(&root, &rules)?;
            if !asked {
                // Excluding a file only takes it off everyone's list on request.
                scan.unreadable.append(&mut scan.excluded);
            }
            Ok(scan)
        }))
    }

    fn record_scan(
        &mut self,
        project: ProjectId,
        scan: anyhow::Result<Scan>,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let scan = match scan {
            Ok(scan) => scan,
            Err(e) => {
                self.fail(format!("{e:#}"), cx);
                return None;
            }
        };
        let (db, changes) = (self.db.clone(), self.changes.clone());
        let record = cx.background_spawn(async move {
            if db.lock().await.sync_local_scan(project, &scan)? > 0 {
                changes.wake();
            }
            anyhow::Ok(())
        });
        Some(cx.spawn(async move |weak, cx| {
            let recorded = record.await;
            weak.update(cx, |worker, cx| {
                if let Err(e) = recorded {
                    worker.fail(e.to_string(), cx);
                }
                worker.recorded(cx);
            })
            .ok();
        }))
    }
}
