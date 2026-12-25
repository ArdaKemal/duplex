//! The app apart from its window: the workspaces that are running, the window while there is
//! one, and the tray icon while there is none.

use super::*;
use crate::{
    instance::Instance,
    notifications::{Audience, Target},
    settings::AppSettings,
    tray::Click,
    worker::Worker,
    workspaces::{Contents, Loaded, Workspaces},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tray_icon::TrayIcon;

/// Something to show: what, and in which workspace if it belongs to one.
pub type Link = (Option<Uuid>, Target);

/// How long quitting may wait until teammates know. GPUI allows 200 ms.
const GOODBYE: Duration = Duration::from_millis(150);

/// Where the window is, and on which display.
pub type Place = (WindowBounds, Option<DisplayId>);

/// A running workspace with what a window shows of it first.
pub struct Opened {
    pub worker: Entity<Worker>,
    pub contents: Contents,
    /// It went on while `contents` was read.
    pub reopened: bool,
    pub error: Option<String>,
}

struct Desktop {
    root: PathBuf,
    settings: AppSettings,
    workers: Vec<Entity<Worker>>,
    /// The workspace that was looked at last.
    current: Option<Uuid>,
    window: Option<(AnyWindowHandle, WeakEntity<Workspaces>)>,
    /// Where the last window was when it closed.
    place: Option<Place>,
    /// A window is on its way.
    opening: bool,
    /// To be shown once its workspace is there.
    link: Option<Link>,
    tray: Option<TrayIcon>,
    /// The release that people have been told about.
    notified_update: Option<String>,
    instance: Option<Instance>,
}

impl Global for Desktop {}

/// Nothing runs yet.
pub fn init(root: PathBuf, settings: AppSettings, instance: Option<Instance>, cx: &mut App) {
    cx.set_global(Desktop {
        root,
        settings,
        workers: Vec::new(),
        current: None,
        window: None,
        place: None,
        opening: false,
        link: None,
        tray: None,
        notified_update: None,
        instance,
    });
}

fn state(cx: &mut App) -> &mut Desktop {
    cx.global_mut::<Desktop>()
}

pub fn root(cx: &App) -> &Path {
    &cx.global::<Desktop>().root
}

pub fn settings(cx: &App) -> &AppSettings {
    &cx.global::<Desktop>().settings
}

pub fn set_settings(settings: AppSettings, cx: &mut App) {
    state(cx).settings = settings;
}

pub fn set_current(workspace: Uuid, cx: &mut App) {
    state(cx).current = Some(workspace);
}

/// Loads every workspace and opens the window as soon as the last used one is ready.
pub fn start(cx: &mut App) {
    // Closing the window decides on its own whether to quit.
    cx.set_quit_mode(QuitMode::Explicit);
    cx.on_window_closed(|cx, _| closed(cx)).detach();
    cx.on_app_quit(say_goodbye).detach();

    let clicks = tray::clicks();
    cx.spawn(async move |cx| {
        while let Ok(click) = clicks.recv().await {
            cx.update(|cx| match click {
                Click::Open => open(None, cx),
                Click::Quit => quit(cx),
            });
        }
    })
    .detach();
    if let Some(knocks) = state(cx).instance.as_ref().map(|i| i.knocks.clone()) {
        cx.spawn(async move |cx| {
            while knocks.recv().await.is_ok() {
                cx.update(|cx| open(None, cx));
            }
        })
        .detach();
    }
    if let Some(updater) = cx.try_global::<update::AppUpdater>().map(|u| u.0.clone()) {
        cx.observe(&updater, |_, cx| tell_update(cx)).detach();
    }

    state(cx).opening = true;
    let loading = workspaces::load_all(root(cx).to_owned(), cx);
    cx.spawn(async move |cx| {
        let first = loading.recv().await.ok();
        let first = cx.update(|cx| first.map(|loaded| loaded.map(|loaded| run(loaded, cx))));
        present(first, cx).await;
        while let Ok(loaded) = loading.recv().await {
            cx.update(|cx| match loaded {
                Ok(loaded) => {
                    let opened = run(loaded, cx);
                    attach(opened, cx);
                }
                Err(e) => report(format!("{e:#}"), cx),
            });
        }
    })
    .detach();
}

/// Starts working on a workspace, unless something does already.
pub fn run(loaded: Loaded, cx: &mut App) -> Opened {
    let Loaded {
        start,
        contents,
        error,
    } = loaded;
    let id = start.db.workspace().0;
    let running = &cx.global::<Desktop>().workers;
    let worker = running.iter().find(|w| w.read(cx).id == id).cloned();
    let worker = worker.unwrap_or_else(|| {
        let root = root(cx).to_owned();
        let worker = cx.new(|cx| Worker::new(start, &contents, &root, cx));
        state(cx).workers.push(worker.clone());
        worker
    });
    Opened {
        worker,
        contents,
        reopened: false,
        error,
    }
}

/// Adds a workspace to the window. Without one, it works on its own.
fn attach(opened: Opened, cx: &mut App) {
    let Some((window, host)) = state(cx).window.clone() else {
        if let Some(error) = opened.error {
            duplex_core::log_warn!("app", "{error}");
        }
        opened.worker.update(cx, |worker, cx| worker.detach(cx));
        return;
    };
    window
        .update(cx, |_, window, cx| {
            host.update(cx, |host, cx| {
                host.attach(opened, window, cx);
                host.follow_pending(window, cx);
                cx.notify();
            })
        })
        .ok();
}

fn report(error: String, cx: &mut App) {
    duplex_core::log_warn!("app", "{error}");
    if let Some((_, host)) = state(cx).window.clone() {
        host.update(cx, |host, cx| host.fail(error, cx)).ok();
    }
}

/// Opens the window with the workspace that is ready first.
async fn present(first: Option<anyhow::Result<Opened>>, cx: &mut AsyncApp) {
    let options = cx.update(|cx| workspaces::window_options(state(cx).place, cx));
    let window = cx
        .open_window(options, move |window, cx| {
            let host = cx.new(|cx| Workspaces::open(first, window, cx));
            state(cx).window = Some((window.window_handle(), host.downgrade()));
            window.on_window_should_close(cx, |window, cx| {
                let display = window.display(cx).map(|display| display.id());
                state(cx).place = Some((window.window_bounds(), display));
                true
            });
            cx.new(|cx| Root::new(host, window, cx))
        })
        .await;
    cx.update(|cx| {
        state(cx).opening = false;
        match window {
            Ok(window) => {
                state(cx).tray = None;
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
                tell_update(cx);
            }
            Err(e) => {
                duplex_core::log_warn!("app", "Open window: {e:#}");
                // Still there to try again, if it ever was.
                state(cx).window = None;
                if state(cx).tray.is_none() {
                    quit(cx);
                }
            }
        }
    });
}

/// Brings the window to the front, or opens it again, and shows what `link` is about.
pub fn open(link: Option<Link>, cx: &mut App) {
    let desktop = state(cx);
    if link.is_some() {
        desktop.link = link;
    }
    if desktop.opening {
        return;
    }
    if let Some((window, host)) = desktop.window.clone() {
        cx.activate(true);
        window
            .update(cx, |_, window, cx| {
                window.activate_window();
                host.update(cx, |host, cx| host.follow_pending(window, cx))
            })
            .ok();
        return;
    }
    desktop.opening = true;
    let windowed = WindowingRequest::Windowed(GraphicalEnvironment::detect());
    let windowed = cx.request_windowing(windowed);
    cx.spawn(async move |cx| {
        if let Err(e) = windowed.await {
            duplex_core::log_warn!("app", "Leave the background: {e:#}");
        }
        let mut read = Vec::new();
        let first = reopen_next(&mut read, cx).await;
        present(first, cx).await;
        cx.update(|cx| cx.activate(true));
        while let Some(opened) = reopen_next(&mut read, cx).await {
            cx.update(|cx| match opened {
                Ok(opened) => {
                    if !opened.worker.read(cx).attached() {
                        attach(opened, cx);
                    }
                }
                Err(e) => report(format!("{e:#}"), cx),
            });
        }
        // Whatever is left leads nowhere.
        cx.update(|cx| state(cx).link = None);
    })
    .detach();
}

/// Reads the next running workspace that no window shows, the wanted one first.
async fn reopen_next(
    read: &mut Vec<Uuid>,
    cx: &mut AsyncApp,
) -> Option<anyhow::Result<Opened>> {
    let worker = cx.update(|cx| {
        let desktop = cx.global::<Desktop>();
        let linked = desktop.link.as_ref().and_then(|(id, _)| *id);
        let left = desktop.workers.iter().filter(|worker| {
            let worker = worker.read(cx);
            !worker.attached() && !read.contains(&worker.id)
        });
        left.min_by_key(|worker| {
            let id = Some(worker.read(cx).id);
            (id != linked, id != desktop.current)
        })
        .cloned()
    })?;
    let db = worker.read_with(cx, |worker, _| {
        read.push(worker.id);
        worker.db.clone()
    });
    let contents = cx
        .background_spawn(async move { Contents::read(&*db.lock().await) })
        .await;
    Some(contents.map(|contents| Opened {
        worker,
        contents,
        reopened: true,
        error: None,
    }))
}

/// Shows what a click inside the window was about.
pub fn follow(link: Link, window: &mut Window, cx: &mut App) {
    if let Some((_, host)) = state(cx).window.clone() {
        state(cx).link = Some(link);
        host.update(cx, |host, cx| host.follow_pending(window, cx))
            .ok();
    }
}

pub fn pending_link(cx: &App) -> Option<&Link> {
    cx.global::<Desktop>().link.as_ref()
}

pub fn take_link(cx: &mut App) -> Option<Link> {
    state(cx).link.take()
}

/// The last window is gone. Either everything goes on in the background or that was it.
fn closed(cx: &mut App) {
    if !cx.windows().is_empty() {
        return;
    }
    state(cx).window = None;
    if !settings(cx).close_to_tray {
        quit(cx);
        return;
    }
    match tray::show() {
        Ok(icon) => state(cx).tray = Some(icon),
        Err(e) => {
            // Nobody could ever get back to it.
            duplex_core::log_warn!("app", "Tray icon: {e:#}");
            quit(cx);
            return;
        }
    }
    let headless = cx.request_windowing(WindowingRequest::Headless);
    cx.spawn(async move |_| {
        if let Err(e) = headless.await {
            // It only keeps more in memory than it needs.
            duplex_core::log_warn!("app", "Go to the background: {e:#}");
        }
    })
    .detach();
}

pub fn quit(cx: &mut App) {
    state(cx).tray = None;
    cx.quit();
}

/// Stops all work and tells teammates that this device leaves, however Duplex quits.
fn say_goodbye(cx: &mut App) -> impl Future<Output = ()> + use<> {
    let workers = std::mem::take(&mut state(cx).workers);
    let executor = cx.background_executor().clone();
    let closing: Vec<_> = workers
        .iter()
        .filter_map(|worker| worker.update(cx, |worker, _| worker.disconnect()))
        .map(|connection| executor.spawn(connection.close()))
        .collect();
    async move {
        let all = async {
            for closed in closing {
                closed.await;
            }
        };
        futures_lite::future::or(all, executor.timer(GOODBYE)).await;
    }
}

/// Whether another Duplex that starts now shows this one instead.
pub fn answer_others(answering: bool, cx: &mut App) {
    if let Some(desktop) = cx.try_global::<Desktop>()
        && let Some(instance) = &desktop.instance
    {
        instance.answer(answering);
    }
}

/// Tells people about a new release once.
fn tell_update(cx: &mut App) {
    let Some(updater) = cx.try_global::<update::AppUpdater>() else {
        return;
    };
    let update::UpdateStatus::Available(release) = &updater.0.read(cx).status else {
        return;
    };
    let version = release.version.to_string();
    let desktop = state(cx);
    // The window tells them once it is there.
    if desktop.opening || desktop.notified_update.as_ref() == Some(&version) {
        return;
    }
    let audience = match desktop.window.clone() {
        Some((window, host)) => window.update(cx, |_, window, cx| {
            host.read_with(cx, |host, cx| host.audience(window, cx))
        }),
        None => Ok(Ok(Audience::away(desktop.settings.notifications.clone()))),
    };
    if let Ok(Ok(audience)) = audience {
        state(cx).notified_update = Some(version.clone());
        notifications::notify_update(&version, &audience, cx);
    }
}
