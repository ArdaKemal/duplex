//! What people ask for in the chat and sidebar. Each command takes effect on screen at once,
//! and reaches the database in its turn.

use super::*;
use crate::board::Named;
use std::time::{Duration, Instant};

const PAGE: u32 = 50;
/// The most messages to load for getting to an old one, as all of them are laid out.
const MAX_JUMP: u32 = 1000;
/// How long a message may take before it is worth a mention.
pub const SLOW: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
pub enum Mode {
    Send,
    Reply(MessageId),
    Edit(MessageId),
}

impl Mode {
    fn concerns(self, message: MessageId) -> bool {
        matches!(self, Self::Reply(id) | Self::Edit(id) if id == message)
    }
}

#[derive(Clone, Copy)]
pub enum Command {
    ShowBoard,
    ShowUsers,
    ShowVoice(VoiceRoomId),
    Select(ChannelId),
    Submit,
    Open(Kind),
    Create,
    Delete(MessageId),
    Older,
    Refresh,
    Compose(Mode),
}

/// Everything on screen that comes from the database.
struct Loaded {
    channels: Vec<Channel>,
    voice_rooms: Vec<duplex_chat::VoiceRoom>,
    messages: Vec<Message>,
    /// Whether there may be older messages.
    more: bool,
    snapshot: project_sync::Snapshot,
    incoming: Vec<duplex_chat::IncomingMessage>,
}

fn load(
    db: &Chat,
    channel: ChannelId,
    before: Option<i64>,
    limit: u32,
    after_seq: Option<i64>,
) -> anyhow::Result<Loaded> {
    let messages = db.history(channel, before, limit)?;
    let incoming = match after_seq {
        Some(seq) => db.messages_since(seq, PAGE)?,
        None => Vec::new(),
    };
    Ok(Loaded {
        channels: db.channels()?,
        voice_rooms: db.voice_rooms()?,
        more: messages.len() == limit as usize,
        messages,
        snapshot: project_sync::load_project_snapshot(db)?,
        incoming,
    })
}

impl View {
    pub fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::ShowBoard => {
                if self.screen == Screen::Settings {
                    self.save_settings(cx);
                }
                self.stop_typing(cx);
                self.screen = Screen::Board;
                self.stop_voice_meter(cx);
                self.panes.active = panes::Pane::L0;
                self.sync_project_chat_detail(window, cx);
            }
            Command::ShowUsers => {
                if self.screen == Screen::Settings {
                    self.save_settings(cx);
                }
                self.stop_typing(cx);
                self.screen = Screen::Users;
                self.stop_voice_meter(cx);
            }
            Command::ShowVoice(room) => {
                self.voice_room.shown = Some(room);
                self.voice_room.hover = None;
                self.voice_room.close_panels();
                if self.screen == Screen::Settings {
                    self.save_settings(cx);
                }
                self.stop_typing(cx);
                self.screen = Screen::Voice;
                self.stop_voice_meter(cx);
                self.sync_voice_room_ticker(cx);
            }
            Command::Open(kind) => self.open_creation(kind, window, cx),
            Command::Compose(mode) => {
                self.error = None;
                self.compose(mode, window, cx);
            }
            Command::Select(channel) => {
                if self.screen == Screen::Settings {
                    self.save_settings(cx);
                }
                self.error = None;
                let project = self
                    .channels
                    .iter()
                    .find(|c| c.id == channel)
                    .and_then(|c| c.project);
                if let Some(pid) = project {
                    self.screen = Screen::Board;
                    if self.sync.selected != Some(pid) {
                        self.sync.selected = Some(pid);
                        self.board_ui.editing_exclusions = None;
                        self.board_ui.creating_file = None;
                        self.board_ui.active_category = None;
                    }
                    self.panes.detail = Some(panes::Detail::Chat);
                    self.panes.active = panes::Pane::L2;
                } else {
                    self.screen = Screen::Chat;
                }
                self.stop_voice_meter(cx);
                self.open_channel(channel, window, cx);
                self.clear_channel_notification(channel, cx);
            }
            Command::Submit => self.submit(window, cx),
            Command::Create => self.create(window, cx),
            Command::Delete(message) => self.delete(message, window, cx),
            Command::Older => self.load_older(window, cx),
            Command::Refresh => {
                // The background DB load notifies when it finishes; notifying
                // here would only redraw stale state (or a no-op queue mark).
                self.refresh(window, cx);
                return;
            }
        }
        cx.notify();
    }

    /// The channel that was chosen last, even if its messages are still on their way.
    pub fn target(&self) -> ChannelId {
        self.opening.unwrap_or(self.active)
    }

    fn is_composer_empty(&self, cx: &App) -> bool {
        matches!(self.mode, Mode::Send)
            && self.files.pending.is_empty()
            && self.input.read(cx).value().is_empty()
    }

    fn compose(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_composer(mode, window, cx);
        window.focus(&self.input.focus_handle(cx), cx);
    }

    fn reset_composer(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.files.pending.clear();
        self.mode = mode;
        let text = match mode {
            Mode::Edit(id) => self
                .messages
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.body.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let placeholder = match mode {
            Mode::Reply(_) => "Write a reply".into(),
            Mode::Edit(_) => "Edit message".into(),
            Mode::Send => {
                let target = self.target();
                let channel = self.channels.iter().find(|c| c.id == target);
                format!("Message #{}", channel.unwrap_or(self.current()).name)
            }
        };
        let empty = text.trim().is_empty() && self.files.pending.is_empty();
        self.input.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            s.set_value(text, window, cx);
        });
        // `set_value` emits no Change event, so resync the flip tracker here.
        self.composer_empty = empty;
    }

    /// Takes over what was loaded, apart from the messages.
    fn show(
        &mut self,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Message> {
        self.sync.apply(loaded.snapshot);
        if self
            .sync
            .selected
            .is_some_and(|id| self.sync.project(id).is_none())
        {
            self.sync.selected = None;
        }
        self.channels = loaded.channels;
        let (channels, projects) = (self.channels.clone(), self.sync.projects.clone());
        let rooms = loaded.voice_rooms.clone();
        let error = self.worker.update(cx, |worker, cx| {
            worker.know(channels, rooms, projects, cx)
        });
        if error.is_some() {
            self.error = error;
        }
        self.set_voice_rooms(loaded.voice_rooms, window, cx);
        self.more = loaded.more;
        self.follow_open_file(window, cx);
        self.merge_cached_conflicts(window, cx);
        self.schedule_typing_tick(cx);
        self.sync_new_editor_peers(cx);
        loaded.messages
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Once is enough, after everything else that is going to change something.
        if self.is_busy() {
            self.pending_refresh = true;
            return;
        }
        let channel = self.active;
        let limit = (self.messages.len() as u32).max(PAGE);
        let after_seq = self.worker.read(cx).notifications.last_seen_seq;
        self.start(
            window,
            cx,
            move |db| load(db, channel, None, limit, Some(after_seq)),
            |this, loaded, window, cx| match loaded {
                Ok(loaded) => {
                    let incoming = loaded.incoming.clone();
                    this.messages = this.show(loaded, window, cx);
                    if this.pins.found.is_none()
                        && this.scroll.max_offset().y + this.scroll.offset().y <= px(1.) {
                        this.scroll.scroll_to_bottom();
                    }
                    this.load_images(cx);
                    this.check_project_sources(cx);
                    let audience = this.audience(window);
                    this.worker.update(cx, |worker, cx| {
                        worker.notify_incoming(&incoming, &audience, cx);
                        worker.notify_requests(&audience, cx);
                    });
                }
                Err(e) => this.error = Some(e.to_string()),
            },
        );
    }

    pub(super) fn open_channel(
        &mut self,
        channel: ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_typing(cx);
        self.opening = Some(channel);
        let jump = self.pins.jump.take().filter(|jump| jump.channel == channel);
        self.pins.found = None;
        self.reset_composer(Mode::Send, window, cx);
        if self.screen == Screen::Chat
            || (self.screen == Screen::Board && self.panes.detail == Some(panes::Detail::Chat))
        {
            window.focus(&self.input.focus_handle(cx), cx);
        }
        self.with_db(
            window,
            cx,
            move |db| {
                let limit = match jump {
                    // With a few older ones, to see what it was about.
                    Some(jump) => db.count_from(channel, jump.seq)?.saturating_add(10),
                    None => PAGE,
                };
                let limit = if limit > MAX_JUMP { PAGE } else { limit.max(PAGE) };
                load(db, channel, None, limit, None)
            },
            move |this, loaded, window, cx| {
                if this.opening != Some(channel) {
                    // Another one was chosen since.
                    return;
                }
                this.opening = None;
                match loaded {
                    Ok(loaded) => {
                        this.active = channel;
                        this.messages = this.show(loaded, window, cx);
                        // Never both: the bottom would win.
                        if !jump.is_some_and(|jump| this.reveal_message(jump.message, cx)) {
                            this.scroll.scroll_to_bottom();
                        }
                        this.load_images(cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
            },
        );
    }

    fn load_older(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.in_turn(window, cx, |this, window, cx| {
            if !this.more {
                return;
            }
            let channel = this.active;
            let before = this.messages.last().map(|m| m.seq);
            this.start(
                window,
                cx,
                move |db| load(db, channel, before, PAGE, None),
                |this, loaded, window, cx| match loaded {
                    Ok(loaded) => {
                        let older = this.show(loaded, window, cx);
                        this.messages.extend(older);
                        this.load_images(cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                },
            );
        });
    }

    fn delete(&mut self, message: MessageId, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.in_turn(window, cx, move |this, window, cx| {
            // It may have been clicked twice.
            let mut open = this.messages.iter().filter(|m| m.deleted.is_none());
            if !open.any(|m| m.id == message) {
                return;
            }
            let channel = this.active;
            let limit = (this.messages.len() as u32).max(PAGE);
            let changes = this.changes.clone();
            this.start(
                window,
                cx,
                move |db| {
                    db.delete(message)?;
                    changes.wake();
                    load(db, channel, None, limit, None)
                },
                move |this, loaded, window, cx| match loaded {
                    Ok(loaded) => {
                        this.messages = this.show(loaded, window, cx);
                        if this.mode.concerns(message) {
                            this.compose(Mode::Send, window, cx);
                        }
                        this.load_images(cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                },
            );
        });
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.mode;
        let text = self.input.read(cx).value().to_string();
        let has_files = !self.files.pending.is_empty() && !matches!(mode, Mode::Edit(_));
        if text.trim().is_empty() && !has_files {
            self.error = Some(duplex_chat::Error::Empty.to_string());
            return;
        }
        self.error = None;
        self.stop_typing(cx);
        let target = self.target();
        let files = std::mem::take(&mut self.files.pending);
        self.compose(Mode::Send, window, cx);
        self.sending.push_back(Instant::now());
        let timer = cx.background_executor().timer(SLOW);
        cx.spawn(async move |weak, cx| {
            timer.await;
            weak.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();

        self.in_turn(window, cx, move |this, window, cx| {
            let shown = this.active;
            let changes = this.changes.clone();
            let (body, drafts) = (text.clone(), files.clone());
            this.start(
                window,
                cx,
                move |db| {
                    match mode {
                        Mode::Edit(id) => db.edit(id, &body)?,
                        Mode::Send | Mode::Reply(_) => {
                            let reply = match mode {
                                Mode::Reply(id) => Some(id),
                                _ => None,
                            };
                            let (attachments, images) =
                                files::prepare(&db.files, &db.images(target), &drafts)?;
                            db.send_message(target, &body, reply, &attachments, &images)?;
                        }
                    }
                    changes.wake();
                    load(db, shown, None, PAGE, None)
                },
                move |this, loaded, window, cx| {
                    this.sending.pop_front();
                    match loaded {
                        Ok(loaded) => {
                            this.messages = this.show(loaded, window, cx);
                            this.scroll.scroll_to_bottom();
                            this.load_images(cx);
                        }
                        Err(e) if this.target() == target && this.is_composer_empty(cx) => {
                            this.error = Some(e.to_string());
                            this.compose(mode, window, cx);
                            this.files.pending = files;
                            let empty = text.trim().is_empty();
                            this.input.update(cx, |s, cx| s.set_value(text, window, cx));
                            this.composer_empty = empty && this.files.pending.is_empty();
                        }
                        // Something else is being written by now. The text is still worth keeping.
                        Err(e) => this.error = Some(format!("{e} - not sent: {text}")),
                    }
                },
            );
        });
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let Some(form) = self.creation.as_mut().filter(|form| !form.saving) else {
            return;
        };
        let kind = form.kind;
        let name = form.input.read(cx).value();
        if name.trim().is_empty() {
            form.error = Some("Enter a name".into());
            return;
        }
        form.error = None;
        form.saving = true;
        let changes = self.changes.clone();
        self.in_turn(window, cx, move |this, window, cx| {
            let shown = this.active;
            let limit = (this.messages.len() as u32).max(PAGE);
            this.start(
                window,
                cx,
                move |db| -> anyhow::Result<_> {
                    let created = match kind {
                        Kind::Project => Named::Channel(db.create_project(&name)?),
                        Kind::Channel => Named::Channel(db.create_channel(&name)?),
                        Kind::VoiceRoom => Named::VoiceRoom(db.create_voice_room(&name)?),
                    };
                    changes.wake();
                    Ok((created, load(db, shown, None, limit, None)?))
                },
                move |this, created, window, cx| match created {
                    Ok((created, loaded)) => {
                        if let Some(form) = this.creation.take() {
                            window.close_dialog_by_id(form.id, cx);
                        }
                        this.messages = this.show(loaded, window, cx);
                        let channel = match created {
                            Named::Channel(channel) => channel,
                            Named::VoiceRoom(room) => {
                                return this.run(Command::ShowVoice(room), window, cx);
                            }
                        };
                        if matches!(kind, Kind::Project) {
                            let mut channels = this.channels.iter();
                            let created = channels.find(|c| c.id == channel);
                            this.sync.selected = created.and_then(|c| c.project);
                            this.panes.active = panes::Pane::L1;
                        }
                        // Nobody's draft moves to another channel.
                        if this.opening.is_none() && this.is_composer_empty(cx) {
                            this.open_channel(channel, window, cx);
                        }
                    }
                    Err(e) => {
                        let message = if e.to_string().contains("UNIQUE constraint failed") {
                            "That name is already in use".to_owned()
                        } else {
                            e.to_string()
                        };
                        match this.creation.as_mut() {
                            Some(form) => {
                                form.saving = false;
                                form.error = Some(message);
                                let field = form.input.focus_handle(cx);
                                window.focus(&field, cx);
                            }
                            None => this.error = Some(message),
                        }
                    }
                },
            );
        });
    }
}
