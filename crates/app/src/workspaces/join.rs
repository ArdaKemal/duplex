use super::*;
use crate::design::*;
use duplex_sync::JoinStatus;
use duplex_sync::{InviteCode, LinkCode};

pub(super) enum Invitation {
    Join(InviteCode, String),
    Link(LinkCode, String),
}

impl Invitation {
    fn id(&self) -> Uuid {
        match self {
            Self::Join(code, _) => code.workspace_id,
            Self::Link(code, _) => code.workspace_id,
        }
    }

    pub(super) async fn accept(
        self,
        root: PathBuf,
        executor: BackgroundExecutor,
        progress: async_channel::Sender<&'static str>,
    ) -> anyhow::Result<Loaded> {
        let id = self.id();

        let dir = storage::prepare_join(&root, id)?;
        let (tx, rx) = async_channel::unbounded();
        let connection = network::start(&dir, false, executor, tx)?;
        match self {
            Invitation::Join(code, name) => connection.changes.request_join(code, name)?,
            Invitation::Link(code, name) => connection.changes.request_device_link(code, name)?,
        }
        let mut waiting = false;
        loop {
            match connection.changes.join_status() {
                JoinStatus::Accepted { .. } => {
                    // Adoption changes the database ID. Reopen before creating any view,
                    // watchers or jobs that might otherwise cache the temporary ID.
                    let db = Chat::open(dir.join(DATABASE))?;
                    anyhow::ensure!(
                        db.workspace().0 == id && connection.changes.local_user_id().is_some(),
                        "Workspace membership could not be verified"
                    );
                    return Loaded::read(db, Some(connection), rx);
                }
                JoinStatus::Declined => anyhow::bail!("Request declined"),
                JoinStatus::Failed(reason) => anyhow::bail!("{reason}"),
                JoinStatus::PendingApproval { .. } if !waiting => {
                    waiting = true;
                    progress.send("Waiting for approval…").await?;
                }
                _ => {}
            }
            rx.recv().await?;
        }
    }
}

impl Workspaces {
    fn start_join(&mut self, invitation: Invitation, window: &mut Window, cx: &mut Context<Self>) {
        let id = invitation.id();
        if let Some(index) = self
            .sessions
            .iter()
            .position(|s| s.id == id && s.accessible(cx))
        {
            self.activate(index, window, cx);
            return;
        }
        let root = desktop::root(cx).to_owned();
        let executor = cx.background_executor().clone();
        self.status = Some("Connecting to workspace…".into());
        self.error = None;
        let (progress, updates) = async_channel::unbounded();
        let task = executor
            .clone()
            .spawn(invitation.accept(root, executor, progress));
        self.pending = Some(cx.spawn_in(window, async move |weak, cx| {
            while let Ok(status) = updates.recv().await {
                if weak
                    .update(cx, |host, cx| {
                        host.status = Some(status.into());
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = task.await;
            weak.update_in(cx, |host, window, cx| {
                host.pending = None;
                host.status = None;
                host.finish(result, window, cx);
            })
            .ok();
        }));
    }
}

pub struct JoinModal {
    pub name: Entity<InputState>,
    pub code: Entity<InputState>,
    pub error: Option<String>,
    _subs: Vec<Subscription>,
}

impl Workspaces {
    pub(super) fn open_join_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.join.is_some() {
            return;
        }
        let default_name = self
            .current()
            .and_then(|session| session.member(cx))
            .map(|m| m.display_name)
            .unwrap_or_default();
        let name = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Name (or device name)");
            s.set_value(default_name, window, cx);
            s
        });
        let code = cx
            .new(|cx| InputState::new(window, cx).placeholder("Paste invite or device link code"));
        let s1 = cx.subscribe_in(&code, window, |this, _, event, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_join_dialog(w, cx);
            }
        });
        let owner = cx.weak_entity();
        let name_field = name.clone();
        let code_field = code.clone();

        window.open_dialog(cx, move |dialog, _, cx| {
            let err = owner
                .upgrade()
                .and_then(|v| v.read(cx).join.as_ref()?.error.clone());
            let close_v = owner.clone();
            let cancel_v = owner.clone();
            let submit_v = owner.clone();
            let ok_v = owner.clone();
            dialog_frame(dialog)
                .w(px(420.))
                .title("Join or link device")
                .close_button(false)
                .on_ok(move |_, w, cx| {
                    let _ = ok_v.update(cx, |v, cx| v.submit_join_dialog(w, cx));
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = close_v.update(cx, |v, _| v.join = None);
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .pt_1()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(Type::Label)
                                        .text_color(text::secondary())
                                        .child("Display / device name"),
                                )
                                .child(Input::new(&name_field).rounded(radius::BUTTON)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(Type::Label)
                                        .text_color(text::secondary())
                                        .child("Invite or device link"),
                                )
                                .child(Input::new(&code_field).rounded(radius::BUTTON)),
                        )
                        .when_some(err, |d, e| {
                            d.child(
                                div()
                                    .type_style(Type::Meta)
                                    .text_color(semantic::error())
                                    .child(e),
                            )
                        }),
                )
                .footer(
                    line()
                        .justify_end()
                        .child(
                            button("cancel-join", Paint::ghost())
                                .on_click(move |_, w, cx| {
                                    let _ = cancel_v.update(cx, |v, _| v.join = None);
                                    w.close_dialog(cx);
                                })
                                .child("Cancel"),
                        )
                        .child(
                            button("submit-join", Paint::primary())
                                .on_click(move |_, w, cx| {
                                    let _ =
                                        submit_v.update(cx, |v, cx| v.submit_join_dialog(w, cx));
                                })
                                .child("Send request"),
                        ),
                )
        });
        window.focus(&code.focus_handle(cx), cx);
        self.join = Some(JoinModal {
            name,
            code,
            error: None,
            _subs: vec![s1],
        });
    }

    fn submit_join_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.join else {
            return;
        };
        let label = modal.name.read(cx).value().trim().to_owned();
        let raw_code = modal.code.read(cx).value().trim().to_owned();
        if raw_code.is_empty() {
            modal.error = Some("Paste an invite or device link code".into());
            cx.notify();
            return;
        }
        // Automatically detect device link vs workspace invite.
        let request = if LinkCode::is_link_format(&raw_code) {
            match LinkCode::parse(&raw_code) {
                Ok(link) => Invitation::Link(link, label),
                Err(_) => {
                    modal.error = Some("Invalid device link code".into());
                    cx.notify();
                    return;
                }
            }
        } else if let Ok(invite) = InviteCode::parse(&raw_code) {
            if label.is_empty() {
                modal.error = Some("Enter your display name".into());
                cx.notify();
                return;
            }
            Invitation::Join(invite, label)
        } else if let Ok(link) = LinkCode::parse(&raw_code) {
            Invitation::Link(link, label)
        } else {
            modal.error = Some("Invalid invite or device link code".into());
            cx.notify();
            return;
        };

        self.start_join(request, window, cx);
        self.join = None;
        window.close_dialog(cx);
        cx.notify();
    }
}
