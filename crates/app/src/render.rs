use super::*;
use chrono::{DateTime, Local};

use crate::design::*;
impl View {
    pub(super) fn current(&self) -> &Channel {
        self.channels
            .iter()
            .find(|c| c.id == self.active)
            .unwrap_or(&self.channels[0])
    }

    fn button(id: impl Into<ElementId>, cmd: Command, cx: &Context<Self>) -> Stateful<Div> {
        line()
            .id(id)
            .cursor_pointer()
            .text_size(px(13.))
            .px_3()
            .h_8()
            .rounded_md()
            .hover(|s| s.bg(rgba(0xffffff0c)).text_color(rgb(TEXT)))
            .on_click(cx.listener(move |this, _, w, cx| this.run(cmd, w, cx)))
    }

    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let logo = line()
            .gap(px(2.))
            .justify_center()
            .size_5()
            .rounded_md()
            .bg(rgb(TEXT))
            .child(
                div()
                    .w(px(3.))
                    .h_3()
                    .rounded_full()
                    .mb(px(2.))
                    .bg(rgb(PANEL)),
            )
            .child(
                div()
                    .w(px(3.))
                    .h_3()
                    .rounded_full()
                    .mt(px(2.))
                    .bg(rgb(PANEL)),
            );
        let mut nav = div()
            .id("sidebar")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_3()
            .child(heading("Workspace"));
        let mut projects = false;
        for (i, c) in self.channels.iter().enumerate() {
            if !projects && c.project.is_some() {
                nav = nav.child(heading("Projects"));
                projects = true;
            }
            let folder = c.project.is_some() && c.is_default;
            nav = nav.child(
                Self::button(i, Command::Select(c.id), cx)
                    .mt_1()
                    .gap_3()
                    .when(c.project.is_some() && !folder, |s| s.ml_4())
                    .when(c.id == self.active, |s| {
                        s.bg(rgb(ACTIVE))
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(if folder {
                        icon("\u{e8b7}")
                    } else {
                        div().text_sm().child("#")
                    })
                    .child(div().truncate().child(c.name.clone())),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR))
            .bg(rgb(PANEL))
            .text_color(rgb(MUTED))
            .child(
                line()
                    .h(px(HEADER))
                    .px_5()
                    .gap_3()
                    .child(logo)
                    .child(bold().text_sm().text_color(rgb(TEXT)).child("Duplex")),
            )
            .child(nav)
            .child(
                div()
                    .p_3()
                    .child(
                        Self::button("channel", Command::Open(Kind::Channel), cx)
                            .child(icon("\u{e710}"))
                            .child("New channel"),
                    )
                    .child(
                        Self::button("project", Command::Open(Kind::Project), cx)
                            .child(icon("\u{e8f4}"))
                            .child("New project"),
                    ),
            )
    }

    fn history(&self, cx: &Context<Self>) -> Stateful<Div> {
        let mut history = div()
            .id("history")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_5()
            .py_3();
        if self.more {
            history = history.child(
                Self::button("older", Command::Older, cx)
                    .text_color(rgb(ACCENT))
                    .child("Load older messages"),
            );
        } else if self.messages.iter().all(|m| m.deleted.is_some()) {
            return history.flex().items_center().justify_center().child(
                div()
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        bold()
                            .text_base()
                            .truncate()
                            .max_w_full()
                            .child(format!("# {}", self.current().name)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("No messages yet"),
                    ),
            );
        }
        let names: std::collections::HashMap<_, _> = self
            .messages
            .iter()
            .map(|m| (m.id, m.body.as_str()))
            .collect();
        let mut previous = None;
        for m in self.messages.iter().rev() {
            let mine = m.author == self.peer;
            let first = previous.replace(m.author) != Some(m.author);
            let time = DateTime::from_timestamp(m.created, 0)
                .map(|t| {
                    t.with_timezone(&Local)
                        .format(if first { "%b %e, %H:%M" } else { "%H:%M" })
                        .to_string()
                })
                .unwrap_or_default();
            if first {
                let name = if mine {
                    "You".to_owned()
                } else {
                    format!("Peer {:.8}", m.author.0.to_string())
                };
                history = history.child(
                    line()
                        .mt_5()
                        .mb_1()
                        .gap_3()
                        .child(
                            line()
                                .justify_center()
                                .size_6()
                                .text_xs()
                                .rounded_full()
                                .bg(rgb(if mine { PRIMARY } else { LINE }))
                                .child(if mine { "Y" } else { "P" }),
                        )
                        .child(bold().text_sm().child(name))
                        .child(div().text_xs().text_color(rgb(MUTED)).child(time.clone())),
                );
            }
            if m.deleted.is_some() {
                history = history.child(
                    div()
                        .ml(px(INDENT))
                        .py_1()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("Message deleted"),
                );
                continue;
            }
            let actions = line()
                .flex_none()
                .text_color(rgb(MUTED))
                .invisible()
                .group_hover("row", |s| s.visible())
                .when(!first, |d| d.child(div().text_xs().child(time)))
                .gap_1()
                .child(icon_control(
                    Self::button("reply", Command::Compose(Mode::Reply(m.id)), cx),
                    "Reply",
                    REPLY,
                    MUTED,
                ))
                .when(mine, |d| {
                    d.child(icon_control(
                        Self::button("edit", Command::Compose(Mode::Edit(m.id)), cx),
                        "Edit",
                        EDIT,
                        MUTED,
                    ))
                    .child(icon_control(
                        Self::button("delete", Command::Delete(m.id), cx),
                        "Delete",
                        DELETE,
                        DANGER,
                    ))
                });
            let mut body = div().flex_1().min_w_0();
            if let Some(parent) = m.reply {
                let quote = match names.get(&parent) {
                    Some(&"") => "Image, attachment or deleted message",
                    Some(body) => body,
                    None => "Earlier message",
                };
                body = body.child(
                    div()
                        .text_sm()
                        .truncate()
                        .pl_2()
                        .border_l_2()
                        .border_color(rgb(ACCENT))
                        .text_color(rgb(MUTED))
                        .child(format!("{quote:.80}")),
                );
            }
            let text = gpui_base::SelectableText::new(("body", m.seq as usize), m.body.clone())
                .document_order(m.seq as u64)
                .selection_color(rgb(SELECTION).into());
            body = body
                .when(!m.body.is_empty(), |d| {
                    d.child(
                        div()
                            .cursor_text()
                            .text_sm()
                            .line_height(px(21.))
                            .child(text),
                    )
                })
                .when(m.edited.is_some(), |d| {
                    d.child(div().text_xs().text_color(rgb(MUTED)).child("edited"))
                })
                .children(
                    m.images
                        .iter()
                        .enumerate()
                        .map(|(i, image)| self.inline_image(i, image, cx)),
                )
                .children(
                    m.attachments
                        .iter()
                        .enumerate()
                        .map(|(i, a)| self.file_row(m, i, a, cx)),
                );
            history = history.child(
                div()
                    .id(("message", m.seq as usize))
                    .group("row")
                    .flex()
                    .items_start()
                    .gap_2()
                    .ml(px(INDENT))
                    .py(px(2.))
                    .child(body)
                    .child(actions),
            );
        }
        history
    }
}
impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = self.current();
        let label = match self.mode {
            Mode::Send => "Send",
            Mode::Reply(_) => "Reply",
            Mode::Edit(_) => "Save",
        };
        let scope = channel.project.and_then(|project| {
            self.channels
                .iter()
                .find(|c| c.project == Some(project) && c.is_default)
        });
        let header = line()
            .flex_none()
            .h(px(HEADER))
            .px_5()
            .text_size(px(13.))
            .text_color(rgb(MUTED))
            .child(div().truncate().child(match scope {
                Some(c) if c.id != channel.id => c.name.clone(),
                Some(_) => "Projects".into(),
                None => "Workspace".into(),
            }))
            .child(icon("\u{e76c}").text_size(px(9.)))
            .child(
                bold()
                    .text_color(rgb(TEXT))
                    .truncate()
                    .child(format!("# {}", channel.name)),
            );
        let composer = line()
            .capture_action(cx.listener(Self::paste_image))
            .p_2()
            .pl_4()
            .bg(rgb(FIELD))
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .when(matches!(self.mode, Mode::Send | Mode::Reply(_)), |d| {
                d.child(
                    line()
                        .id("attach")
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .px_2()
                        .h_8()
                        .hover(|s| s.text_color(rgb(TEXT)))
                        .child(icon("\u{e723}"))
                        .on_click(cx.listener(|v, _, w, cx| v.attach(w, cx))),
                )
            })
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.input)
                        .appearance(false)
                        .disabled(self.db.is_none()),
                ),
            )
            .when(!matches!(self.mode, Mode::Send), |d| {
                d.child(Self::button("cancel", Command::Compose(Mode::Send), cx).child("Cancel"))
            })
            .child(
                Self::button("submit", Command::Submit, cx)
                    .bg(rgb(PRIMARY))
                    .text_color(rgb(TEXT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .map(|button| match self.mode {
                        Mode::Send | Mode::Reply(_) => {
                            icon_control(button, label, SEND, TEXT).size_8()
                        }
                        _ => button.child(label),
                    }),
            );
        div()
            .relative()
            .size_full()
            .flex()
            .bg(rgb(PANEL))
            .py_2()
            .pr_2()
            .text_color(rgb(TEXT))
            .font_family("Segoe UI Variable")
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    if v.images.lightbox.is_some() {
                        v.images.lightbox = None;
                        cx.notify();
                    } else if v.inspector.is_some() {
                        v.inspector = None;
                        cx.notify();
                    }
                }
            }))
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .bg(rgb(CANVAS))
                    .rounded_lg()
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(LINE))
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(rgb(ACCENT)))
                    .on_drop(cx.listener(Self::drop_files))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(header)
                            .child(self.history(cx))
                            .child(
                                div()
                                    .flex_none()
                                    .px_5()
                                    .pb_5()
                                    .pt_2()
                                    .when_some(self.error.clone(), |d, e| {
                                        d.child(div().mb_2().text_color(rgb(DANGER)).child(e))
                                    })
                                    .child(self.pending_files(cx))
                                    .when_some(
                                        match self.changes.typing(self.active).len() {
                                            0 => None,
                                            1 => Some("Peer is typing…".to_string()),
                                            n => Some(format!("{n} peers are typing…")),
                                        },
                                        |d, label| {
                                            d.child(
                                                div()
                                                    .mb_1()
                                                    .px_1()
                                                    .text_xs()
                                                    .text_color(rgb(MUTED))
                                                    .child(label),
                                            )
                                        },
                                    )
                                    .child(composer),
                            ),
                    )
                    .when_some(self.inspector_panel(cx), |d, panel| d.child(panel)),
            )
            .when_some(self.image_lightbox(cx), |d, overlay| d.child(overlay))
    }
}
