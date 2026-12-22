//! Agent Chat view for L2: answers questions using the active project's files.
//! Requests run on GPUI's background executor against the endpoint configured
//! in Settings, streamed via `duplex-agent` (`ureq`).

use super::*;
use crate::agent_scope;
use crate::agent_tools;
use crate::design::*;
use crate::panes::{Detail, Pane};
use gpui_component::menu::ContextMenuExt;
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// How many tool turns one question may take before it is cut off.
const MAX_TOOL_TURNS: usize = 8;

/// What a chat bubble is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentMessageKind {
    User,
    Agent,
    Error,
}

struct AgentMessage {
    kind: AgentMessageKind,
    body: String,
}

/// A slice of work coming back from the background request.
enum AgentUpdate {
    Delta(String),
    Done,
    Failed(String),
}

struct InFlightRequest {
    id: u64,
    scope_key: Option<ProjectId>,
    cancel: Arc<AtomicBool>,
}

pub struct AgentChatUi {
    input: Entity<InputState>,
    /// Per-project (or workspace `None`) chat history so switching projects
    /// never leaks one project's conversation into another.
    conversations: HashMap<Option<ProjectId>, Vec<AgentMessage>>,
    /// Active request, if any; blocks further submits until done or cancelled.
    in_flight: Option<InFlightRequest>,
    next_request_id: u64,
    scroll: ScrollHandle,
    /// Own-entity scrollbar, so scroll notifications stay off the root view.
    scrollbar: Entity<crate::chat::ScrollbarView>,
    /// Last seen emptiness of the prompt input, for flip-only notifications.
    input_empty: bool,
    _sub: Subscription,
}

impl AgentChatUi {
    pub fn new(window: &mut Window, cx: &mut Context<View>) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Ask about project files…"));
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.submit_agent_prompt(window, cx),
            InputEvent::Change => {
                // Only the Ask button's enabled state lives in the root view;
                // notify on its flips, not per keystroke.
                let empty = this.agent_chat.input.read(cx).value().trim().is_empty();
                if this.agent_chat.input_empty != empty {
                    this.agent_chat.input_empty = empty;
                    cx.notify();
                }
            }
            _ => {}
        });
        let scroll = ScrollHandle::new();
        let scrollbar =
            cx.new(|_| crate::chat::ScrollbarView::new(scroll.clone(), "agent-scrollbar"));
        Self {
            input,
            conversations: HashMap::new(),
            in_flight: None,
            next_request_id: 1,
            scroll,
            scrollbar,
            input_empty: true,
            _sub: sub,
        }
    }

    fn messages(&self, key: Option<ProjectId>) -> &[AgentMessage] {
        self.conversations
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn messages_mut(&mut self, key: Option<ProjectId>) -> &mut Vec<AgentMessage> {
        self.conversations.entry(key).or_default()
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

    fn cancel_agent_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(req) = self.agent_chat.in_flight.take() else {
            return;
        };
        req.cancel.store(true, Ordering::Relaxed);
        if let Some(messages) = self.agent_chat.conversations.get_mut(&req.scope_key) {
            if let Some(last) = messages.last() {
                if last.kind == AgentMessageKind::Agent && last.body.is_empty() {
                    messages.pop();
                }
            }
        }
        cx.notify();
    }

    fn submit_agent_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_chat.in_flight.is_some() {
            return;
        }
        let prompt = self.agent_chat.input.read(cx).value().trim().to_owned();
        if prompt.is_empty() {
            return;
        }
        let scope_key = self.sync.selected_project().map(|p| p.id);
        self.agent_chat.input.update(cx, |s, cx| {
            s.set_value(String::new(), window, cx);
        });
        // `set_value` emits no Change event, so resync the flip tracker here.
        self.agent_chat.input_empty = true;

        let config = duplex_agent::Config {
            base_url: self.app_settings.agent_base_url.clone().unwrap_or_default(),
            model: self.app_settings.agent_model.clone().unwrap_or_default(),
            api_key: self.app_settings.agent_api_key.clone(),
        };
        if !config.is_configured() {
            self.agent_chat.messages_mut(scope_key).push(AgentMessage {
                kind: AgentMessageKind::Error,
                body: "Agent endpoint is not set. Open Settings and add an Agent endpoint URL (http:// or https://)."
                    .into(),
            });
            self.agent_chat.scroll.scroll_to_bottom();
            cx.notify();
            return;
        }

        // Only in-memory history and a lightweight Scope snapshot are taken on
        // the UI thread; all file I/O for the system prompt runs in the background.
        let history = self.agent_history(scope_key, &prompt);
        let scope = agent_tools::Scope::from_sync(&self.sync);
        let req_id = self.agent_chat.next_request_id;
        self.agent_chat.next_request_id = self.agent_chat.next_request_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));

        let bucket = self.agent_chat.messages_mut(scope_key);
        bucket.push(AgentMessage {
            kind: AgentMessageKind::User,
            body: prompt,
        });
        bucket.push(AgentMessage {
            kind: AgentMessageKind::Agent,
            body: String::new(),
        });
        self.agent_chat.in_flight = Some(InFlightRequest {
            id: req_id,
            scope_key,
            cancel: cancel.clone(),
        });
        self.agent_chat.scroll.scroll_to_bottom();
        cx.notify();

        let (tx, rx) = async_channel::unbounded();
        let executor = cx.background_executor().clone();
        let tools = agent_tools::tool_specs();
        executor
            .spawn(async move {
                let mut messages = Vec::with_capacity(history.len() + 1);
                messages.push(duplex_agent::Message {
                    role: duplex_agent::Role::System,
                    content: agent_scope::system_prompt(&scope),
                    ..Default::default()
                });
                messages.extend(history);

                let mut accumulated = String::new();
                let mut turns = 0;
                let mut needs_separator = false;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let finish = match duplex_agent::stream_chat(
                        &config,
                        &messages,
                        &tools,
                        |delta| {
                            if cancel.load(Ordering::Relaxed) {
                                return false;
                            }
                            if needs_separator && !delta.trim().is_empty() {
                                needs_separator = false;
                                let _ = tx.try_send(AgentUpdate::Delta("\n\n".to_owned()));
                            }
                            accumulated.push_str(delta);
                            let _ = tx.try_send(AgentUpdate::Delta(delta.to_owned()));
                            true
                        },
                    ) {
                        Ok(_) if cancel.load(Ordering::Relaxed) => break,
                        Ok(duplex_agent::Turn::Text) => AgentUpdate::Done,
                        Ok(duplex_agent::Turn::Tools(calls)) => {
                            turns += 1;
                            if turns > MAX_TOOL_TURNS {
                                AgentUpdate::Failed(
                                    "The agent made too many tool requests.".into(),
                                )
                            } else {
                                let prior_text = std::mem::take(&mut accumulated);
                                if !prior_text.is_empty() {
                                    needs_separator = true;
                                }
                                messages.push(duplex_agent::Message {
                                    role: duplex_agent::Role::Assistant,
                                    content: prior_text,
                                    tool_calls: calls.clone(),
                                    tool_call_id: None,
                                });
                                for call in &calls {
                                    if cancel.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    let result =
                                        agent_tools::run(&scope, &call.name, &call.arguments);
                                    messages.push(duplex_agent::Message {
                                        role: duplex_agent::Role::Tool,
                                        content: result,
                                        tool_calls: Vec::new(),
                                        tool_call_id: Some(call.id.clone()),
                                    });
                                }
                                continue;
                            }
                        }
                        Err(_) if cancel.load(Ordering::Relaxed) => break,
                        Err(e) => AgentUpdate::Failed(e.to_string()),
                    };
                    let _ = tx.send(finish).await;
                    break;
                }
            })
            .detach();
        cx.spawn_in(window, async move |weak, cx| {
            while let Ok(update) = rx.recv().await {
                let res = weak.update_in(cx, |view, window, cx| {
                    let is_current = view
                        .agent_chat
                        .in_flight
                        .as_ref()
                        .is_some_and(|r| r.id == req_id);
                    if !is_current {
                        return;
                    }
                    match update {
                        AgentUpdate::Delta(text) => {
                            if let Some(last) = view.agent_chat.messages_mut(scope_key).last_mut() {
                                last.body.push_str(&text);
                            }
                            view.agent_chat.scroll.scroll_to_bottom();
                            cx.notify();
                        }
                        AgentUpdate::Done => {
                            view.agent_chat.in_flight = None;
                            let preview = if let Some(last) =
                                view.agent_chat.messages_mut(scope_key).last_mut()
                            {
                                if last.kind == AgentMessageKind::Agent && last.body.is_empty() {
                                    last.body = "(the agent returned no answer)".into();
                                }
                                last.body.clone()
                            } else {
                                String::new()
                            };
                            view.notify_agent_result(scope_key, true, &preview, window, cx);
                            cx.notify();
                        }
                        AgentUpdate::Failed(message) => {
                            view.agent_chat.in_flight = None;
                            let summary = message.clone();
                            let bucket = view.agent_chat.messages_mut(scope_key);
                            match bucket.last_mut() {
                                Some(last)
                                    if last.kind == AgentMessageKind::Agent
                                        && last.body.is_empty() =>
                                {
                                    last.kind = AgentMessageKind::Error;
                                    last.body = message;
                                }
                                _ => {
                                    bucket.push(AgentMessage {
                                        kind: AgentMessageKind::Error,
                                        body: message,
                                    });
                                }
                            }
                            view.notify_agent_result(scope_key, false, &summary, window, cx);
                            cx.notify();
                        }
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Collects earlier messages for the active scope plus the new question
    /// (in-memory only; the system prompt is built on the background thread).
    fn agent_history(&self, scope_key: Option<ProjectId>, prompt: &str) -> Vec<duplex_agent::Message> {
        use duplex_agent::{Message, Role};
        let mut messages = Vec::new();
        for msg in self.agent_chat.messages(scope_key) {
            match msg.kind {
                AgentMessageKind::User => messages.push(Message {
                    role: Role::User,
                    content: msg.body.clone(),
                    ..Default::default()
                }),
                AgentMessageKind::Agent if !msg.body.is_empty() => messages.push(Message {
                    role: Role::Assistant,
                    content: msg.body.clone(),
                    ..Default::default()
                }),
                AgentMessageKind::Agent | AgentMessageKind::Error => {}
            }
        }
        messages.push(Message {
            role: Role::User,
            content: prompt.to_owned(),
            ..Default::default()
        });
        messages
    }

    fn fill_agent_prompt(&mut self, prompt: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_chat.input.update(cx, |s, cx| {
            s.set_value(prompt.to_owned(), window, cx);
        });
        self.agent_chat.input_empty = prompt.trim().is_empty();
        window.focus(&self.agent_chat.input.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn agent_chat_view(&self, window: &Window, cx: &Context<Self>) -> Div {
        let active = self.panes.active == Pane::L2;
        let project = self.sync.selected_project();
        let scope_key = project.map(|p| p.id);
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
        let pending = self.agent_chat.in_flight.is_some();
        let history = self.agent_chat.messages(scope_key);

        let header = self
            .l2_toolbar(active, cx)
            .child(icon(ICON_SPARKLES).color(semantic::collaboration()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active { text::primary() } else { text::secondary() })
                    .child("Agent Chat"),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(scope_name.clone()),
            )
            .child(div().flex_1())
            .child(self.l2_mode_switcher(cx))
            .child(
                icon_button("close-agent-chat", ICON_CLOSE, "Close detail")
                    .on_click(cx.listener(|v, _, _, cx| v.close_detail(cx))),
            );

        let body = if history.is_empty() {
            let scope_meta = match file_count {
                0 => "No files in scope".to_owned(),
                1 => "1 file in scope".to_owned(),
                n => format!("{n} files in scope"),
            };
            let suggestion = |id: &'static str, text: &'static str| {
                control(id, Paint::secondary())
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
                .child(symbol_tile(ICON_SPARKLES, semantic::collaboration(), 60.))
                .child(
                    div()
                        .mt_3()
                        .type_style(Type::Workspace)
                        .text_center()
                        .text_color(text::primary())
                        .child(format!("Ask about {scope_name}")),
                )
                .child(
                    div()
                        .mt_1()
                        .type_style(Type::Meta)
                        .text_color(text::muted())
                        .child(format!(
                            "{scope_meta} · {}",
                            if self
                                .app_settings
                                .agent_base_url
                                .as_deref()
                                .is_some_and(|url| !url.trim().is_empty())
                            {
                                "Ready"
                            } else {
                                "Endpoint not set"
                            }
                        )),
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
                .py_4()
                .context_menu({
                    let view = cx.weak_entity();
                    move |menu, _, _| {
                        menu_frame(menu).item(destructive_menu_item_disabled(
                            ICON_DELETE,
                            "Clear chat",
                            pending,
                            &view,
                            move |v, _, cx| {
                                v.agent_chat.conversations.remove(&scope_key);
                                cx.notify();
                            },
                        ))
                    }
                });
            let view = cx.weak_entity();
            for (i, msg) in history.iter().enumerate() {
                match msg.kind {
                    AgentMessageKind::User => {
                        let body = msg.body.clone();
                        let view = view.clone();
                        list = list.child(
                            div()
                                .id(("agent-message", i))
                                .self_end()
                                .max_w(relative(0.85))
                                .px_3()
                                .py_2()
                                .rounded(radius::NODE)
                                .bg(surface::elevated())
                                .border_1()
                                .border_color(border::subtle())
                                .type_style(Type::Message)
                                .text_color(text::primary())
                                .child(body.clone())
                                .context_menu(move |menu, _, _| {
                                    let copy = body.clone();
                                    menu_frame(menu)
                                        .item(menu_item(
                                            ICON_COPY,
                                            "Copy message",
                                            &view,
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy.clone(),
                                                ));
                                            },
                                        ))
                                        .separator()
                                        .item(destructive_menu_item_disabled(
                                            ICON_DELETE,
                                            "Clear chat",
                                            pending,
                                            &view,
                                            move |v, _, cx| {
                                                v.agent_chat.conversations.remove(&scope_key);
                                                cx.notify();
                                            },
                                        ))
                                }),
                        );
                    }
                    AgentMessageKind::Agent | AgentMessageKind::Error => {
                        let failed = msg.kind == AgentMessageKind::Error;
                        let waiting = !failed && msg.body.is_empty();
                        let body = msg.body.clone();
                        let view = view.clone();
                        list = list.child(
                            div()
                                .id(("agent-message", i))
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    div().mt(px(3.)).child(
                                        icon(ICON_SPARKLES).small().color(if failed {
                                            semantic::error()
                                        } else {
                                            accent::base()
                                        }),
                                    ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .type_style(Type::Body)
                                        .text_color(if failed {
                                            semantic::error()
                                        } else if waiting {
                                            text::muted()
                                        } else {
                                            text::secondary()
                                        })
                                        .child(if waiting {
                                            "Thinking…".to_owned()
                                        } else {
                                            body.clone()
                                        }),
                                )
                                .context_menu(move |menu, _, _| {
                                    let copy = body.clone();
                                    menu_frame(menu)
                                        .item(
                                            menu_item(
                                                ICON_COPY,
                                                "Copy message",
                                                &view,
                                                move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(copy.clone()),
                                                    );
                                                },
                                            )
                                            .disabled(waiting),
                                        )
                                        .separator()
                                        .item(destructive_menu_item_disabled(
                                            ICON_DELETE,
                                            "Clear chat",
                                            pending,
                                            &view,
                                            move |v, _, cx| {
                                                v.agent_chat.conversations.remove(&scope_key);
                                                cx.notify();
                                            },
                                        ))
                                }),
                        );
                    }
                }
            }
            crate::chat::scroll_frame(list, self.agent_chat.scrollbar.clone()).into_any_element()
        };

        let action_btn = if pending {
            icon_button_with("agent-stop", ICON_CLOSE, "Stop", Paint::secondary())
                .on_click(cx.listener(|v, _, _, cx| v.cancel_agent_prompt(cx)))
        } else {
            icon_button_with("agent-submit", ICON_SEND, "Ask", Paint::primary())
                .disabled(empty_input)
                .on_click(cx.listener(|v, _, w, cx| v.submit_agent_prompt(w, cx)))
        };

        let composer = div().flex_none().px_4().pb_4().pt_2().child(
            composer_frame(focused)
                .child(
                    div().flex_1().min_w_0().pl_1().child(
                        Input::new(&self.agent_chat.input)
                            .appearance(false)
                            .type_style(Type::Message),
                    ),
                )
                .child(action_btn),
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
