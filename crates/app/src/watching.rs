//! Notices what happens in project folders, while Duplex runs and while it was closed.

use super::*;
use duplex_files::{IgnoreRules, Observed, Scan, WatchEvent, observe, scan_directory};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// A burst is over once nothing has happened for this long.
const QUIET: Duration = Duration::from_millis(150);
/// Nobody waits longer than this many of those, even if it never gets quiet.
const ROUNDS: usize = 10;

/// A project to scan, and whether someone asked for it.
pub type ScanRequest = (ProjectId, bool);

impl View {
    /// Records changes burst by burst, in the order they happened.
    pub fn start_watch_listener(
        &mut self,
        events: async_channel::Receiver<(ProjectId, WatchEvent)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |weak, cx| {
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
                    let Ok(look) = weak.update(cx, |view, cx| view.look(project, events, cx))
                    else {
                        return;
                    };
                    let Some(look) = look else { continue };
                    let observed = look.await;
                    weak.update_in(cx, |view, window, cx| {
                        view.record_observed(project, observed, window, cx);
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn look(
        &self,
        project: ProjectId,
        events: Vec<WatchEvent>,
        cx: &App,
    ) -> Option<Task<Observed>> {
        let (root, rules) = self.folder(project)?;
        let suppressed = self.sync.suppressed(project).unwrap_or_default();
        let look = async move { observe(&root, &rules, &suppressed, events) };
        Some(cx.background_executor().spawn(look))
    }

    pub fn folder(&self, project: ProjectId) -> Option<(PathBuf, IgnoreRules)> {
        let project = self.sync.project(project)?;
        let rules = IgnoreRules::new(&project.exclusions).ok()?;
        Some((PathBuf::from(project.root_dir.as_ref()?), rules))
    }

    fn record_observed(
        &mut self,
        project: ProjectId,
        observed: Observed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A burst that leaves nothing behind because the folder itself is
        // gone: say so instead of silently keeping the cached listing.
        let missing = self
            .sync
            .project(project)
            .and_then(|p| p.root_dir.as_deref())
            .is_some_and(|root| !Path::new(root).is_dir());
        if missing {
            if self.sync.set_folder_missing(project, true) {
                let name = self
                    .sync
                    .project(project)
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                self.error = Some(format!("Project folder missing: {name}"));
            }
            cx.notify();
            return;
        }
        self.sync.set_folder_missing(project, false);
        if observed == Observed::default() {
            return;
        }
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                let recorded = db.record_observed(project, &observed)?;
                if recorded.published > 0 {
                    changes.wake();
                }
                anyhow::Ok(recorded)
            },
            move |this, recorded, window, cx| {
                match recorded {
                    Ok(recorded) => {
                        for path in recorded.unknown {
                            this.sync.look_again(project, path);
                        }
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Scans whole projects, one at a time. The rest of the app goes on meanwhile.
    pub fn start_scanner(
        &mut self,
        requests: async_channel::Receiver<ScanRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |weak, cx| {
            while let Ok(first) = requests.recv().await {
                let mut wanted: Vec<ScanRequest> = vec![first];
                while let Ok((project, asked)) = requests.try_recv() {
                    match wanted.iter_mut().find(|(id, _)| *id == project) {
                        Some((_, was_asked)) => *was_asked |= asked,
                        None => wanted.push((project, asked)),
                    }
                }
                for (project, asked) in wanted {
                    let Ok(scan) = weak.update(cx, |view, cx| view.scan(project, asked, cx)) else {
                        return;
                    };
                    let Some(scan) = scan else { continue };
                    let scan = scan.await;
                    weak.update_in(cx, |view, window, cx| {
                        view.record_scan(project, scan, window, cx);
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn scan(
        &self,
        project: ProjectId,
        asked: bool,
        cx: &App,
    ) -> Option<Task<anyhow::Result<Scan>>> {
        let (root, rules) = self.folder(project)?;
        Some(cx.background_executor().spawn(async move {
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scan = match scan {
            Ok(scan) => scan,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                if db.sync_local_scan(project, &scan)? > 0 {
                    changes.wake();
                }
                anyhow::Ok(())
            },
            |this, recorded, window, cx| {
                if let Err(e) = recorded {
                    this.error = Some(e.to_string());
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }
}
