//! Keep each workspace in its own entity so outstanding jobs, drafts, editors and
//! network callbacks always refer to the workspace that created them.
mod gallery;
mod join;
mod storage;
#[cfg(test)]
mod order_tests;
#[cfg(test)]
mod pin_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod voice_tests;

use super::*;
use duplex_sync::MemberInfo;
use std::path::PathBuf;
use storage::Loaded;

pub(super) enum Request {
    Browse,
    OpenJoin,
    Activate(Uuid),
}

impl EventEmitter<Request> for View {}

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
    connection: Option<network::Connection>,
    offline_member: Option<MemberInfo>,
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
        if self.connection.is_none() {
            return self.offline_member.clone();
        }
        self.view.read(cx).changes.local_member_info()
    }

    fn accessible(&self, cx: &App) -> bool {
        self.connection.is_none() || self.view.read(cx).changes.local_user_id().is_some()
    }
}

struct Workspaces {
    root: PathBuf,
    settings: settings::AppSettings,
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

pub(super) fn open(root: PathBuf, settings: settings::AppSettings, cx: &mut App) {
    let executor = cx.background_executor().clone();
    let dir = root.clone();
    let window_bounds = initial_window_bounds(cx);
    // Start showing the last workspace as soon as it's ready. Other databases
    // may need to migrate or scan large project lists.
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
    cx.spawn(async move |cx| {
        let first = rx.recv().await.ok();
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Duplex".into()),
                    ..Default::default()
                }),
                window_bounds: window_bounds.map(WindowBounds::Windowed),
                window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
                ..Default::default()
            },
            move |window, cx| {
                let host = cx.new(|cx| {
                    let mut host = Workspaces::new(root, settings, cx);
                    match first {
                        Some(Ok(data)) => host.active = Some(host.attach(data, window, cx)),
                        Some(Err(e)) => host.error = Some(format!("{e:#}")),
                        None => {}
                    }
                    if host.active.is_none() {
                        host.browse(window, cx);
                    }
                    cx.spawn_in(window, async move |weak, cx| {
                        while let Ok(result) = rx.recv().await {
                            if weak
                                .update_in(cx, |host, window, cx| {
                                    match result {
                                        Ok(data) => {
                                            host.attach(data, window, cx);
                                        }
                                        Err(e) => host.error = Some(format!("{e:#}")),
                                    }
                                    if host.gallery {
                                        cx.notify();
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    host
                });
                cx.new(|cx| Root::new(host, window, cx))
            },
        )
        .await
        .expect("Open Duplex");
    })
    .detach();
}

impl Workspaces {
    fn new(root: PathBuf, settings: settings::AppSettings, cx: &mut App) -> Self {
        let toasts = cx.new(|_| notifications::ToastCenter::new());
        cx.set_global(notifications::AppToasts(toasts.clone()));
        Self {
            root,
            settings,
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

    fn current(&self) -> Option<&Session> {
        self.active.and_then(|i| self.sessions.get(i))
    }

    fn attach(&mut self, data: Loaded, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let id = data.db.workspace().0;
        if let Some(index) = self.sessions.iter().position(|s| s.id == id) {
            return index;
        }
        let changes = data
            .connection
            .as_ref()
            .map(|c| c.changes.clone())
            .unwrap_or_default();
        let view = cx.new(|cx| {
            let mut view = View::new(
                data.db,
                data.channels,
                data.messages,
                data.snapshot,
                changes,
                data.updates,
                self.root.clone(),
                self.settings.clone(),
                window,
                cx,
            );
            if data.error.is_some() {
                view.error = data.error;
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
            Request::Activate(id) => {
                if let Some(index) = host.sessions.iter().position(|s| s.id == *id) {
                    host.activate(index, window, cx);
                }
            }
        })
        .detach();
        cx.observe_in(&view, window, |host, view, window, cx| {
            if host
                .current()
                .is_some_and(|s| s.view == view && !s.accessible(cx))
            {
                view.update(cx, |v, cx| v.leave_voice(cx));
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
            connection: data.connection,
            offline_member: data.offline_member,
            gallery_summary: None,
        });
        self.sessions.len() - 1
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.gallery {
            self.previous_focus = window.focused(cx);
            if let Some(session) = self.current() {
                self.settings = session.view.read(cx).app_settings.clone();
            }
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
                    v.leave_voice(cx);
                    v.stop_voice_meter(cx);
                    v.announce_away(cx);
                });
            }
            let id = session.id;
            session.view.update(cx, |v, cx| {
                if v.app_settings != self.settings {
                    v.app_settings = self.settings.clone();
                    v.settings = None;
                    if v.screen == Screen::Settings {
                        v.open_settings(false, window, cx);
                    }
                }
                cx.notify();
            });
            let path = self.root.join(storage::LAST);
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
        let dir = self.root.clone();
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
                let index = self.attach(data, window, cx);
                if self.gallery {
                    self.activate(index, window, cx);
                }
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }
}
