use super::*;
use crate::design::*;
use gpui_component::{WindowExt, dialog::DialogId};

#[derive(Clone, Copy)]
pub enum Kind {
    Project,
    /// A channel in the workspace itself. Projects have only their default channel.
    Channel,
    VoiceRoom,
}

pub struct Creation {
    pub id: DialogId,
    pub kind: Kind,
    pub input: Entity<InputState>,
    pub error: Option<String>,
    pub saving: bool,
    _enter: Subscription,
}

impl View {
    pub fn open_creation(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self.creation.is_some() {
            return;
        }
        let (title, placeholder) = match kind {
            Kind::Project => (SharedString::from("New project"), "Project name"),
            Kind::Channel => (SharedString::from("New channel"), "Channel name"),
            Kind::VoiceRoom => (SharedString::from("New voice channel"), "Channel name"),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let enter = cx.subscribe_in(&input, window, |this, _, event, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.run(Command::Create, w, cx);
            }
        });
        let owner = cx.weak_entity();
        let field = input.clone();
        let id = window.open_dialog(cx, move |dialog, _, cx| {
            let form = owner.upgrade().and_then(|v| {
                v.read(cx)
                    .creation
                    .as_ref()
                    .map(|f| (f.saving, f.error.clone()))
            });
            let (saving, error) = form.unwrap_or_default();
            let submit = owner.clone();
            let close = owner.clone();
            let cancel = owner.clone();
            let confirm = owner.clone();
            dialog_frame(dialog)
                .w(px(416.))
                .title(
                    line()
                        .type_style(Type::Workspace)
                        .child(symbol_tile(
                            match kind {
                                Kind::Project => ICON_FOLDER,
                                Kind::Channel => ICON_HASH,
                                Kind::VoiceRoom => ICON_HEADPHONES,
                            },
                            accent::base(),
                            32.,
                        ))
                        .child(div().min_w_0().truncate().child(title.clone())),
                )
                .close_button(false)
                .keyboard(!saving)
                .overlay_closable(!saving)
                .on_ok(move |_, w, cx| {
                    let _ = confirm.update(cx, |v, cx| v.run(Command::Create, w, cx));
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = close.update(cx, |v, _| v.creation = None);
                })
                .child(
                    Input::new(&field)
                        .mt_2()
                        .rounded(radius::BUTTON)
                        .disabled(saving),
                )
                .when_some(error, |d, e| {
                    d.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(semantic::error())
                            .child(e),
                    )
                })
                .footer(
                    line()
                        .justify_end()
                        .child(
                            button("cancel-create", Paint::ghost())
                                .disabled(saving)
                                .on_click(move |_, w, cx| {
                                    let _ = cancel.update(cx, |v, _| v.creation = None);
                                    w.close_dialog(cx)
                                })
                                .child("Cancel"),
                        )
                        .child(
                            button("confirm-create", Paint::primary())
                                .disabled(saving)
                                .on_click(move |_, w, cx| {
                                    let _ =
                                        submit.update(cx, |v, cx| v.run(Command::Create, w, cx));
                                })
                                .child(if saving { "Creating…" } else { "Create" }),
                        ),
                )
        });
        window.focus(&input.focus_handle(cx), cx);
        self.creation = Some(Creation {
            id,
            kind,
            input,
            error: None,
            saving: false,
            _enter: enter,
        });
    }
}
