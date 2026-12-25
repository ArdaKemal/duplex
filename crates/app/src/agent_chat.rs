//! Agent Chat view for L2: answers questions using the active project's files.
//! Requests run on GPUI's background executor against the endpoint configured
//! in Settings, streamed via `duplex-agent` (`ureq`).

use super::*;
use crate::agent_scope;
use crate::agent_tools;
use crate::design::*;
use crate::panes::{Detail, Pane};
use gpui_component::menu::ContextMenuExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// High safety ceiling against runaway loops; normal multi-step work relies on
/// rolling compaction, duplicate-call detection, and the user's Stop button.
const MAX_TOOL_TURNS: usize = 32;
/// Maximum persisted messages kept per project/workspace conversation.
const MAX_PERSISTED_PER_SCOPE: usize = 100;
const TRIMMED_TOOL_PLACEHOLDER: &str = "[earlier tool output compacted]";

/// Dynamic byte budgets derived from the configured model context window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ContextBudget {
    history_bytes: usize,
    compact_threshold_bytes: usize,
    fallback_tool_bytes: usize,
}

impl ContextBudget {
    fn from_tokens(context_tokens: u32) -> Self {
        // Assume ~3.5 bytes/token and reserve ~35% for schemas, thinking & reply.
        let input_bytes = (context_tokens as usize).saturating_mul(35) / 10 * 65 / 100;
        let history_bytes = (input_bytes * 35 / 100).clamp(8 * 1024, 256 * 1024);
        let compact_threshold_bytes = (input_bytes * 80 / 100).clamp(16 * 1024, 1024 * 1024);
        let fallback_tool_bytes = (compact_threshold_bytes * 70 / 100).max(12 * 1024);
        Self {
            history_bytes,
            compact_threshold_bytes,
            fallback_tool_bytes,
        }
    }
}

/// What a chat bubble is.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum AgentMessageKind {
    User,
    Agent,
    Error,
}

#[derive(Clone, Serialize, Deserialize)]
struct AgentMessage {
    kind: AgentMessageKind,
    body: String,
}

/// A slice of work coming back from the background request.
enum AgentUpdate {
    DetectedContext((String, String), Option<u32>),
    Status(String),
    Delta(String),
    Done,
    Failed(String),
}

struct InFlightRequest {
    id: u64,
    scope_key: Option<ProjectId>,
    cancel: Arc<AtomicBool>,
    status: Option<String>,
}

pub struct AgentChatUi {
    input: Entity<InputState>,
    /// Per-project (or workspace `None`) chat history so switching projects
    /// never leaks one project's conversation into another.
    conversations: HashMap<Option<ProjectId>, Vec<AgentMessage>>,
    /// Disk file storing per-workspace agent conversations.
    history_path: PathBuf,
    /// Cached auto-detected context windows keyed by `(base_url, model)`.
    detected_context: HashMap<(String, String), Option<u32>>,
    /// Active request, if any; blocks further submits until done or cancelled.
    in_flight: Option<InFlightRequest>,
    next_request_id: u64,
    pub(crate) scroll: ScrollHandle,
    /// Own-entity scrollbar, so scroll notifications stay off the root view.
    scrollbar: Entity<crate::chat::ScrollbarView>,
    /// Last seen emptiness of the prompt input, for flip-only notifications.
    input_empty: bool,
    _sub: Subscription,
}

impl AgentChatUi {
    pub fn new(
        workspace_id: Uuid,
        data_dir: &Path,
        window: &mut Window,
        cx: &mut Context<View>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Ask about workspace files…"));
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
        let history_path = data_dir.join(format!("agent-history-{workspace_id}.json"));
        let conversations = load_conversations(&history_path);
        Self {
            input,
            conversations,
            history_path,
            detected_context: HashMap::new(),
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
        self.persist_agent_history(cx);
        cx.notify();
    }

    fn persist_agent_history(&self, cx: &Context<Self>) {
        let path = self.agent_chat.history_path.clone();
        let snapshot: HashMap<Option<ProjectId>, Vec<AgentMessage>> = self
            .agent_chat
            .conversations
            .iter()
            .map(|(&k, msgs)| {
                let start = msgs.len().saturating_sub(MAX_PERSISTED_PER_SCOPE);
                (k, msgs[start..].to_vec())
            })
            .collect();
        cx.background_executor()
            .spawn(async move {
                let _ = save_conversations(&path, &snapshot);
            })
            .detach();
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
        // the UI thread; context probing and all tool I/O run in the background.
        let prior_messages: Vec<AgentMessage> = self.agent_chat.messages(scope_key).to_vec();
        let prompt_for_bg = prompt.clone();
        let manual_ctx = self.app_settings.agent_context_tokens;
        let cache_key = (config.base_url.trim().to_owned(), config.model.trim().to_owned());
        let cached_ctx = self.agent_chat.detected_context.get(&cache_key).copied();
        let online_peers: std::collections::HashSet<PeerId> =
            self.changes.online_peers().into_iter().collect();
        let mut peer_names = HashMap::new();
        for &id in self
            .sync
            .known_peers
            .iter()
            .chain(online_peers.iter())
            .chain(std::iter::once(&self.peer))
        {
            peer_names.insert(id, self.member_display_name(id));
        }
        let scope = agent_tools::Scope::from_context(
            &self.sync,
            peer_names,
            online_peers,
            self.worker.read(cx).notifications.last_seen_seq,
            self.last_online_at,
            self.db_path.clone(),
        );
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
            status: None,
        });
        self.agent_chat.scroll.scroll_to_bottom();
        cx.notify();

        let (tx, rx) = async_channel::unbounded();
        let executor = cx.background_executor().clone();
        let tools = agent_tools::tool_specs();
        executor
            .spawn(async move {
                let effective_tokens = if let Some(n) = manual_ctx {
                    n.clamp(4_096, 2_000_000)
                } else if let Some(cached) = cached_ctx {
                    cached.unwrap_or(32_768)
                } else {
                    let detected = duplex_agent::detect_context_tokens(&config);
                    let _ = tx.try_send(AgentUpdate::DetectedContext(cache_key, detected));
                    detected.unwrap_or(32_768)
                };
                let budget = ContextBudget::from_tokens(effective_tokens);
                let history = build_bounded_history(
                    &prior_messages,
                    &prompt_for_bg,
                    budget.history_bytes,
                );
                let mut messages = Vec::with_capacity(history.len() + 1);
                messages.push(duplex_agent::Message {
                    role: duplex_agent::Role::System,
                    content: agent_scope::system_prompt(&scope),
                    ..Default::default()
                });
                messages.extend(history);

                let mut runner = agent_tools::Runner::new(&scope);
                let mut accumulated = String::new();
                let mut turns = 0;
                let mut needs_separator = false;
                let mut last_call_sig: Option<Vec<(String, String)>> = None;
                let mut repeated_calls = 0usize;
                let mut retried_overflow = false;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    // Withhold tools only if the safety ceiling or a repeated
                    // identical-call loop is hit, so the model synthesizes an answer.
                    let force_answer = turns >= MAX_TOOL_TURNS || repeated_calls >= 2;
                    let offered_tools: &[duplex_agent::ToolSpec] = if force_answer {
                        &[]
                    } else {
                        &tools
                    };
                    let finish = match duplex_agent::stream_chat(
                        &config,
                        &messages,
                        offered_tools,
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
                            retried_overflow = false;
                            if turns > MAX_TOOL_TURNS {
                                AgentUpdate::Failed(
                                    "The agent made too many tool requests.".into(),
                                )
                            } else {
                                let sig: Vec<(String, String)> = calls
                                    .iter()
                                    .map(|c| (c.name.clone(), c.arguments.clone()))
                                    .collect();
                                if last_call_sig.as_ref() == Some(&sig) {
                                    repeated_calls += 1;
                                } else {
                                    last_call_sig = Some(sig);
                                    repeated_calls = 0;
                                }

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
                                    let _ = tx.try_send(AgentUpdate::Status(
                                        agent_tools::status_label(&call.name, &call.arguments),
                                    ));
                                    let result = runner.run(&call.name, &call.arguments);
                                    messages.push(duplex_agent::Message {
                                        role: duplex_agent::Role::Tool,
                                        content: result,
                                        tool_calls: Vec::new(),
                                        tool_call_id: Some(call.id.clone()),
                                    });
                                }
                                if message_bytes(&messages) > budget.compact_threshold_bytes {
                                    let _ = tx.try_send(AgentUpdate::Status(
                                        "Compacting context…".into(),
                                    ));
                                    compact_or_trim(
                                        &config,
                                        &mut messages,
                                        &cancel,
                                        budget.fallback_tool_bytes,
                                    );
                                }
                                continue;
                            }
                        }
                        Err(_) if cancel.load(Ordering::Relaxed) => break,
                        Err(e) => {
                            let msg = e.to_string();
                            if !retried_overflow && is_context_overflow(&msg) {
                                retried_overflow = true;
                                let _ = tx.try_send(AgentUpdate::Status(
                                    "Compacting context…".into(),
                                ));
                                compact_or_trim(
                                    &config,
                                    &mut messages,
                                    &cancel,
                                    budget.fallback_tool_bytes / 2,
                                );
                                continue;
                            }
                            AgentUpdate::Failed(msg)
                        }
                    };
                    let _ = tx.send(finish).await;
                    break;
                }
            })
            .detach();
        cx.spawn_in(window, async move |weak, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let mut only_deltas = true;
                let res = weak.update_in(cx, |view, window, cx| {
                    let is_current = view
                        .agent_chat
                        .in_flight
                        .as_ref()
                        .is_some_and(|r| r.id == req_id);
                    if !is_current {
                        return;
                    }
                    let mut notify = false;
                    for update in batch {
                        match update {
                            AgentUpdate::DetectedContext(key, tokens) => {
                                view.agent_chat.detected_context.insert(key, tokens);
                            }
                            AgentUpdate::Status(label) => {
                                only_deltas = false;
                                if let Some(req) = view.agent_chat.in_flight.as_mut() {
                                    req.status = Some(label);
                                }
                                view.agent_chat.scroll.scroll_to_bottom();
                                notify = true;
                            }
                            AgentUpdate::Delta(text) => {
                                if let Some(req) = view.agent_chat.in_flight.as_mut() {
                                    req.status = None;
                                }
                                if let Some(last) =
                                    view.agent_chat.messages_mut(scope_key).last_mut()
                                {
                                    last.body.push_str(&text);
                                }
                                view.agent_chat.scroll.scroll_to_bottom();
                                notify = true;
                            }
                            AgentUpdate::Done => {
                                only_deltas = false;
                                view.agent_chat.in_flight = None;
                                let preview = if let Some(last) =
                                    view.agent_chat.messages_mut(scope_key).last_mut()
                                {
                                    if last.kind == AgentMessageKind::Agent
                                        && last.body.is_empty()
                                    {
                                        last.body = "(the agent returned no answer)".into();
                                    }
                                    last.body.clone()
                                } else {
                                    String::new()
                                };
                                view.persist_agent_history(cx);
                                view.notify_agent_result(scope_key, true, &preview, window, cx);
                                notify = true;
                            }
                            AgentUpdate::Failed(message) => {
                                only_deltas = false;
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
                                view.persist_agent_history(cx);
                                view.notify_agent_result(scope_key, false, &summary, window, cx);
                                notify = true;
                            }
                        }
                    }
                    if notify {
                        cx.notify();
                    }
                });
                if res.is_err() {
                    break;
                }
                // Pace streaming token redraws to ~30 fps so fast models don't
                // rebuild the entire window on every SSE chunk.
                if only_deltas {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(33))
                        .await;
                }
            }
        })
        .detach();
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
                        .child(suggestion("agent-s2", "What changed recently?"))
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
                                v.persist_agent_history(cx);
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
                        let is_streaming_last = i + 1 == history.len()
                            && self
                                .agent_chat
                                .in_flight
                                .as_ref()
                                .is_some_and(|r| r.scope_key == scope_key);
                        let live_status = if is_streaming_last {
                            self.agent_chat
                                .in_flight
                                .as_ref()
                                .and_then(|r| r.status.clone())
                        } else {
                            None
                        };
                        let body = SharedString::from(msg.body.clone());
                        let content = if waiting {
                            live_status
                                .clone()
                                .unwrap_or_else(|| "Thinking…".to_owned())
                                .into_any_element()
                        } else if failed {
                            body.clone().into_any_element()
                        } else {
                            crate::inspector::markdown_view(("agent-markdown", i), body.clone())
                                .into_any_element()
                        };
                        let view = view.clone();
                        let content_col = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .type_style(Type::Body)
                                    .text_color(if failed {
                                        semantic::error()
                                    } else if waiting {
                                        text::muted()
                                    } else {
                                        text::secondary()
                                    })
                                    .child(content),
                            )
                            .when(!waiting && live_status.is_some(), |col| {
                                col.child(
                                    div()
                                        .type_style(Type::Meta)
                                        .text_color(text::muted())
                                        .child(live_status.clone().unwrap_or_default()),
                                )
                            });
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
                                .child(content_col)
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
                                                        ClipboardItem::new_string(copy.to_string()),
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

/// Builds bounded prior history ending with the full `prompt`, keeping the
/// newest prior messages within `budget` bytes and starting on a `User` turn.
fn build_bounded_history(
    prior: &[AgentMessage],
    prompt: &str,
    budget: usize,
) -> Vec<duplex_agent::Message> {
    use duplex_agent::{Message, Role};

    let mut used = 0usize;
    let mut kept_rev: Vec<Message> = Vec::new();

    for msg in prior.iter().rev() {
        let role = match msg.kind {
            AgentMessageKind::User => Role::User,
            AgentMessageKind::Agent if !msg.body.is_empty() => Role::Assistant,
            AgentMessageKind::Agent | AgentMessageKind::Error => continue,
        };
        if used.saturating_add(msg.body.len()) > budget {
            break;
        }
        used += msg.body.len();
        kept_rev.push(Message {
            role,
            content: msg.body.clone(),
            ..Default::default()
        });
    }

    // Never start prior history with an orphaned Assistant reply.
    while kept_rev.last().is_some_and(|m| m.role == Role::Assistant) {
        kept_rev.pop();
    }

    kept_rev.reverse();
    kept_rev.push(Message {
        role: Role::User,
        content: prompt.to_owned(),
        ..Default::default()
    });
    kept_rev
}

fn message_bytes(messages: &[duplex_agent::Message]) -> usize {
    messages
        .iter()
        .map(|m| {
            m.content.len()
                + m.tool_calls
                    .iter()
                    .map(|c| c.name.len() + c.arguments.len())
                    .sum::<usize>()
        })
        .sum()
}

fn is_context_overflow(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("context length")
        || lower.contains("maximum context")
        || lower.contains("too many tokens")
        || lower.contains("exceeds the context")
        || lower.contains("n_ctx")
}

/// Summarizes earlier tool turns into a compact working summary so long
/// investigations keep their findings without overflowing smaller context
/// windows. Falls back to trimming oldest tool payloads if summarization fails.
fn compact_or_trim(
    config: &duplex_agent::Config,
    messages: &mut Vec<duplex_agent::Message>,
    cancel: &AtomicBool,
    fallback_budget: usize,
) {
    if !summarize_older_turns(config, messages, cancel) {
        trim_oldest_tool_outputs(messages, fallback_budget);
    }
}

/// Collapses older turns between the system prompt and the latest assistant+tool
/// exchange into a concise factual summary generated by the configured model.
fn summarize_older_turns(
    config: &duplex_agent::Config,
    messages: &mut Vec<duplex_agent::Message>,
    cancel: &AtomicBool,
) -> bool {
    use duplex_agent::{Message, Role};

    // Keep index 0 (system) and the latest assistant tool-call + its tool results.
    let Some(keep_from) = messages
        .iter()
        .rposition(|m| m.role == Role::Assistant && !m.tool_calls.is_empty())
    else {
        return false;
    };
    if keep_from <= 2 {
        return false;
    }

    const MAX_TRANSCRIPT_BYTES: usize = 16 * 1024;
    let mut entries: Vec<String> = Vec::new();
    for m in &messages[1..keep_from] {
        let label = match m.role {
            Role::System => "System",
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Tool => "Tool",
        };
        let body: String = m.content.chars().take(1000).collect();
        if !body.trim().is_empty() {
            entries.push(format!("{label}: {body}\n"));
        }
    }
    if entries.is_empty() {
        return false;
    }
    // Always retain the opening user goal plus the most recent steps within cap.
    let mut transcript = entries[0].clone();
    if entries.len() > 1 {
        let mut tail_rev = Vec::new();
        let mut used = transcript.len();
        for entry in entries[1..].iter().rev() {
            if used.saturating_add(entry.len()) > MAX_TRANSCRIPT_BYTES {
                break;
            }
            used += entry.len();
            tail_rev.push(entry.as_str());
        }
        for entry in tail_rev.into_iter().rev() {
            transcript.push_str(entry);
        }
    }

    let req = [
        Message {
            role: Role::System,
            content: "Summarize the earlier conversation and tool findings concisely in bullet \
                      points. Preserve exact file paths, line numbers, seq numbers, identifiers, \
                      and the user's original goal."
                .into(),
            ..Default::default()
        },
        Message {
            role: Role::User,
            content: transcript,
            ..Default::default()
        },
    ];
    let mut summary = String::new();
    let ok = duplex_agent::stream_chat(config, &req, &[], |delta| {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        summary.push_str(delta);
        summary.len() < 4096
    })
    .is_ok();
    if !ok || summary.trim().is_empty() {
        return false;
    }

    let tail = messages.split_off(keep_from);
    messages.truncate(1); // keep system prompt
    messages.push(Message {
        role: Role::User,
        content: format!("[Working summary of earlier steps]\n{}", summary.trim()),
        ..Default::default()
    });
    messages.extend(tail);
    true
}

/// Fallback when summary compaction cannot run: evicts oldest `Role::Tool`
/// payloads while preserving `tool_call_id` pairing.
fn trim_oldest_tool_outputs(messages: &mut [duplex_agent::Message], budget: usize) {
    use duplex_agent::Role;

    let mut total: usize = messages
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content.len())
        .sum();
    if total <= budget {
        return;
    }
    for msg in messages.iter_mut() {
        if total <= budget {
            break;
        }
        if msg.role == Role::Tool && msg.content != TRIMMED_TOOL_PLACEHOLDER {
            let prev = msg.content.len();
            if prev > TRIMMED_TOOL_PLACEHOLDER.len() {
                msg.content = TRIMMED_TOOL_PLACEHOLDER.to_owned();
                total -= prev - TRIMMED_TOOL_PLACEHOLDER.len();
            }
        }
    }
}

fn load_conversations(path: &Path) -> HashMap<Option<ProjectId>, Vec<AgentMessage>> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(stored) = serde_json::from_str::<HashMap<String, Vec<AgentMessage>>>(&raw) else {
        return HashMap::new();
    };
    let mut out = HashMap::with_capacity(stored.len());
    for (k, msgs) in stored {
        let key = if k == "workspace" {
            None
        } else if let Ok(uuid) = Uuid::parse_str(&k) {
            Some(ProjectId(uuid))
        } else {
            continue;
        };
        if !msgs.is_empty() {
            out.insert(key, msgs);
        }
    }
    out
}

fn save_conversations(
    path: &Path,
    conversations: &HashMap<Option<ProjectId>, Vec<AgentMessage>>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut stored: HashMap<String, &Vec<AgentMessage>> = HashMap::with_capacity(conversations.len());
    for (k, msgs) in conversations {
        if msgs.is_empty() {
            continue;
        }
        let key = match k {
            None => "workspace".to_owned(),
            Some(pid) => pid.0.to_string(),
        };
        stored.insert(key, msgs);
    }
    let data = serde_json::to_vec_pretty(&stored)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use duplex_agent::{Message, Role};

    #[core::prelude::v1::test]
    fn bounded_history_drops_oldest_and_starts_with_user() {
        let prior = vec![
            AgentMessage {
                kind: AgentMessageKind::User,
                body: "u1 ".repeat(100),
            },
            AgentMessage {
                kind: AgentMessageKind::Agent,
                body: "a1 ".repeat(100),
            },
            AgentMessage {
                kind: AgentMessageKind::User,
                body: "recent question".into(),
            },
            AgentMessage {
                kind: AgentMessageKind::Agent,
                body: "recent answer".into(),
            },
        ];
        // Budget fits the recent pair plus `a1` alone, which must be popped so
        // history never starts with an orphaned Assistant reply.
        let history = build_bounded_history(&prior, "follow up", 400);
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].role, Role::User);
        assert_eq!(history[0].content, "recent question");
        assert_eq!(history[1].role, Role::Assistant);
        assert_eq!(history[2].content, "follow up");
    }

    #[core::prelude::v1::test]
    fn trim_oldest_tool_outputs_preserves_ids() {
        let mut messages = vec![
            Message {
                role: Role::Tool,
                content: "A".repeat(30_000),
                tool_call_id: Some("call_1".into()),
                ..Default::default()
            },
            Message {
                role: Role::Tool,
                content: "B".repeat(25_000),
                tool_call_id: Some("call_2".into()),
                ..Default::default()
            },
        ];
        let budget = ContextBudget::from_tokens(32_768);
        trim_oldest_tool_outputs(&mut messages, budget.fallback_tool_bytes);
        assert_eq!(messages[0].content, TRIMMED_TOOL_PLACEHOLDER);
        assert_eq!(messages[0].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(messages[1].content.len(), 25_000);
    }

    #[core::prelude::v1::test]
    fn context_budget_scales_with_window() {
        let small = ContextBudget::from_tokens(32_768);
        let large = ContextBudget::from_tokens(131_072);
        assert!(large.history_bytes > small.history_bytes);
        assert!(large.compact_threshold_bytes > small.compact_threshold_bytes);
    }

    #[core::prelude::v1::test]
    fn conversations_persist_and_reload_by_scope() {
        let dir = std::env::temp_dir().join(format!("duplex-agent-hist-{}", Uuid::new_v4()));
        let path = dir.join("history.json");
        let pid = ProjectId(Uuid::new_v4());
        let mut map = HashMap::new();
        map.insert(
            None,
            vec![AgentMessage {
                kind: AgentMessageKind::User,
                body: "workspace hi".into(),
            }],
        );
        map.insert(
            Some(pid),
            vec![AgentMessage {
                kind: AgentMessageKind::Agent,
                body: "project reply".into(),
            }],
        );
        save_conversations(&path, &map).unwrap();
        let loaded = load_conversations(&path);
        assert_eq!(loaded.get(&None).unwrap()[0].body, "workspace hi");
        assert_eq!(loaded.get(&Some(pid)).unwrap()[0].body, "project reply");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[core::prelude::v1::test]
    fn detects_context_overflow_errors() {
        assert!(is_context_overflow("maximum context length exceeded (HTTP 400)"));
        assert!(is_context_overflow("request exceeds n_ctx"));
        assert!(!is_context_overflow("Invalid API key (HTTP 401)"));
    }
}
