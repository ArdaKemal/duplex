mod agent_chat;
mod agent_scope;
mod agent_tools;
mod board;
mod chat;
mod commands;
mod conflicts;
mod creation;
mod editor;
mod images;
mod inspector;
mod jobs;
mod panes;
mod project_sync;
use commands::{Command, Mode};
use creation::{Creation, Kind};
use gpui_component::WindowExt;
mod design;
mod files;
mod network;
const DATABASE: &str = "workspace.sqlite3";
mod render;
mod settings;
mod sidebar;
mod users;
mod watching;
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
}

struct View {
    screen: Screen,
    panes: panes::PaneState,
    agent_chat: agent_chat::AgentChatUi,
    creation: Option<Creation>,
    images: images::Images,
    inspector: Option<inspector::Inspector>,
    conflicts: conflicts::Conflicts,
    files: files::Files,
    sync: project_sync::ProjectSync,
    board_ui: board::BoardUi,
    users_ui: users::UsersUi,
    settings: Option<settings::SettingsUi>,
    app_settings: settings::AppSettings,
    data_dir: std::path::PathBuf,
    editor: Option<editor::OpenEditor>,
    opening_file: Option<(ProjectId, String)>,
    /// Away while a job uses it.
    db: Option<Chat>,
    waiting: std::collections::VecDeque<jobs::Job>,
    pending_refresh: bool,
    channels: Vec<Channel>,
    active: ChannelId,
    /// Chosen last, with its messages still on their way.
    opening: Option<ChannelId>,
    messages: Vec<Message>,
    input: Entity<InputState>,
    mode: Mode,
    error: Option<String>,
    peer: PeerId,
    changes: duplex_sync::Changes,
    /// When each message was sent that has not been stored yet.
    sending: std::collections::VecDeque<std::time::Instant>,

    scroll: ScrollHandle,
    more: bool,
    typing_sent: Option<(ChannelId, std::time::Instant)>,
    typing_stop: Option<Task<()>>,
    typing_tick: Option<Task<()>>,
}

impl View {
    fn new(
        db: Chat,
        channels: Vec<Channel>,
        messages: Vec<Message>,
        snapshot: project_sync::Snapshot,
        changes: duplex_sync::Changes,
        updates: async_channel::Receiver<duplex_sync::Update>,
        data_dir: std::path::PathBuf,
        app_settings: settings::AppSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("Message #{}", channels[0].name))
        });
        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.run(Command::Submit, window, cx),
            InputEvent::Change => {
                this.on_input_changed(cx);
                cx.notify();
            }
            _ => {}
        })
        .detach();
        cx.spawn_in(window, async move |weak, cx| {
            while let Ok(update) = updates.recv().await {
                let res = weak.update_in(cx, |view, window, cx| match update {
                    duplex_sync::Update::LiveEdit => {
                        view.drain_live_edits(window, cx);
                    }
                    duplex_sync::Update::Presence => {
                        view.check_attachment_sources(cx);
                        view.schedule_typing_tick(cx);
                        view.sync_new_editor_peers(cx);
                        cx.notify();
                    }
                    duplex_sync::Update::Chat => {
                        view.run(Command::Refresh, window, cx);
                    }
                    duplex_sync::Update::Governance => {
                        view.run(Command::Refresh, window, cx);
                    }
                    duplex_sync::Update::Relay => {
                        cx.notify();
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Unbounded, because an event that does not fit would be an edit that never syncs.
        let (watch_tx, watch_rx) = async_channel::unbounded();
        let (scan_tx, scan_rx) = async_channel::unbounded();
        let mut sync = project_sync::ProjectSync::new(snapshot, watch_tx, scan_tx);
        let watch_err = sync.sync_watchers();
        let agent_chat = agent_chat::AgentChatUi::new(window, cx);
        let mut view = Self {
            screen: Screen::Board,
            panes: panes::PaneState::default(),
            agent_chat,
            images: images::Images::new(channels[0].id),
            inspector: None,
            conflicts: Default::default(),
            changes,
            sending: Default::default(),
            scroll,
            creation: None,
            files: files::Files::new(db.files.clone()),
            sync,
            board_ui: board::BoardUi::default(),
            users_ui: users::UsersUi::default(),
            settings: None,
            app_settings,
            data_dir,
            editor: None,
            opening_file: None,
            peer: db.peer(),

            db: Some(db),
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
        view.start_watch_listener(watch_rx, window, cx);
        view.start_scanner(scan_rx, window, cx);
        view.load_images(cx);
        view.merge_cached_conflicts(window, cx);
        view.broadcast_activity(cx);
        view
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
        let channel = self.target();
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
        if self.changes.typing(self.active).is_empty() {
            self.typing_tick = None;
            return;
        }
        let executor = cx.background_executor().clone();
        self.typing_tick = Some(cx.spawn(async move |weak, cx| {
            executor.timer(std::time::Duration::from_secs(1)).await;
            weak.update(cx, |v, cx| {
                v.schedule_typing_tick(cx);
                cx.notify();
            })
            .ok();
        }));
    }
}
fn main() {
    gpui_platform::application()
        .with_assets(design::Assets)
        .run(|cx| {
        gpui_component::init(cx);
        let dir = settings::data_dir();
        let app_settings = settings::AppSettings::load(&dir);
        design::apply_theme(
            app_settings.ui_font.as_deref(),
            app_settings.mono_font.as_deref(),
            cx,
        );
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let executor = cx.background_executor().clone();
        let load_dir = dir.clone();
        let load = cx.background_executor().spawn(async move {
            std::fs::create_dir_all(&load_dir).expect("Create Duplex data directory");
            let db = Chat::open(load_dir.join(DATABASE)).expect("Open chat");
            let channels = db.channels().expect("Load channels");
            let messages = db.history(channels[0].id, None, 50).expect("Load history");
            let snapshot = project_sync::load_project_snapshot(&db).expect("Load projects");
            let (tx, updates) = async_channel::bounded(16);
            let network = network::start(&load_dir, executor, tx);
            (db, channels, messages, snapshot, network, updates)
        });
        cx.spawn(async move |cx| {
            let (db, channels, messages, snapshot, network, updates) = load.await;
            cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("Duplex".into()),
                        ..Default::default()
                    }),
                    window_min_size: Some(size(px(860.), px(560.))),
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| {
                        let err = network
                            .as_ref()
                            .err()
                            .map(|e| format!("Peer connection failed - {e:#}"));
                        let mut view = View::new(
                            db,
                            channels,
                            messages,
                            snapshot,
                            network.unwrap_or_default(),
                            updates,
                            dir,
                            app_settings,
                            window,
                            cx,
                        );
                        if err.is_some() {
                            view.error = err;
                        }
                        view
                    });
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .await
            .expect("Open Duplex");
        })
        .detach();
    });
}
