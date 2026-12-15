//! A channel: its header, history and composer.

use super::*;
use crate::design::*;
use chrono::{DateTime, Local};
use std::collections::HashMap;

/// Room kept on the right of a message for its actions, so revealing them moves nothing.
const ACTIONS_WIDTH: f32 = 124.;

impl View {
    pub(super) fn chat_view(
        &self,
        active: bool,
        in_l2: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.chat_header(active, in_l2, cx))
            .child(self.history(cx))
            .child(
                div()
                    .flex_none()
                    .px_5()
                    .pt_2()
                    .children(self.error_bar(cx).map(|bar| bar.mb_2()))
                    .child(self.pending_files(cx))
                    .child(self.composer(window, cx))
                    .child(self.typing_line()),
            )
            .child(drop_overlay("drop-zone", "Attach files"))
    }

    fn chat_header(&self, active: bool, in_l2: bool, cx: &Context<Self>) -> Div {
        let channel = self.current();
        let project = channel.project.and_then(|id| self.sync.project(id));
        let (parent, glyph) = match project {
            Some(project) if !channel.is_default => (project.name.clone(), icon(ICON_HASH)),
            Some(project) => {
                let identity = project_identity(&project.name);
                (
                    self.sync.workspace_name.clone(),
                    icon(identity.icon).color(identity.color),
                )
            }
            None => (self.sync.workspace_name.clone(), icon(ICON_HASH)),
        };
        let mut members = match project {
            Some(project) => self.project_members(project),
            None => self.workspace_members(),
        };
        members.retain(|m| m.active);
        let bg = if !in_l2 {
            surface::WORKSPACE
        } else if active {
            surface::PANE_L2_ACTIVE
        } else {
            surface::PANE_L2_INACTIVE
        };
        let bar = if in_l2 {
            self.l2_toolbar(active, cx)
        } else {
            toolbar(metric::TOOLBAR)
        };
        bar.child(breadcrumb(parent, Some(glyph), channel.name.clone()))
            .child(div().flex_1())
            .child(avatar_stack(
                "channel-members",
                members,
                self.peer,
                if in_l2 { 4 } else { 5 },
                metric::AVATAR,
                bg,
            ))
            .when(in_l2, |bar| {
                bar.child(self.l2_mode_switcher(cx)).child(
                    icon_button("close-chat", ICON_CLOSE, "Close detail")
                        .on_click(cx.listener(|v, _, _, cx| v.close_detail(cx))),
                )
            })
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
                div().flex().justify_center().child(
                    button("older", Paint::GHOST)
                        .on_click(cx.listener(|v, _, w, cx| v.run(Command::Older, w, cx)))
                        .child("Load older messages"),
                ),
            );
        } else if self.messages.iter().all(|m| m.deleted.is_some()) {
            return history.flex().items_center().justify_center().child(
                div()
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(icon(ICON_CHAT).sized(24.).color(text::DISABLED))
                    .child(
                        div()
                            .mt_2()
                            .max_w_full()
                            .truncate()
                            .type_style(Type::Section)
                            .text_color(text::PRIMARY)
                            .child(self.current().name.clone()),
                    )
                    .child(
                        div()
                            .type_style(Type::Body)
                            .text_color(text::MUTED)
                            .child("No messages yet"),
                    ),
            );
        }
        let bodies: HashMap<_, _> = self
            .messages
            .iter()
            .map(|m| (m.id, m.body.as_str()))
            .collect();
        let mut previous = None;
        for m in self.messages.iter().rev() {
            let first = previous.replace(m.author) != Some(m.author);
            let time = DateTime::from_timestamp(m.created, 0)
                .map(|t| {
                    t.with_timezone(&Local)
                        .format(if first { "%b %e, %H:%M" } else { "%H:%M" })
                        .to_string()
                })
                .unwrap_or_default();
            if first {
                history = history.child(self.author_line(m.author, time.clone()));
            }
            if m.deleted.is_some() {
                history = history.child(
                    div()
                        .ml(px(metric::MESSAGE_INDENT))
                        .py_1()
                        .type_style(Type::Body)
                        .text_color(text::MUTED)
                        .child("Message deleted"),
                );
                continue;
            }
            let quote = m.reply.map(|parent| match bodies.get(&parent) {
                Some(&"") => "Image, attachment or deleted message",
                Some(body) => body,
                None => "Earlier message",
            });
            history = history.child(self.message_row(m, quote, (!first).then_some(time), cx));
        }
        history
    }

    fn author_line(&self, author: PeerId, time: String) -> Div {
        let member = Member {
            peer: author,
            active: true,
        };
        line()
            .mt_4()
            .mb(px(2.))
            .gap(px(12.))
            .child(avatar(member, self.peer, 24.))
            .child(
                div()
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(text::PRIMARY)
                    .child(self.member_display_name(author)),
            )
            .child(
                div()
                    .type_style(Type::Meta)
                    .text_color(text::MUTED)
                    .child(time),
            )
    }

    fn message_row(
        &self,
        m: &Message,
        quote: Option<&str>,
        time: Option<String>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let key = m.seq as usize;
        let action = |id: &'static str, glyph, label, paint, command: Command| {
            icon_button_small((id, key), glyph, label, paint)
                .revealed_by("message")
                .on_click(cx.listener(move |v, _, w, cx| v.run(command, w, cx)))
        };
        let actions = div()
            .absolute()
            .top(px(-1.))
            .right_0()
            .flex()
            .items_center()
            .children(time.map(|time| {
                div()
                    .mr_2()
                    .opacity(0.)
                    .group_hover("message", |s| s.opacity(1.))
                    .type_style(Type::Meta)
                    .text_color(text::MUTED)
                    .child(time)
            }))
            .child(action(
                "reply",
                ICON_REPLY,
                "Reply",
                Paint::QUIET,
                Command::Compose(Mode::Reply(m.id)),
            ))
            .when(m.author == self.peer, |d| {
                d.child(action(
                    "edit",
                    ICON_EDIT,
                    "Edit",
                    Paint::QUIET,
                    Command::Compose(Mode::Edit(m.id)),
                ))
                .child(action(
                    "delete",
                    ICON_DELETE,
                    "Delete",
                    Paint::DANGER,
                    Command::Delete(m.id),
                ))
            });
        let text = gpui_base::SelectableText::new(("body", key), m.body.clone())
            .document_order(m.seq as u64)
            .selection_color(accent::TEXT_SELECTION.into());
        div()
            .id(("message", key))
            .group("message")
            .relative()
            .ml(px(metric::MESSAGE_INDENT))
            .pr(px(ACTIONS_WIDTH))
            .py(px(2.))
            .children(quote.map(|quote| {
                div()
                    .mb(px(2.))
                    .pl_2()
                    .border_l_2()
                    .border_color(border::CONNECTION_ACTIVE)
                    .truncate()
                    .type_style(Type::Body)
                    .text_color(text::MUTED)
                    .child(format!("{quote:.80}"))
            }))
            .when(!m.body.is_empty(), |d| {
                d.child(
                    div()
                        .cursor_text()
                        .type_style(Type::Message)
                        .text_color(text::PRIMARY)
                        .child(text),
                )
            })
            .when(m.edited.is_some(), |d| {
                d.child(
                    div()
                        .type_style(Type::Meta)
                        .text_color(text::MUTED)
                        .child("edited"),
                )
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
            )
            .child(actions)
    }

    fn composer(&self, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self.input.focus_handle(cx).contains_focused(window, cx);
        let editing = matches!(self.mode, Mode::Edit(_));
        let nothing_to_send =
            self.input.read(cx).value().trim().is_empty() && self.files.pending.is_empty();
        let submit = cx.listener(|v, _: &ClickEvent, w, cx| v.run(Command::Submit, w, cx));
        div()
            .flex()
            .items_center()
            .gap_1()
            .p(px(7.))
            .rounded(radius::NODE)
            .bg(surface::ELEVATED)
            .border_1()
            .border_color(if focused {
                border::STRONG
            } else {
                border::DEFAULT
            })
            .capture_action(cx.listener(Self::paste_image))
            .when(!editing, |d| {
                d.child(
                    icon_button("attach", ICON_ATTACH, "Attach files")
                        .on_click(cx.listener(|v, _, w, cx| v.attach(w, cx))),
                )
            })
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.input)
                        .appearance(false)
                        .type_style(Type::Message),
                ),
            )
            .when(!matches!(self.mode, Mode::Send), |d| {
                d.child(
                    button("cancel", Paint::GHOST)
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.run(Command::Compose(Mode::Send), w, cx);
                        }))
                        .child("Cancel"),
                )
            })
            .child(if editing {
                button("submit", Paint::PRIMARY)
                    .on_click(submit)
                    .child("Save")
            } else {
                let label = if matches!(self.mode, Mode::Reply(_)) {
                    "Reply"
                } else {
                    "Send"
                };
                icon_button_with("submit", ICON_SEND, label, Paint::PRIMARY)
                    .disabled(nothing_to_send)
                    .on_click(submit)
            })
    }

    /// Takes the place of the bottom margin, so typing never shifts the conversation.
    fn typing_line(&self) -> Div {
        let slow = |sent: &std::time::Instant| sent.elapsed() >= commands::SLOW;
        let label = match self.changes.typing(self.active).len() {
            _ if self.sending.front().is_some_and(slow) => Some("Sending…".to_owned()),
            0 => None,
            1 => Some("Peer is typing…".to_owned()),
            n => Some(format!("{n} peers are typing…")),
        };
        div()
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .type_style(Type::Status)
            .text_color(text::MUTED)
            .children(label)
    }
}
