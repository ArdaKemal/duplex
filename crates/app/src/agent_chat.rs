//! Planned Agent Chat view for L2: answers questions using the active project's files.
//! Frontend-only placeholder until the agent backend is implemented.

use super::*;
use crate::design::*;
use crate::panes::{Detail, Pane};

struct AgentMessage {
    user: bool,
    body: String,
}

pub struct AgentChatUi {
    input: Entity<InputState>,
    messages: Vec<AgentMessage>,
    scroll: ScrollHandle,
    _sub: Subscription,
}

impl AgentChatUi {
    pub fn new(window: &mut Window, cx: &mut Context<View>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Ask about project files…"));
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.submit_agent_prompt(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        Self {
            input,
            messages: Vec::new(),
            scroll: ScrollHandle::new(),
            _sub: sub,
        }
    }
}

impl View {
    pub fn open_agent_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Board;
        self.panes.detail = Some(Detail::AgentChat);
        self.panes.active = Pane::L2;
        let placeholder = match self.sync.selected_project() {
            Some(p) => format!("Ask about {} files…", p.name),
            None => "Ask about workspace files…".to_owned(),
        };
        self.agent_chat.input.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
        });
        window.focus(&self.agent_chat.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn submit_agent_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.agent_chat.input.read(cx).value().trim().to_owned();
        if prompt.is_empty() {
            return;
        }
        self.agent_chat.input.update(cx, |s, cx| {
            s.set_value(String::new(), window, cx);
        });
        self.agent_chat.messages.push(AgentMessage {
            user: true,
            body: prompt,
        });
        let scope = self
            .sync
            .selected_project()
            .map(|p| format!("{}'s files", p.name))
            .unwrap_or_else(|| "workspace files".to_owned());
        self.agent_chat.messages.push(AgentMessage {
            user: false,
            body: format!("Agent Chat backend is not connected yet. Once enabled, it will answer questions using {scope}."),
        });
        self.agent_chat.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn fill_agent_prompt(&mut self, prompt: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_chat.input.update(cx, |s, cx| {
            s.set_value(prompt.to_owned(), window, cx);
        });
        window.focus(&self.agent_chat.input.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn agent_chat_view(&self, window: &Window, cx: &Context<Self>) -> Div {
        let active = self.panes.active == Pane::L2;
        let project = self.sync.selected_project();
        let scope_name = project
            .map(|p| p.name.clone())
            .unwrap_or_else(|| self.sync.workspace_name.clone());
        let file_count = project
            .map(|p| self.sync.stats(p.id).files)
            .unwrap_or_else(|| {
                self.sync
                    .projects
                    .iter()
                    .map(|p| self.sync.stats(p.id).files)
                    .sum()
            });
        let focused = self
            .agent_chat
            .input
            .focus_handle(cx)
            .contains_focused(window, cx);
        let empty_input = self.agent_chat.input.read(cx).value().trim().is_empty();

        let header = self
            .l2_toolbar(active, cx)
            .child(icon(ICON_SPARKLES).small().color(accent::BASE))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active { text::PRIMARY } else { text::SECONDARY })
                    .child("Agent Chat"),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Meta)
                    .text_color(text::MUTED)
                    .child(scope_name.clone()),
            )
            .child(div().flex_1())
            .child(self.l2_mode_switcher(cx))
            .child(
                icon_button("close-agent-chat", ICON_CLOSE, "Close detail")
                    .on_click(cx.listener(|v, _, _, cx| v.close_detail(cx))),
            );

        let body = if self.agent_chat.messages.is_empty() {
            let scope_meta = match file_count {
                0 => "No files in scope".to_owned(),
                1 => "1 file in scope".to_owned(),
                n => format!("{n} files in scope"),
            };
            let suggestion = |id: &'static str, text: &'static str| {
                control(id, Paint::SECONDARY)
                    .role(Role::Button)
                    .h(px(metric::CONTROL))
                    .px_3()
                    .rounded(radius::NAV)
                    .type_style(Type::Meta)
                    .on_click(cx.listener(move |v, _, w, cx| v.fill_agent_prompt(text, w, cx)))
                    .child(text)
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px_6()
                .pb_5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(40.))
                        .rounded(radius::NODE)
                        .bg(surface::ELEVATED)
                        .border_1()
                        .border_color(border::SUBTLE)
                        .child(icon(ICON_SPARKLES).sized(20.).color(accent::BASE)),
                )
                .child(
                    div()
                        .mt_3()
                        .type_style(Type::Section)
                        .text_color(text::PRIMARY)
                        .child(format!("Ask about {scope_name}")),
                )
                .child(
                    div()
                        .mt_1()
                        .type_style(Type::Meta)
                        .text_color(text::MUTED)
                        .child(format!("{scope_meta} · Planned")),
                )
                .child(
                    div()
                        .mt_4()
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap_2()
                        .child(suggestion("agent-s1", "Summarize this project"))
                        .child(suggestion("agent-s2", "Explain the file structure"))
                        .child(suggestion("agent-s3", "Find key entry points")),
                )
                .into_any_element()
        } else {
            let mut list = div()
                .id("agent-history")
                .track_scroll(&self.agent_chat.scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_3()
                .px_5()
                .py_4();
            for msg in &self.agent_chat.messages {
                if msg.user {
                    list = list.child(
                        div()
                            .self_end()
                            .max_w(relative(0.85))
                            .px_3()
                            .py_2()
                            .rounded(radius::NODE)
                            .bg(surface::ELEVATED)
                            .border_1()
                            .border_color(border::SUBTLE)
                            .type_style(Type::Message)
                            .text_color(text::PRIMARY)
                            .child(msg.body.clone()),
                    );
                } else {
                    list = list.child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .mt(px(3.))
                                    .child(icon(ICON_SPARKLES).small().color(accent::BASE)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .type_style(Type::Body)
                                    .text_color(text::SECONDARY)
                                    .child(msg.body.clone()),
                            ),
                    );
                }
            }
            list.into_any_element()
        };

        let composer = div()
            .flex_none()
            .px_4()
            .pb_4()
            .pt_2()
            .child(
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
                    .child(
                        div().flex_1().min_w_0().pl_1().child(
                            Input::new(&self.agent_chat.input)
                                .appearance(false)
                                .type_style(Type::Message),
                        ),
                    )
                    .child(
                        icon_button_with("agent-submit", ICON_SEND, "Ask", Paint::PRIMARY)
                            .disabled(empty_input)
                            .on_click(cx.listener(|v, _, w, cx| v.submit_agent_prompt(w, cx))),
                    ),
            );

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(composer)
    }
}
