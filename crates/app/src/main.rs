mod design;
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
    Project,
    Channel,
}
#[derive(Clone, Copy)]
enum Command {
    Select(ChannelId),
    Submit,
    Delete(MessageId),
    Older,
    Compose(Mode),
}

struct View {
    db: Option<Chat>,
    channels: Vec<Channel>,
    active: ChannelId,
    messages: Vec<Message>,
    input: Entity<InputState>,
    mode: Mode,
    error: Option<String>,
    peer: PeerId,

    scroll: ScrollHandle,
    more: bool,
}

impl View {
    fn new(
        db: Chat,
        channels: Vec<Channel>,
        messages: Vec<Message>,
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
        Self {
            scroll,
            peer: db.peer(),

            db: Some(db),
            active: channels[0].id,
            channels,
            more: messages.len() == 50,
            messages,
            input,
            mode: Mode::Send,
            error: None,
        }
    }

    fn compose(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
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
            Mode::Project => "Project name".into(),
            Mode::Channel => "Channel name".into(),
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
        if self.db.is_none() {
            return;
        }
        self.error = None;
        if let Command::Compose(mode) = cmd {
            return self.compose(mode, window, cx);
        }
        let mut db = self.db.take().unwrap();
        let mut active = self.active;
        let project = self
            .channels
            .iter()
            .find(|c| c.id == active)
            .and_then(|c| c.project);
        let mode = self.mode;
        let text = self.input.read(cx).value();
        let before = self.messages.last().map(|m| m.seq);
        let task = cx.background_executor().spawn(async move {
            let result = (|| -> duplex_chat::Result<_> {
                match cmd {
                    Command::Select(id) => active = id,
                    Command::Delete(id) => db.delete(id)?,
                    Command::Submit => match mode {
                        Mode::Project => active = db.create_project(&text)?,
                        Mode::Channel => active = db.create_channel(project, &text)?,
                        Mode::Edit(id) => db.edit(id, &text)?,
                        Mode::Send | Mode::Reply(_) => {
                            let reply = if let Mode::Reply(id) = mode {
                                Some(id)
                            } else {
                                None
                            };
                            db.send(active, &text, reply, &[])?;
                        }
                    },
                    Command::Older => {}
                    Command::Compose(_) => unreachable!(),
                }
                let cursor = if matches!(cmd, Command::Older) {
                    before
                } else {
                    None
                };
                Ok((active, db.channels()?, db.history(active, cursor, 50)?))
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
                        this.active = active;
                        this.channels = channels;
                        this.more = messages.len() == 50;
                        if matches!(cmd, Command::Older) {
                            this.messages.extend(messages)
                        } else {
                            this.messages = messages;
                            if !matches!(cmd, Command::Delete(_)) {
                                this.scroll.scroll_to_bottom();
                            }
                            if !matches!(cmd, Command::Delete(_))
                                || matches!(this.mode, Mode::Edit(_))
                            {
                                this.compose(Mode::Send, window, cx);
                            }
                        }
                    }
                    Err(e) => this.error = Some(e.to_string()),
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
        let load = cx.background_executor().spawn(async {
            let dir =
                std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"))
                    .join("Duplex");
            std::fs::create_dir_all(&dir).expect("Create Duplex data directory");
            let db = Chat::open(dir.join("chat.sqlite3")).expect("Open chat");
            let channels = db.channels().expect("Load channels");
            let messages = db.history(channels[0].id, None, 50).expect("Load history");
            (db, channels, messages)
        });
        cx.spawn(async move |cx| {
            let (db, channels, messages) = load.await;
            cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("Duplex".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| View::new(db, channels, messages, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .await
            .expect("Open Duplex");
        })
        .detach();
    });
}
