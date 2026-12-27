#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod agent_chat;
mod agent_scope;
mod agent_tools;
mod board;
mod chat;
mod commands;
mod conflicts;
mod creation;
mod desktop;
mod editor;
mod images;
mod inspector;
mod instance;
mod jobs;
mod panes;
mod paths;
mod pins;
mod project_sync;
use commands::{Command, Mode};
use creation::{Creation, Kind};
use gpui_component::WindowExt;
mod design;
mod files;
mod history;
mod network;
mod notifications;
const DATABASE: &str = "workspace.sqlite3";

/// GPUI's executors with real threads and timers, for tests that talk to the network. The real
/// platform is not an option: macOS only allows it on the main thread, where no test runs.
#[cfg(test)]
fn test_executors() -> (gpui::BackgroundExecutor, gpui::ForegroundExecutor) {
    use std::sync::{Arc, LazyLock};
    // Its threads are never stopped, so all tests share them.
    static DISPATCHER: LazyLock<Arc<gpui::ThreadedDispatcher>> = LazyLock::new(Default::default);
    (
        gpui::BackgroundExecutor::new(DISPATCHER.clone()),
        gpui::ForegroundExecutor::new(DISPATCHER.clone()),
    )
}
mod render;
mod settings;
mod sidebar;
mod tray;
mod update;
mod users;
mod voice;
mod voice_room;
mod watching;
mod worker;
mod workspaces;
use duplex_chat::{Chat, Message};
use duplex_core::*;
use gpui::{prelude::*, *};
use gpui_component::{
    Root,
    input::{Input, InputEvent, InputState},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Board,
    Users,
    Chat,
    Settings,
    Voice,
}

struct View {
    screen: Screen,
    panes: panes::PaneState,
    agent_chat: agent_chat::AgentChatUi,
    creation: Option<Creation>,
    images: images::Images,
    pins: pins::PinsUi,
    inspector: Option<inspector::Inspector>,
    conflicts: conflicts::Conflicts,
    files: files::Files,
    sync: project_sync::ProjectSync,
    board_ui: board::BoardUi,
    history: history::History,
    users_ui: users::UsersUi,
    settings: Option<settings::SettingsUi>,
    app_settings: settings::AppSettings,
    data_dir: std::path::PathBuf,
    editor: Option<editor::OpenEditor>,
    opening_file: Option<(ProjectId, String)>,
    /// Whether the file being opened should show its preview, not its code.
    preview_on_open: bool,
    /// Goes on without the window.
    worker: Entity<worker::Worker>,
    db: worker::Db,
    /// A job uses the database.
    working: bool,
    db_path: Option<std::path::PathBuf>,
    /// Unix timestamp of when this workspace was previously active.
    last_online_at: Option<i64>,
    waiting: std::collections::VecDeque<jobs::Job>,
    pending_refresh: bool,
    channels: Vec<Channel>,
    voice_rooms: Vec<duplex_chat::VoiceRoom>,
    active: ChannelId,
    /// Chosen last, with its messages still on their way.
    opening: Option<ChannelId>,
    messages: Vec<Message>,
    input: Entity<InputState>,
    mode: Mode,
    error: Option<String>,
    peer: PeerId,
    changes: duplex_sync::Changes,
    voice: Entity<voice::Voice>,
    voice_meter: voice::Meter,
    voice_room: voice_room::VoiceRoomUi,
    /// When each message was sent that has not been stored yet.
    sending: std::collections::VecDeque<std::time::Instant>,

    scroll: ScrollHandle,
    /// Scroll state of the structured (table/tree) file preview.
    structured_scroll: ScrollHandle,
    /// The chat history scrollbar, kept separate so its scroll notifications
    /// do not re-render the whole view (see `chat::ScrollbarView`).
    scrollbar: Entity<chat::ScrollbarView>,
    structured_scrollbar: Entity<chat::ScrollbarView>,
    files_scrollbar: Entity<chat::ScrollbarView>,
    /// Last seen sendability of the composer, so typing only re-renders the
    /// root view when the submit button actually flips between states.
    composer_empty: bool,
    more: bool,
    typing_sent: Option<(ChannelId, std::time::Instant)>,
    typing_stop: Option<Task<()>>,
    typing_tick: Option<Task<()>>,
}

impl View {
    fn new(
        worker: Entity<worker::Worker>,
        contents: workspaces::Contents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspaces::Contents {
            channels,
            messages,
            snapshot,
            voice_rooms,
            last_online_at,
        } = contents;
        let data_dir = desktop::root(cx).to_owned();
        let app_settings = desktop::settings(cx).clone();
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        let scrollbar = cx.new(|_| chat::ScrollbarView::new(scroll.clone(), "chat-scrollbar"));
        let structured_scroll = ScrollHandle::new();
        let structured_scrollbar = cx.new(|_| {
            chat::ScrollbarView::with_axis(
                structured_scroll.clone(),
                "structured-scrollbar",
                gpui_component::scroll::ScrollbarAxis::Both,
            )
        });
        let board_ui = board::BoardUi::default();
        let files_scrollbar = cx.new(|_| {
            chat::ScrollbarView::uniform(board_ui.files_scroll(), "project-files-scrollbar")
        });
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("Message #{}", channels[0].name))
        });
        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.run(Command::Submit, window, cx),
            InputEvent::Change => {
                this.on_input_changed(cx);
                // The input re-renders itself; the root view only cares when
                // the submit button flips between enabled and disabled.
                // Notifying per keystroke would rebuild the whole history.
                let empty =
                    this.input.read(cx).value().trim().is_empty() && this.files.pending.is_empty();
                if this.composer_empty != empty {
                    this.composer_empty = empty;
                    cx.notify();
                }
            }
            _ => {}
        })
        .detach();
        cx.subscribe_in(&worker, window, |this, _, event, window, cx| match event {
            worker::Event::Update(update) => this.on_update(*update, window, cx),
            worker::Event::Recorded => this.run(Command::Refresh, window, cx),
            worker::Event::Failed(error) => {
                this.error = Some(error.clone());
                cx.notify();
            }
        })
        .detach();
        let known = (channels.clone(), voice_rooms.clone(), snapshot.1.clone());
        let watch_err = worker.update(cx, |worker, cx| {
            worker.attach();
            worker.know(known.0, known.1, known.2, cx)
        });
        let (workspace_id, peer, db, db_path, store, changes, voice) = {
            let w = worker.read(cx);
            (
                w.id,
                w.peer,
                w.db.clone(),
                w.db_path.clone(),
                w.store.clone(),
                w.changes.clone(),
                w.voice.clone(),
            )
        };
        let mut had_engine = voice.read(cx).has_engine();
        cx.observe(&voice, move |this, voice, cx| {
            // The meter listens to the call while there is one, and on its own otherwise.
            let has_engine = voice.read(cx).has_engine();
            if std::mem::replace(&mut had_engine, has_engine) != has_engine {
                this.sync_voice_meter(cx);
            }
            this.sync_voice_room_ticker(cx);
            cx.notify();
        })
        .detach();
        cx.on_release(|this, cx| this.leave_window(cx)).detach();
        let sync = project_sync::ProjectSync::new(snapshot);
        let agent_chat = agent_chat::AgentChatUi::new(workspace_id, &data_dir, window, cx);
        let mut view = Self {
            screen: Screen::Board,
            panes: panes::PaneState::default(),
            agent_chat,
            images: images::Images::new(channels[0].id),
            pins: Default::default(),
            inspector: None,
            conflicts: Default::default(),
            changes,
            voice,
            voice_meter: Default::default(),
            voice_room: Default::default(),
            sending: Default::default(),
            scroll,
            structured_scroll,
            scrollbar,
            structured_scrollbar,
            files_scrollbar,
            composer_empty: true,
            creation: None,
            files: files::Files::new(store),
            sync,
            board_ui,
            history: Default::default(),
            users_ui: users::UsersUi::new(cx),
            settings: None,
            app_settings,
            data_dir,
            editor: None,
            opening_file: None,
            preview_on_open: false,
            peer,
            voice_rooms,
            worker,
            db,
            working: false,
            db_path,
            last_online_at,
            waiting: Default::default(),
            pending_refresh: false,
            active: channels[0].id,
            opening: None,
            channels,
            more: messages.len() == 50,
            messages,
            input,
            mode: Mode::Send,
            error: watch_err,
            typing_sent: None,
            typing_stop: None,
            typing_tick: None,
        };
        view.load_images(cx);
        view.merge_cached_conflicts(window, cx);
        if cx.has_global::<update::AppUpdater>() {
            let updater = cx.global::<update::AppUpdater>().0.clone();
            let mut had_update = updater.read(cx).available_release().is_some();
            cx.observe(&updater, move |view, updater, cx| {
                let has_update = updater.read(cx).available_release().is_some();
                let badge_changed = has_update != had_update;
                had_update = has_update;
                if view.screen == Screen::Settings || badge_changed {
                    cx.notify();
                }
            })
            .detach();
        }
        view
    }

    fn on_update(
        &mut self,
        update: duplex_sync::Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use duplex_sync::Update;
        match update {
            Update::LiveEdit => self.drain_live_edits(window, cx),
            // The worker takes care of it.
            Update::Voice => {}
            Update::Presence => {
                self.check_attachment_sources(cx);
                self.check_project_sources(cx);
                self.schedule_typing_tick(cx);
                self.sync_new_editor_peers(cx);
                cx.notify();
            }
            Update::Chat | Update::Governance => self.run(Command::Refresh, window, cx),
            Update::Relay => cx.notify(),
        }
    }

    /// The window is gone, but the workspace goes on.
    fn leave_window(&mut self, cx: &mut App) {
        let changes = self.changes.clone();
        let typing = self.typing_sent.take();
        // Neither in a project nor in a file. A new window may say otherwise right after.
        let away = changes.set_activity(Default::default());
        cx.background_spawn(async move {
            if let Some((channel, _)) = typing {
                changes.set_typing(channel, false).await;
            }
            away.await;
        })
        .detach();
        // Nobody looks at it anymore. A screen you share goes on.
        self.voice.update(cx, |voice, cx| voice.stop_watching(cx));
        // Whatever uses the database right now is not worth waiting for.
        if let Some(db) = self.db.try_lock() {
            let now = jiff::Timestamp::now().as_second();
            let _ = db.set_local_state("last_online_at", &now.to_string());
        }
        self.worker.update(cx, |worker, cx| worker.detach(cx));
    }

    fn typing_topic(&self, id: ChannelId) -> ChannelId {
        let Some(channel) = self.channels.iter().find(|c| c.id == id) else {
            return id;
        };
        let project = match channel.project {
            Some(pid) => {
                let Some(project) = self.sync.projects.iter().find(|p| p.id == pid) else {
                    return id;
                };
                Some(project.name.as_str())
            }
            None => None,
        };
        duplex_sync::typing_topic(project, &channel.name)
    }

    fn on_input_changed(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.mode, Mode::Send | Mode::Reply(_)) {
            return;
        }
        let empty = self.input.read(cx).value().trim().is_empty();
        if empty {
            self.stop_typing(cx);
            return;
        }
        let channel = self.typing_topic(self.target());
        let now = std::time::Instant::now();
        let should_send = match self.typing_sent {
            Some((ch, at)) => ch != channel || now.saturating_duration_since(at) >= std::time::Duration::from_secs(2),
            None => true,
        };
        if should_send {
            self.typing_sent = Some((channel, now));
            let changes = self.changes.clone();
            cx.background_executor()
                .spawn(async move { changes.set_typing(channel, true).await })
                .detach();
        }
        let changes = self.changes.clone();
        let executor = cx.background_executor().clone();
        self.typing_stop = Some(cx.spawn(async move |weak, cx| {
            executor.timer(std::time::Duration::from_millis(3500)).await;
            changes.set_typing(channel, false).await;
            weak.update(cx, |v, _| {
                if v.typing_sent.is_some_and(|(ch, _)| ch == channel) {
                    v.typing_sent = None;
                }
            })
            .ok();
        }));
    }

    fn stop_typing(&mut self, cx: &mut Context<Self>) {
        self.typing_stop = None;
        if let Some((channel, _)) = self.typing_sent.take() {
            let changes = self.changes.clone();
            cx.background_executor()
                .spawn(async move { changes.set_typing(channel, false).await })
                .detach();
        }
    }

    fn schedule_typing_tick(&mut self, cx: &mut Context<Self>) {
        // Sleep until the indicator actually expires instead of forcing a
        // full re-render every second while a peer types. Refresh frames
        // and joins/leaves already re-render through Presence transitions.
        let topic = self.typing_topic(self.active);
        let Some(deadline) = self.changes.typing_deadline(topic) else {
            self.typing_tick = None;
            return;
        };
        let count = self.changes.typing(topic).len();
        let wait = deadline.saturating_duration_since(std::time::Instant::now())
            + std::time::Duration::from_millis(10);
        let executor = cx.background_executor().clone();
        self.typing_tick = Some(cx.spawn(async move |weak, cx| {
            executor.timer(wait).await;
            weak.update(cx, |v, cx| {
                v.schedule_typing_tick(cx);
                let now_count = v.changes.typing(v.typing_topic(v.active)).len();
                // Notify if everyone stopped or at least one peer expired.
                if v.typing_tick.is_none() || now_count != count {
                    cx.notify();
                }
            })
            .ok();
        }));
    }
}

fn main() {
    let dir = paths::data_dir();
    duplex_core::log::init(dir.join("duplex.log"));
    duplex_core::log::install_panic_hook();
    duplex_core::log_info!("app", "Duplex starting (data_dir={})", dir.display());
    let instance = match instance::claim(&dir) {
        Ok(Some(instance)) => Some(instance),
        // The one that already runs has shown itself.
        Ok(None) => return,
        Err(e) => {
            duplex_core::log_warn!("app", "Look for a running Duplex: {e}");
            None
        }
    };
    let app = application();
    // Clicking the icon in the Dock.
    app.on_reopen(|cx| desktop::open(None, cx));
    app.with_assets(design::Assets).run(move |cx| {
        cx.set_app_identity("com.duplex.app", "Duplex");
        gpui_component::init(cx);
        notifications::init(cx);
        let app_settings = settings::AppSettings::load(&dir);
        update::init(dir.clone(), app_settings.auto_update, cx);
        design::apply_theme(
            app_settings.theme.as_deref(),
            &dir,
            app_settings.ui_font.as_deref(),
            app_settings.mono_font.as_deref(),
            cx,
        );
        desktop::init(dir, app_settings, instance, cx);
        desktop::start(cx);
    });
}

/// One that can go on without a window. Linux wants to know that from the start.
fn application() -> Application {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    return gpui_platform::linux(WindowingModes::all());
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    gpui_platform::application()
}
