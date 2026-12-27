//! Keep each workspace in its own entity so outstanding jobs, drafts, editors and
//! network callbacks always refer to the workspace that created them.
mod gallery;
mod join;
mod storage;
#[cfg(test)]
mod order_tests;
#[cfg(test)]
mod background_tests;
#[cfg(test)]
mod pin_tests;
#[cfg(test)]
mod drop_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod voice_tests;
#[cfg(test)]
mod screen_tests;

use super::*;
use duplex_sync::MemberInfo;
use desktop::Opened;
use std::path::PathBuf;
pub use storage::{Contents, Loaded};
use worker::Worker;

pub(super) enum Request {
    Browse,
    OpenJoin,
}

impl EventEmitter<Request> for View {}

/// A window's content for tests, in an app that keeps its files in `dir`.
#[cfg(test)]
fn test_host(dir: &std::path::Path, cx: &mut App) -> Workspaces {
    // Takes everything but huge files.
    duplex_files::replace_trash(|path| {
        let name = path.file_name().unwrap().to_str().unwrap();
        if name == "huge.bin" {
            return Ok(None);
        }
        let place = path.ancestors().nth(2).unwrap().join(format!("trashed-{name}"));
        std::fs::rename(path, &place)?;
        Ok(Some(duplex_files::Trashed(Some(place))))
    });
    desktop::init(dir.to_owned(), Default::default(), None, cx);
    Workspaces::new(cx)
}

#[derive(PartialEq, Eq)]
struct GallerySummary {
    accessible: bool,
    sync_revision: u64,
    channels: usize,
    online_peers: Vec<PeerId>,
    members: Option<(usize, Option<(duplex_sync::Role, String)>)>,
}

struct Session {
    id: Uuid,
    view: Entity<View>,
    worker: Entity<Worker>,
    gallery_summary: Option<GallerySummary>,
}

impl Session {
    fn gallery_summary(&self, cx: &App) -> GallerySummary {
        let v = self.view.read(cx);
        let mut online_peers = v.changes.online_peers();
        online_peers.sort_by_key(|p| p.0);
        let local = v.changes.local_member_info().map(|m| (m.role, m.display_name));
        let members = v.changes.with_workspace_state(|state| {
            let count = state
                .members
                .values()
                .filter(|m| m.active && !m.is_replicant())
                .count();
            (count, local)
        });
        GallerySummary {
            accessible: self.accessible(cx),
            sync_revision: v.sync.revision,
            channels: v.channels.len(),
            online_peers,
            members,
        }
    }
    fn member(&self, cx: &App) -> Option<MemberInfo> {
        self.worker.read(cx).member()
    }

    fn accessible(&self, cx: &App) -> bool {
        self.worker.read(cx).accessible()
    }
}

pub struct Workspaces {
    sessions: Vec<Session>,
    active: Option<usize>,
    gallery: bool,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    join: Option<join::JoinModal>,
    pending: Option<Task<()>>,
    status: Option<String>,
    error: Option<String>,
    creating: Option<(Entity<InputState>, Subscription)>,
    saving: bool,
    write_selection: Option<Task<()>>,
    toasts: Entity<notifications::ToastCenter>,
}

/// Logical client size the app asks for on first open. Clamped to the
/// current display's usable area so it fits on 1080p screens and high-DPI
/// laptops instead of relying on GPUI's 1536x1095 default, which can exceed
/// the work area once the title bar and borders are added.
const PREFERRED_WINDOW: (f32, f32) = (1440., 900.);
/// Room for the native title bar, borders and a small visual margin. Bounds
/// are the client area, while the OS adds non-client chrome around them.
const WINDOW_MARGIN: f32 = 96.;
const MIN_WINDOW: (f32, f32) = (860., 560.);

fn initial_window_bounds(cx: &App) -> Option<Bounds<Pixels>> {
    let display = cx.primary_display()?;
    let visible = display.visible_bounds();
    let available_w = f32::from(visible.size.width);
    let available_h = f32::from(visible.size.height);
    let width = PREFERRED_WINDOW
        .0
        .min((available_w - WINDOW_MARGIN).max(MIN_WINDOW.0));
    let height = PREFERRED_WINDOW
        .1
        .min((available_h - WINDOW_MARGIN).max(MIN_WINDOW.1));
    let origin = point(
        px(f32::from(visible.origin.x) + (available_w - width) / 2.),
        px(f32::from(visible.origin.y) + (available_h - height) / 2.),
    );
    Some(Bounds::new(origin, size(px(width), px(height))))
}

/// Loads every workspace, the one used last first: other databases may need to migrate or
/// scan large project lists.
pub fn load_all(dir: PathBuf, cx: &App) -> async_channel::Receiver<anyhow::Result<Loaded>> {
    let executor = cx.background_executor().clone();
    let (tx, rx) = async_channel::bounded(1);
    executor
        .clone()
        .spawn(async move {
            let dirs = match storage::discover(&dir) {
                Ok(dirs) => dirs,
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    Vec::new()
                }
            };
            for (path, expected) in dirs {
                if let Some(result) = storage::load(&path, expected, executor.clone()).transpose()
                    && tx.send(result).await.is_err()
                {
                    break;
                }
            }
        })
        .detach();
    rx
}

/// Opens where the window was before, if there was one and its display is still there.
pub fn window_options(before: Option<desktop::Place>, cx: &App) -> WindowOptions {
    let before = before.filter(|(_, display)| {
        let displays = cx.displays();
        display.is_some_and(|id| displays.iter().any(|d| d.id() == id))
    });
    let (window_bounds, display_id) = match before {
        Some((bounds, display)) => (Some(bounds), display),
        None => (initial_window_bounds(cx).map(WindowBounds::Windowed), None),
    };
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Duplex".into()),
            ..Default::default()
        }),
        window_bounds,
        display_id,
        window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
        // A shared screen stays smooth while you work in another window. Nothing else here
        // draws more often than it has to.
        inactive_frame_interval: None,
        ..Default::default()
    }
}

impl Workspaces {
    fn new(cx: &mut App) -> Self {
        let toasts = cx.new(|_| notifications::ToastCenter::new());
        cx.set_global(notifications::AppToasts(toasts.clone()));
        Self {
            sessions: Vec::new(),
            active: None,
            gallery: false,
            focus: cx.focus_handle(),
            previous_focus: None,
            join: None,
            pending: None,
            status: None,
            error: None,
            creating: None,
            saving: false,
            write_selection: None,
            toasts,
        }
    }

    /// Runs a workspace and shows it.
    fn load(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let opened = desktop::run(loaded, cx);
        self.attach(opened, window, cx)
    }

    /// What a new window shows, starting with the workspace that is ready first.
    pub fn open(
        first: Option<anyhow::Result<Opened>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut host = Self::new(cx);
        match first {
            Some(Ok(opened)) => {
                let index = host.attach(opened, window, cx);
                if host.sessions[index].accessible(cx) {
                    host.active = Some(index);
                    desktop::set_current(host.sessions[index].id, cx);
                }
            }
            Some(Err(e)) => host.error = Some(format!("{e:#}")),
            None => {}
        }
        if host.active.is_none() {
            host.browse(window, cx);
        }
        host.follow_pending(window, cx);
        host
    }

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    /// Who looks at the window, and what they see in it.
    pub fn audience(&self, window: &Window, cx: &App) -> notifications::Audience {
        match self.current().filter(|_| !self.gallery) {
            Some(session) => session.view.read(cx).audience(window),
            None => notifications::Audience::elsewhere(
                desktop::settings(cx).notifications.clone(),
                window,
            ),
        }
    }

    /// Shows what someone clicked on, if its workspace is here.
    pub fn follow_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((workspace, _)) = desktop::pending_link(cx) else {
            return;
        };
        let index = match *workspace {
            Some(id) => {
                let index = self.sessions.iter().position(|s| s.id == id);
                if index.is_none() {
                    // It may still be on its way into this window.
                    return;
                }
                index
            }
            None => self.active,
        };
        let Some((_, target)) = desktop::take_link(cx) else {
            return;
        };
        let Some(index) = index.filter(|&i| self.sessions[i].accessible(cx)) else {
            return;
        };
        self.activate(index, window, cx);
        let view = self.sessions[index].view.clone();
        view.update(cx, |view, cx| view.go_to(target, window, cx));
    }

    fn current(&self) -> Option<&Session> {
        self.active.and_then(|i| self.sessions.get(i))
    }

    /// Shows a running workspace in this window.
    pub fn attach(
        &mut self,
        opened: Opened,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let Opened {
            worker,
            contents,
            reopened,
            error,
        } = opened;
        let id = worker.read(cx).id;
        if let Some(index) = self.sessions.iter().position(|s| s.id == id) {
            return index;
        }
        let view = cx.new(|cx| {
            let mut view = View::new(worker.clone(), contents, window, cx);
            if error.is_some() {
                view.error = error;
            }
            if reopened {
                view.run(Command::Refresh, window, cx);
            }
            view
        });
        cx.subscribe_in(&view, window, |host, _, request, window, cx| match request {
            Request::Browse => host.browse(window, cx),
            Request::OpenJoin => {
                host.browse(window, cx);
                if host.pending.is_none() {
                    host.open_join_dialog(window, cx);
                }
            }
        })
        .detach();
        cx.observe_in(&view, window, |host, view, window, cx| {
            if host
                .current()
                .is_some_and(|s| s.view == view && !s.accessible(cx))
            {
                let voice = view.read(cx).voice.clone();
                voice.update(cx, |voice, cx| voice.leave(cx));
                host.active = None;
                host.browse(window, cx);
            } else if host.gallery
                && let Some(session) = host.sessions.iter_mut().find(|s| s.view == view)
            {
                let summary = session.gallery_summary(cx);
                if session.gallery_summary.as_ref() != Some(&summary) {
                    session.gallery_summary = Some(summary);
                    cx.notify();
                }
            }
        })
        .detach();
        self.sessions.push(Session {
            id,
            view,
            worker,
            gallery_summary: None,
        });
        self.sessions.len() - 1
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.gallery {
            self.previous_focus = window.focused(cx);
        }
        self.gallery = true;
        for session in &mut self.sessions {
            session.gallery_summary = Some(session.gallery_summary(cx));
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let session = &self.sessions[index];
        if !session.accessible(cx) {
            return;
        }
        if self.active != Some(index) {
            if let Some(prev) = self.active.and_then(|i| self.sessions.get(i)) {
                prev.view.update(cx, |v, cx| {
                    v.voice.update(cx, |voice, cx| voice.leave(cx));
                    v.stop_voice_meter(cx);
                    v.announce_away(cx);
                });
            }
            let id = session.id;
            desktop::set_current(id, cx);
            session.view.update(cx, |v, cx| {
                if v.app_settings != *desktop::settings(cx) {
                    v.app_settings = desktop::settings(cx).clone();
                    v.settings = None;
                    if v.screen == Screen::Settings {
                        v.open_settings(false, window, cx);
                    }
                }
                cx.notify();
            });
            let path = desktop::root(cx).join(storage::LAST);
            let previous = self.write_selection.take();
            self.write_selection = Some(cx.background_executor().spawn(async move {
                if let Some(previous) = previous {
                    previous.await;
                }
                if let Err(e) = std::fs::write(path, id.to_string()) {
                    eprintln!("Save workspace selection: {e}");
                }
            }));
            self.previous_focus = None;
        }
        self.active = Some(index);
        self.gallery = false;
        self.creating = None;
        self.error = None;
        if let Some(focus) = self.previous_focus.take() {
            window.focus(&focus, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    fn begin_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Workspace name"));
        let enter = cx.subscribe_in(&input, window, |host, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                host.create(window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.creating = Some((input, enter));
        self.error = None;
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = &self.creating else {
            return;
        };
        if self.saving {
            return;
        }
        let name = input.read(cx).value().to_string();
        let owner = self
            .current()
            .and_then(|s| s.member(cx))
            .map(|m| m.display_name)
            .unwrap_or_else(|| {
                ["USERNAME", "USER", "LOGNAME"]
                    .iter()
                    .find_map(|var| std::env::var(var).ok())
                    .unwrap_or_default()
            });
        let dir = desktop::root(cx).to_owned();
        let executor = cx.background_executor().clone();
        self.saving = true;
        self.error = None;
        cx.notify();
        let job = executor.clone().spawn(async move {
            let (path, id) = storage::create(&dir, &name, &owner)?;
            storage::load(&path, Some(id), executor)?
                .ok_or_else(|| anyhow::anyhow!("Workspace unavailable"))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = job.await;
            weak.update_in(cx, |host, window, cx| {
                host.saving = false;
                host.finish(result, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish(
        &mut self,
        result: anyhow::Result<Loaded>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(data) => {
                let index = self.load(data, window, cx);
                if self.gallery {
                    self.activate(index, window, cx);
                }
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }
}
