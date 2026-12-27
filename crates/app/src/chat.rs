//! A channel: its header, history and composer.

use super::*;
use crate::design::*;
use jiff::{Timestamp, tz::TimeZone};
use gpui_component::{
    menu::ContextMenuExt,
    scroll::{Scrollbar, ScrollbarAxis},
};
use std::collections::HashMap;

/// Room kept on the right of a message for its actions, so revealing them moves nothing.
/// Covers three 30 px buttons with gaps, the hover timestamp and the pill padding.
const ACTIONS_WIDTH: f32 = 152.;

/// Same-author messages further apart than this start a new group with a fresh
/// author line, instead of reading as one continuous burst.
const GROUP_GAP_SECONDS: i64 = 5 * 60;

/// Whether `author` at `created` begins a new group after the newer message
/// `previous` (both timestamps are epoch seconds).
fn starts_group(previous: Option<(PeerId, i64)>, author: PeerId, created: i64) -> bool {
    match previous {
        None => true,
        Some((prev_author, prev_created)) => {
            prev_author != author || prev_created - created > GROUP_GAP_SECONDS
        }
    }
}

/// Frames a tracked scroll area in a relative box and overlays its scrollbar.
///
/// The overlay is absolutely positioned (`inset_0`), so the frame must be the
/// nearest `relative` ancestor: without it the overlay anchors to a wider
/// ancestor and the track spans the whole pane instead of the scroll area.
pub(super) fn scroll_frame(area: impl IntoElement, scrollbar: Entity<ScrollbarView>) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(area)
        .child(scrollbar)
}

enum ScrollbarTarget {
    Scroll(ScrollHandle),
    Uniform(UniformListScrollHandle),
}

/// A scrollbar as its own entity.
///
/// gpui-base's `Scrollbar` notifies `window.current_view()` on every scroll
/// event whose offset changed. Rendered by the root view, that rebuilds the
/// whole window on each wheel tick; as a separate entity the notification
/// (and the thumb's idle timers) only re-render this overlay.
pub(super) struct ScrollbarView {
    target: ScrollbarTarget,
    axis: ScrollbarAxis,
    id: &'static str,
}

impl ScrollbarView {
    pub(super) fn new(scroll: ScrollHandle, id: &'static str) -> Self {
        Self::with_axis(scroll, id, ScrollbarAxis::Vertical)
    }

    pub(super) fn with_axis(scroll: ScrollHandle, id: &'static str, axis: ScrollbarAxis) -> Self {
        Self {
            target: ScrollbarTarget::Scroll(scroll),
            axis,
            id,
        }
    }

    pub(super) fn uniform(scroll: UniformListScrollHandle, id: &'static str) -> Self {
        Self {
            target: ScrollbarTarget::Uniform(scroll),
            axis: ScrollbarAxis::Vertical,
            id,
        }
    }

    pub(super) fn set_scroll(&mut self, scroll: ScrollHandle) {
        self.target = ScrollbarTarget::Scroll(scroll);
    }
}

impl Render for ScrollbarView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let bar = match &self.target {
            ScrollbarTarget::Scroll(scroll) => Scrollbar::new(scroll)
                .id(self.id)
                .axis(self.axis)
                .viewport_from_layout(),
            ScrollbarTarget::Uniform(scroll) => Scrollbar::new(scroll)
                .id(self.id)
                .axis(self.axis)
                .viewport_from_layout(),
        };
        div().absolute().inset_0().child(bar)
    }
}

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
            .group("chat-drop")
            .on_drop(cx.listener(Self::drop_files))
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
            .child(drop_overlay("chat-drop", "Attach files"))
    }

    fn chat_header(&self, active: bool, in_l2: bool, cx: &Context<Self>) -> Div {
        let channel = self.current();
        let project = channel.project.and_then(|id| self.sync.project(id));
        let (parent, glyph) = match project {
            Some(project) => {
                let identity = project_identity(&project.name);
                (
                    self.sync.workspace_name.clone(),
                    icon(identity.icon).color(identity.color),
                )
            }
            None => (
                self.sync.workspace_name.clone(),
                icon(ICON_HASH).color(accent::base()),
            ),
        };
        let mut members = match project {
            Some(project) => self.project_members(project),
            None => self.workspace_members(),
        };
        members.retain(|m| m.active);
        let bg = if !in_l2 {
            surface::workspace()
        } else if active {
            surface::pane_l2_active()
        } else {
            surface::pane_l2_inactive()
        };
        let bar = if in_l2 {
            self.l2_toolbar(active, cx)
        } else {
            toolbar(surface::pane_l0_bar_active())
                .rounded_tl(radius::PANE_INNER)
                .rounded_tr(radius::PANE_INNER)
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

    fn history(&self, cx: &Context<Self>) -> Div {
        // `scroll_to_bottom` is consumed by the next layout, so content that
        // grows afterwards (async images, a shrinking composer) would leave
        // the last message below the fold. Re-assert it every frame while
        // the view sits at the bottom; scrolling up clears the condition.
        // Not on the way to a certain message, though.
        if self.pins.found.is_none() && self.scroll.max_offset().y + self.scroll.offset().y <= px(1.) {
            self.scroll.scroll_to_bottom();
        }
        let mut area = div()
            .id("history")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_5()
            .py_3();
        if self.more {
            area = area.child(
                div().flex().justify_center().child(
                    button("older", Paint::ghost())
                        .on_click(cx.listener(|v, _, w, cx| v.run(Command::Older, w, cx)))
                        .child("Load older messages"),
                ),
            );
        } else if self.messages.iter().all(|m| m.deleted.is_some()) {
            return scroll_frame(
                area.flex().items_center().justify_center().child(
                    div()
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(symbol_tile(ICON_CHAT, semantic::info(), 60.))
                        .child(
                            div()
                                .mt_2()
                                .max_w_full()
                                .truncate()
                                .type_style(Type::Workspace)
                                .text_color(text::primary())
                                .child(self.current().name.clone()),
                        )
                        .child(
                            div()
                                .type_style(Type::Body)
                                .text_color(text::muted())
                                .child("No messages yet"),
                        ),
                ),
                self.scrollbar.clone(),
            );
        }
        // Only replies quote other bodies; most histories never build this.
        let bodies: HashMap<_, &str> = if self.messages.iter().any(|m| m.reply.is_some()) {
            self.messages
                .iter()
                .map(|m| (m.id, m.body.as_str()))
                .collect()
        } else {
            HashMap::new()
        };
        let mut previous = None;
        for m in self.messages.iter().rev() {
            let first = starts_group(previous, m.author, m.created);
            previous = Some((m.author, m.created));
            let time = Timestamp::from_second(m.created)
                .ok()
                .map(|t| {
                    t.to_zoned_datetime(TimeZone::system())
                        .strftime(if first { "%b %e, %H:%M" } else { "%H:%M" })
                        .to_string()
                })
                .unwrap_or_default();
            if first {
                area = area.child(self.author_line(m.author, time.clone()));
            }
            if m.deleted.is_some() {
                area = area.child(
                    div()
                        .ml(px(metric::MESSAGE_INDENT))
                        .py_1()
                        .type_style(Type::Body)
                        .text_color(text::muted())
                        .child("Message deleted"),
                );
                continue;
            }
            let quote = m.reply.map(|parent| match bodies.get(&parent) {
                Some(&"") => "Image, attachment or deleted message",
                Some(body) => body,
                None => "Earlier message",
            });
            area = area.child(self.message_row(m, quote, (!first).then_some(time), cx));
        }
        scroll_frame(area, self.scrollbar.clone())
    }

    /// Where a message is among the children of the history.
    pub(super) fn row_of(&self, message: MessageId) -> Option<usize> {
        let mut row = usize::from(self.more);
        let mut previous = None;
        for m in self.messages.iter().rev() {
            row += usize::from(starts_group(previous, m.author, m.created));
            previous = Some((m.author, m.created));
            if m.id == message {
                return Some(row);
            }
            row += 1;
        }
        None
    }

    fn author_line(&self, author: PeerId, time: String) -> Div {
        let (name, display) = self.member_names(author);
        let member = Member::new(author, self.member_identity(author), true, name);
        line()
            // Padding, not a margin: the scroll range leaves out the first
            // child's margin, which hid the last message behind the composer.
            .pt_4()
            .mb(px(2.))
            .gap_2()
            .child(avatar(&member, 28.))
            .child(
                div()
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if author == self.peer {
                        accent::hover()
                    } else {
                        text::primary()
                    })
                    .child(display),
            )
            .child(
                div()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(time),
            )
    }

    fn message_row(
        &self,
        m: &Message,
        quote: Option<&str>,
        time: Option<String>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = m.seq as usize;
        let action = |id: &'static str, glyph, label, paint, command: Command| {
            icon_button_with((id, key), glyph, label, paint)
                .revealed_by("message")
                .on_click(cx.listener(move |v, _, w, cx| v.run(command, w, cx)))
        };
        let actions = div()
            .absolute()
            .top(px(-1.))
            .right_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .py(px(3.))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(wash::none())
            .group_hover("message", |s| s.bg(surface::elevated()).border_color(border::default()))
            .children(time.map(|time| {
                div()
                    .mr_2()
                    .opacity(0.)
                    .group_hover("message", |s| s.opacity(1.))
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(time)
            }))
            .child(action(
                "reply",
                ICON_REPLY,
                "Reply",
                Paint::quiet(),
                Command::Compose(Mode::Reply(m.id)),
            ))
            .when(m.author == self.peer, |d| {
                d.child(action(
                    "edit",
                    ICON_EDIT,
                    "Edit",
                    Paint::quiet(),
                    Command::Compose(Mode::Edit(m.id)),
                ))
                .child(action(
                    "delete",
                    ICON_DELETE,
                    "Delete",
                    Paint::danger(),
                    Command::Delete(m.id),
                ))
            });
        let text = gpui_base::SelectableText::new(("body", key), m.body.clone())
            .document_order(m.seq as u64)
            .selection_color(accent::text_selection().into());
        div()
            .id(("message", key))
            .group("message")
            .relative()
            .when(self.pins.found.as_ref().is_some_and(|(id, _)| *id == m.id), |d| {
                d.bg(accent::selected())
            })
            .hover(|s| s.bg(wash::hover()))
            .rounded(radius::NAV)
            .ml(px(metric::MESSAGE_INDENT - 8.))
            .pl(px(8.))
            .pr(px(ACTIONS_WIDTH))
            .py(px(2.))
            .children(quote.map(|quote| {
                div()
                    .mb(px(2.))
                    .pl_2()
                    .border_l_2()
                    .border_color(border::connection_active())
                    .truncate()
                    .type_style(Type::Body)
                    .text_color(text::muted())
                    .child(format!("{quote:.80}"))
            }))
            .when(!m.body.is_empty(), |d| {
                d.child(
                    div()
                        .cursor_text()
                        .type_style(Type::Message)
                        .text_color(text::primary())
                        .child(text),
                )
            })
            .when(m.edited.is_some(), |d| {
                d.child(
                    div()
                        .type_style(Type::Meta)
                        .text_color(text::muted())
                        .child("edited"),
                )
            })
            .children(
                m.images
                    .iter()
                    .enumerate()
                    .map(|(i, image)| self.inline_image((m.seq as usize) << 8 | i, image, cx)),
            )
            .children(
                m.attachments
                    .iter()
                    .enumerate()
                    .map(|(i, a)| self.file_row(m, i, a, cx)),
            )
            .child(actions)
            .context_menu({
                let view = cx.weak_entity();
                let id = m.id;
                let own = m.author == self.peer;
                let body = m.body.clone();
                let pin = self.message_pin(id);
                let scope = self.current().project;
                move |menu, _, _| {
                    let empty = body.is_empty();
                    let copy = body.clone();
                    let mut menu = menu_frame(menu)
                        .item(menu_item(ICON_REPLY, "Reply", &view, move |v, w, cx| {
                            v.run(Command::Compose(Mode::Reply(id)), w, cx);
                        }))
                        .item(
                            menu_item(ICON_COPY, "Copy message", &view, move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            })
                            .disabled(empty),
                        )
                        .item(pins::toggle_item(
                            pin,
                            scope,
                            duplex_chat::PinItem::Message(id.0),
                            &view,
                        ));
                    if own {
                        menu = menu
                            .item(menu_item(ICON_EDIT, "Edit", &view, move |v, w, cx| {
                                v.run(Command::Compose(Mode::Edit(id)), w, cx);
                            }))
                            .separator()
                            .item(destructive_menu_item(
                                ICON_DELETE,
                                "Delete message",
                                &view,
                                move |v, w, cx| {
                                    v.run(Command::Delete(id), w, cx);
                                },
                            ));
                    }
                    menu
                }
            })
    }

    fn composer(&self, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self.input.focus_handle(cx).contains_focused(window, cx);
        let editing = matches!(self.mode, Mode::Edit(_));
        let nothing_to_send =
            self.input.read(cx).value().trim().is_empty() && self.files.pending.is_empty();
        let submit = cx.listener(|v, _: &ClickEvent, w, cx| v.run(Command::Submit, w, cx));
        composer_frame(focused)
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
                    button("cancel", Paint::ghost())
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.run(Command::Compose(Mode::Send), w, cx);
                        }))
                        .child("Cancel"),
                )
            })
            .child(if editing {
                button("submit", Paint::primary())
                    .on_click(submit)
                    .child("Save")
            } else {
                let label = if matches!(self.mode, Mode::Reply(_)) {
                    "Reply"
                } else {
                    "Send"
                };
                icon_button_with("submit", ICON_SEND, label, Paint::primary())
                    .disabled(nothing_to_send)
                    .on_click(submit)
            })
    }

    /// Takes the place of the bottom margin, so typing never shifts the conversation.
    fn typing_line(&self) -> Div {
        let slow = |sent: &std::time::Instant| sent.elapsed() >= commands::SLOW;
        let label = if self.sending.front().is_some_and(slow) {
            Some("Sending…".to_owned())
        } else {
            let names = self
                .changes
                .typing(self.typing_topic(self.active))
                .into_iter()
                .map(|peer| {
                    self.member_name(peer)
                        .unwrap_or_else(|| self.member_display_name(peer))
                })
                .collect();
            format_typing_label(names)
        };
        div()
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .type_style(Type::Status)
            .text_color(text::muted())
            .children(label)
    }
}

fn format_typing_label(mut names: Vec<String>) -> Option<String> {
    names.sort();
    names.dedup();
    match names.as_slice() {
        [] => None,
        [a] => Some(format!("{a} is typing…")),
        [a, b] => Some(format!("{a} and {b} are typing…")),
        [a, b, rest @ ..] => Some(format!("{a}, {b}, and {} more are typing…", rest.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::{GROUP_GAP_SECONDS, format_typing_label, starts_group};
    use duplex_core::PeerId;

    #[::core::prelude::v1::test]
    fn typing_label_uses_sorted_deduped_names() {
        assert_eq!(format_typing_label(vec![]), None);
        assert_eq!(
            format_typing_label(vec!["Alice".into()]),
            Some("Alice is typing…".into())
        );
        assert_eq!(
            format_typing_label(vec!["Alice".into(), "Alice".into()]),
            Some("Alice is typing…".into())
        );
        assert_eq!(
            format_typing_label(vec!["Bob".into(), "Alice".into()]),
            Some("Alice and Bob are typing…".into())
        );
        assert_eq!(
            format_typing_label(vec!["Carol".into(), "Bob".into(), "Alice".into()]),
            Some("Alice, Bob, and 1 more are typing…".into())
        );
    }

    #[::core::prelude::v1::test]
    fn grouping_breaks_on_author_change_and_long_gap() {
        let alice = PeerId::generate();
        let bob = PeerId::generate();
        assert!(starts_group(None, alice, 100));
        assert!(!starts_group(Some((alice, 200)), alice, 100));
        // Exactly at the gap still reads as one burst; past it does not.
        assert!(!starts_group(Some((alice, 100 + GROUP_GAP_SECONDS)), alice, 100));
        assert!(starts_group(Some((alice, 101 + GROUP_GAP_SECONDS)), alice, 100));
        assert!(starts_group(Some((bob, 200)), alice, 100));
    }
}
