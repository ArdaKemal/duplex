mod creation;
mod images;
use creation::{Creation, Kind};
use gpui_component::WindowExt;
mod design;
mod files;
mod network;
const DATABASE: &str = "workspace.sqlite3";
mod render;
use duplex_chat::{Chat, Message};
use duplex_core::*;
use gpui::{prelude::*, *};
use gpui_component::{
    Root,
    input::{Input, InputEvent, InputState},
};

#[derive(Clone, Copy)]
enum Mode {
    Send,
    Reply(MessageId),
    Edit(MessageId),
}
#[derive(Clone, Copy)]
enum Command {
    Select(ChannelId),
    Submit,
    Open(Kind),
    Create,
    Delete(MessageId),
    Older,
    Refresh,
    Compose(Mode),
}

struct View {
    creation: Option<Creation>,
    images: images::Images,
    files: files::Files,
    db: Option<Chat>,
    channels: Vec<Channel>,
    active: ChannelId,
    messages: Vec<Message>,
    input: Entity<InputState>,
    mode: Mode,
    error: Option<String>,
    peer: PeerId,
    changes: duplex_sync::Changes,
    pending_refresh: bool,

    scroll: ScrollHandle,
    more: bool,
}

impl View {
    fn new(
        db: Chat,
        channels: Vec<Channel>,
        messages: Vec<Message>,
        changes: duplex_sync::Changes,
        updates: async_channel::Receiver<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("Message #{}", channels[0].name))
        });
        window.focus(&input.focus_handle(cx), cx);
        cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.run(Command::Submit, window, cx)
            }
        })
        .detach();
        cx.spawn_in(window, async move |weak, cx| {
            while updates.recv().await.is_ok() {
                if weak
                    .update_in(cx, |view, window, cx| {
                        view.run(Command::Refresh, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut view = Self {
            images: images::Images::new(channels[0].id),
            changes,
            pending_refresh: false,
            scroll,
            creation: None,
            files: files::Files::new(db.files.clone()),
            peer: db.peer(),

            db: Some(db),
            active: channels[0].id,
            channels,
            more: messages.len() == 50,
            messages,
            input,
            mode: Mode::Send,
            error: None,
        };
        view.load_images(cx);
        view
    }

    fn compose(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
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
            Mode::Send => format!("Message #{}", self.current().name),
        };
        self.input.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            s.set_value(text, window, cx);
        });
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn run(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Command::Open(kind) = cmd {
            return self.open_creation(kind, window, cx);
        }
        if self.db.is_none() {
            self.pending_refresh |= matches!(cmd, Command::Refresh);
            return;
        }
        if !matches!(cmd, Command::Refresh) {
            self.error = None;
        }
        if let Command::Compose(mode) = cmd {
            return self.compose(mode, window, cx);
        }
        let creation = if matches!(cmd, Command::Create) {
            let Some(form) = self.creation.as_mut() else {
                return;
            };
            if form.saving {
                return;
            }
            let name = form.input.read(cx).value();
            if name.trim().is_empty() {
                form.error = Some("Enter a name".into());
                cx.notify();
                return;
            }
            form.error = None;
            form.saving = true;
            Some((form.kind, name))
        } else {
            None
        };
        let mut db = self.db.take().unwrap();
        let mut active = self.active;
        let project = self
            .channels
            .iter()
            .find(|c| c.id == active)
            .and_then(|c| c.project);
        let mode = self.mode;
        let text = self.input.read(cx).value();
        let preserve_draft =
            !text.is_empty() || !self.files.pending.is_empty() || !matches!(mode, Mode::Send);
        let before = self.messages.last().map(|m| m.seq);
        let paths = if matches!(cmd, Command::Submit) {
            self.files.pending.clone()
        } else {
            Vec::new()
        };
        let changes = self.changes.clone();
        let limit = if matches!(cmd, Command::Refresh) {
            self.messages.len().max(50) as u32
        } else {
            50
        };
        let task = cx.background_executor().spawn(async move {
            let result = (|| -> anyhow::Result<_> {
                match cmd {
                    Command::Select(id) => active = id,
                    Command::Delete(id) => db.delete(id)?,
                    Command::Create => {
                        let (kind, name) = creation.unwrap();
                        let created = match kind {
                            Kind::Project => db.create_project(&name)?,
                            Kind::Channel => db.create_channel(project, &name)?,
                        };
                        if !preserve_draft {
                            active = created;
                        }
                    }
                    Command::Submit => match mode {
                        Mode::Edit(id) => db.edit(id, &text)?,
                        Mode::Send | Mode::Reply(_) => {
                            let reply = if let Mode::Reply(id) = mode {
                                Some(id)
                            } else {
                                None
                            };
                            let (attachments, images) =
                                files::prepare(&db.files, &db.images(active), &paths)?;
                            db.send_message(active, &text, reply, &attachments, &images)?;
                        }
                    },
                    Command::Older | Command::Refresh => {}
                    Command::Open(_) | Command::Compose(_) => unreachable!(),
                }
                if matches!(cmd, Command::Delete(_) | Command::Submit | Command::Create) {
                    changes.wake();
                }
                let cursor = if matches!(cmd, Command::Older) {
                    before
                } else {
                    None
                };
                Ok((active, db.channels()?, db.history(active, cursor, limit)?))
            })();
            (db, result)
        });
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let (db, result) = task.await;
            weak.update_in(cx, |this, window, cx| {
                this.db = Some(db);
                match result {
                    Ok((active, channels, messages)) => {
                        if matches!(cmd, Command::Create)
                            && let Some(form) = this.creation.take()
                        {
                            window.close_dialog_by_id(form.id, cx);
                        }
                        this.active = active;
                        this.channels = channels;
                        this.more = messages.len() == limit as usize;
                        if matches!(cmd, Command::Older) {
                            this.messages.extend(messages)
                        } else {
                            this.messages = messages;
                            let at_bottom =
                                this.scroll.max_offset().y + this.scroll.offset().y <= px(1.);
                            if matches!(cmd, Command::Submit | Command::Select(_))
                                || (matches!(cmd, Command::Create) && !preserve_draft)
                                || (matches!(cmd, Command::Refresh) && at_bottom)
                            {
                                this.scroll.scroll_to_bottom();
                            }
                            if !(matches!(cmd, Command::Refresh)
                                || matches!(cmd, Command::Create) && preserve_draft)
                                && (!matches!(cmd, Command::Delete(_))
                                    || matches!(this.mode, Mode::Edit(_)))
                            {
                                this.compose(Mode::Send, window, cx);
                            }
                        }
                    }
                    Err(e) if matches!(cmd, Command::Create) && this.creation.is_some() => {
                        let form = this.creation.as_mut().unwrap();
                        form.saving = false;
                        form.error = Some(if e.to_string().contains("UNIQUE constraint failed") {
                            "That name is already in use".into()
                        } else {
                            e.to_string()
                        });
                        window.focus(&form.input.focus_handle(cx), cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                this.load_images(cx);
                if std::mem::take(&mut this.pending_refresh) {
                    this.run(Command::Refresh, window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
fn main() {
    gpui_platform::application().run(|cx| {
        gpui_component::init(cx);
        gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let executor = cx.background_executor().clone();
        let load = cx.background_executor().spawn(async move {
            let dir =
                std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"))
                    .join("Duplex");
            std::fs::create_dir_all(&dir).expect("Create Duplex data directory");
            let db = Chat::open(dir.join(DATABASE)).expect("Open chat");
            let channels = db.channels().expect("Load channels");
            let messages = db.history(channels[0].id, None, 50).expect("Load history");
            let (tx, updates) = async_channel::bounded(1);
            let network = network::start(&dir, executor, tx);
            (db, channels, messages, network, updates)
        });
        cx.spawn(async move |cx| {
            let (db, channels, messages, network, updates) = load.await;
            cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("Duplex".into()),
                        ..Default::default()
                    }),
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
                            network.unwrap_or_default(),
                            updates,
                            window,
                            cx,
                        );
                        view.error = err;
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
