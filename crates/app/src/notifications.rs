//! Notification preferences, routing, instant in-app toast overlay, and native
//! OS desktop notifications via `gpui`.

use super::*;
use crate::design::*;
use duplex_chat::IncomingMessage;
use duplex_files::Hash;
use duplex_sync::PublicKey;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::Duration;

const SYSTEM_TAG_PREFIX: &str = "duplex/";
const MAX_VISIBLE_TOASTS: usize = 4;
const TOAST_WIDTH: f32 = 400.;
/// Space between a toast and the edges of the pane it floats over, the same as a
/// toolbar's own margin so it lines up with the toolbar's last button.
const TOAST_MARGIN: f32 = 20.;
const MAX_SYSTEM_CALLBACKS: usize = 64;
const TOAST_LIFETIME: Duration = Duration::from_secs(5);
const TOAST_RESUME_GRACE: Duration = Duration::from_secs(2);

/// Where a resolved notification is delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    InApp,
    System,
}

/// Visual tone for an in-app toast card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastTone {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastTone {
    fn color(self) -> Rgba {
        match self {
            Self::Info => semantic::info(),
            Self::Success => semantic::success(),
            Self::Warning => semantic::warning(),
            Self::Error => semantic::error(),
        }
    }
}

type ClickAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Individual notification categories that the user can toggle independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotificationKind {
    Chat,
    Replies,
    Requests,
    Conflicts,
    Agent,
    Updates,
    Transfers,
}

pub const ALL_NOTIFICATION_KINDS: [NotificationKind; 7] = [
    NotificationKind::Chat,
    NotificationKind::Replies,
    NotificationKind::Requests,
    NotificationKind::Conflicts,
    NotificationKind::Agent,
    NotificationKind::Updates,
    NotificationKind::Transfers,
];

impl NotificationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat messages",
            Self::Replies => "Replies to you",
            Self::Requests => "Join & link requests",
            Self::Conflicts => "File conflicts",
            Self::Agent => "Agent replies",
            Self::Updates => "App updates",
            Self::Transfers => "File transfers",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Chat => "notif-toggle-chat",
            Self::Replies => "notif-toggle-replies",
            Self::Requests => "notif-toggle-requests",
            Self::Conflicts => "notif-toggle-conflicts",
            Self::Agent => "notif-toggle-agent",
            Self::Updates => "notif-toggle-updates",
            Self::Transfers => "notif-toggle-transfers",
        }
    }

    /// Transfers are surfaced as in-app toasts only so routine downloads do not
    /// clutter the OS notification center.
    pub fn in_app_only(self) -> bool {
        matches!(self, Self::Transfers)
    }
}

/// Persisted notification preferences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationSettings {
    /// Allow in-app toast notifications.
    pub in_app: bool,
    /// Allow native OS desktop notifications.
    pub system: bool,
    pub chat: bool,
    pub replies: bool,
    pub requests: bool,
    pub conflicts: bool,
    pub agent: bool,
    pub updates: bool,
    pub transfers: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            in_app: true,
            system: true,
            chat: true,
            replies: true,
            requests: true,
            conflicts: true,
            agent: true,
            updates: true,
            transfers: true,
        }
    }
}

impl NotificationSettings {
    pub fn is_off(&self) -> bool {
        !self.in_app && !self.system
    }

    pub fn turn_off(&mut self) {
        self.in_app = false;
        self.system = false;
    }

    pub fn is_enabled(&self, kind: NotificationKind) -> bool {
        match kind {
            NotificationKind::Chat => self.chat,
            NotificationKind::Replies => self.replies,
            NotificationKind::Requests => self.requests,
            NotificationKind::Conflicts => self.conflicts,
            NotificationKind::Agent => self.agent,
            NotificationKind::Updates => self.updates,
            NotificationKind::Transfers => self.transfers,
        }
    }

    pub fn toggle(&mut self, kind: NotificationKind) {
        let slot = match kind {
            NotificationKind::Chat => &mut self.chat,
            NotificationKind::Replies => &mut self.replies,
            NotificationKind::Requests => &mut self.requests,
            NotificationKind::Conflicts => &mut self.conflicts,
            NotificationKind::Agent => &mut self.agent,
            NotificationKind::Updates => &mut self.updates,
            NotificationKind::Transfers => &mut self.transfers,
        };
        *slot = !*slot;
    }

    /// Chooses whether and how a notification should be delivered given the
    /// current window focus and whether the user is already looking at the
    /// target view.
    pub fn resolve_delivery(
        &self,
        kind: NotificationKind,
        window_focused: bool,
        viewing_target: bool,
    ) -> Option<Delivery> {
        if !self.is_enabled(kind) || self.is_off() {
            return None;
        }
        if kind.in_app_only() {
            return self.in_app.then_some(Delivery::InApp);
        }
        if window_focused && viewing_target {
            return None;
        }
        if !window_focused {
            if self.system {
                Some(Delivery::System)
            } else if self.in_app {
                Some(Delivery::InApp)
            } else {
                None
            }
        } else if self.in_app {
            Some(Delivery::InApp)
        } else if self.system {
            Some(Delivery::System)
        } else {
            None
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "in_app": self.in_app,
            "system": self.system,
            "chat": self.chat,
            "replies": self.replies,
            "requests": self.requests,
            "conflicts": self.conflicts,
            "agent": self.agent,
            "updates": self.updates,
            "transfers": self.transfers,
        })
    }

    pub fn from_json(value: Option<&serde_json::Value>) -> Self {
        let defaults = Self::default();
        let Some(obj) = value.and_then(|v| v.as_object()) else {
            return defaults;
        };
        let flag = |key: &str, default: bool| {
            obj.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
        };
        Self {
            in_app: flag("in_app", defaults.in_app),
            system: flag("system", defaults.system),
            chat: flag("chat", defaults.chat),
            replies: flag("replies", defaults.replies),
            requests: flag("requests", defaults.requests),
            conflicts: flag("conflicts", defaults.conflicts),
            agent: flag("agent", defaults.agent),
            updates: flag("updates", defaults.updates),
            transfers: flag("transfers", defaults.transfers),
        }
    }
}

// ---------------------------------------------------------------------------
// Global system-notification response registry
// ---------------------------------------------------------------------------

struct SystemEntry {
    window: AnyWindowHandle,
    on_click: Option<ClickAction>,
}

#[derive(Default)]
struct SystemRegistry {
    order: VecDeque<SharedString>,
    entries: HashMap<SharedString, SystemEntry>,
}

impl Global for SystemRegistry {}

/// Registers the OS notification click handler. Call once during app startup
/// after `cx.set_app_identity(...)`.
pub(super) fn init(cx: &mut App) {
    cx.set_global(SystemRegistry::default());
    cx.on_system_notification_response(|response, cx| {
        if !response.tag.starts_with(SYSTEM_TAG_PREFIX) {
            return;
        }
        cx.dismiss_system_notification(&response.tag).detach();
        cx.activate(true);
        let entry = cx
            .has_global::<SystemRegistry>()
            .then(|| cx.global_mut::<SystemRegistry>().entries.remove(&response.tag))
            .flatten();
        if let Some(entry) = entry {
            let _ = entry.window.update(cx, |_, window, cx| {
                window.activate_window();
                if let Some(on_click) = entry.on_click {
                    on_click(window, cx);
                }
            });
        }
    });
}

fn post_system_notification(
    tag: String,
    title: String,
    body: String,
    on_click: Option<ClickAction>,
    window: &Window,
    cx: &mut App,
) {
    let full_tag: SharedString = format!("{SYSTEM_TAG_PREFIX}{tag}").into();
    if cx.has_global::<SystemRegistry>() {
        let reg = cx.global_mut::<SystemRegistry>();
        reg.entries.insert(
            full_tag.clone(),
            SystemEntry {
                window: window.window_handle(),
                on_click,
            },
        );
        reg.order.retain(|t| t != &full_tag);
        reg.order.push_back(full_tag.clone());
        while reg.order.len() > MAX_SYSTEM_CALLBACKS {
            if let Some(oldest) = reg.order.pop_front() {
                reg.entries.remove(&oldest);
            }
        }
    }
    cx.show_system_notification(SystemNotification {
        tag: full_tag,
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

// ---------------------------------------------------------------------------
// Instant, zero-animation in-app toast overlay
// ---------------------------------------------------------------------------

struct ToastItem {
    id: u64,
    tag: String,
    glyph: Glyph,
    tone: ToastTone,
    title: SharedString,
    body: SharedString,
    on_click: Option<ClickAction>,
    hovered: bool,
    timer: Option<Task<()>>,
}

/// Global handle to the window's toast overlay entity.
pub(super) struct AppToasts(pub Entity<ToastCenter>);

impl Global for AppToasts {}

/// Renders stacked, instant-appear/instant-dismiss in-app toasts in Duplex's
/// own design tokens.
pub(super) struct ToastCenter {
    next_id: u64,
    items: Vec<ToastItem>,
}

impl ToastCenter {
    pub(super) fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn show(&mut self, title: &str, body: &str, cx: &mut Context<Self>) {
        let (title, body) = (title.to_owned(), body.to_owned());
        self.push(title.clone(), ICON_CHAT, ToastTone::Info, title, body, None, cx);
    }

    #[cfg(test)]
    pub(super) fn show_link(&mut self, open: ClickAction, cx: &mut Context<Self>) {
        let (tag, title) = ("link".to_owned(), "Kemal".to_owned());
        self.push(tag, ICON_CHAT, ToastTone::Info, title, "Hello".into(), Some(open), cx);
    }

    fn push(
        &mut self,
        tag: String,
        glyph: Glyph,
        tone: ToastTone,
        title: String,
        body: String,
        on_click: Option<ClickAction>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let timer = self.spawn_timer(id, TOAST_LIFETIME, cx);
        let item = ToastItem {
            id,
            tag: tag.clone(),
            glyph,
            tone,
            title: title.into(),
            body: body.into(),
            on_click,
            hovered: false,
            timer: Some(timer),
        };
        if let Some(existing) = self.items.iter_mut().find(|t| t.tag == tag) {
            *existing = item;
        } else {
            self.items.push(item);
            if self.items.len() > MAX_VISIBLE_TOASTS {
                let overflow = self.items.len() - MAX_VISIBLE_TOASTS;
                self.items.drain(0..overflow);
            }
        }
        cx.notify();
    }

    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.items.len();
        self.items.retain(|t| t.id != id);
        if self.items.len() != before {
            cx.notify();
        }
    }

    fn dismiss_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        let before = self.items.len();
        self.items.retain(|t| t.tag != tag);
        if self.items.len() != before {
            cx.notify();
        }
    }

    fn set_hovered(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if item.hovered == hovered {
            return;
        }
        item.hovered = hovered;
        if hovered {
            item.timer = None;
        } else {
            let timer = self.spawn_timer(id, TOAST_RESUME_GRACE, cx);
            if let Some(item) = self.items.iter_mut().find(|t| t.id == id) {
                item.timer = Some(timer);
            }
        }
    }

    fn spawn_timer(&self, id: u64, duration: Duration, cx: &mut Context<Self>) -> Task<()> {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            executor.timer(duration).await;
            let _ = weak.update(cx, |this, cx| {
                if this.items.iter().any(|t| t.id == id && !t.hovered) {
                    this.dismiss(id, cx);
                }
            });
        })
    }
}

impl Render for ToastCenter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.items.is_empty() {
            return div().into_any_element();
        }
        let cards = self.items.iter().map(|item| {
            let id = item.id;
            let has_body = !item.body.is_empty();

            let card = div()
                .id(("duplex-toast", id))
                .w_full()
                .rounded(radius::POPOVER)
                .shadow(floating_shadow())
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.set_hovered(id, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        this.dismiss(id, cx);
                    }),
                );

            let content = [
                div()
                    .pt(px(2.))
                    .flex_none()
                    .child(icon(item.glyph).color(item.tone.color()))
                    .into_any_element(),
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .type_style(Type::Project)
                            .text_color(text::primary())
                            .truncate()
                            .child(item.title.clone()),
                    )
                    .when(has_body, |d| {
                        d.child(
                            div()
                                .type_style(Type::Body)
                                .text_color(text::secondary())
                                .line_clamp(2)
                                .overflow_hidden()
                                .child(item.body.clone()),
                        )
                    })
                    .into_any_element(),
                icon_button_small(("duplex-toast-close", id), ICON_CLOSE, "Dismiss", Paint::quiet())
                    // Centers the button on the title's line.
                    .mt(px(-2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.dismiss(id, cx);
                    }))
                    .into_any_element(),
            ];
            fn frame<T: Styled>(card: T) -> T {
                card.w_full()
                    .rounded(radius::POPOVER)
                    .px_4()
                    .py_3()
                    .flex()
                    .items_start()
                    .gap_3()
            }
            match item.on_click.clone() {
                Some(open) => {
                    let center = cx.entity().downgrade();
                    card.child(
                        frame(control(("duplex-toast-open", id), Paint::toast()))
                            .role(Role::Button)
                            .on_click(move |_, window, cx| {
                                let _ = center.update(cx, |this, cx| {
                                    this.dismiss(id, cx);
                                });
                                open(window, cx);
                            })
                            .children(content),
                    )
                }
                None => card.child(
                    frame(div())
                        .bg(surface::popover())
                        .border_1()
                        .border_color(border::default())
                        .children(content),
                ),
            }
        });

        deferred(
            div()
                .id("duplex-toast-layer")
                .debug_selector(|| "toasts".into())
                .absolute()
                .top(px(crate::panes::TRAY_INSET + metric::TOOLBAR + TOAST_MARGIN))
                .right(px(crate::panes::TRAY_INSET + TOAST_MARGIN))
                .w(px(TOAST_WIDTH))
                .flex()
                .flex_col()
                .gap_2()
                .children(cards),
        )
        .with_priority(2)
        .into_any_element()
    }
}

/// Per-workspace deduplication state so startup history and repeated refreshes
/// never re-fire old notifications.
pub struct Notifications {
    pub last_seen_seq: i64,
    seen_join_requests: HashSet<PublicKey>,
    seen_link_requests: HashSet<PublicKey>,
    seen_conflicts: HashSet<(ProjectId, String, Hash, Hash)>,
    notified_update: Option<String>,
    unread_channels: HashMap<ChannelId, usize>,
}

impl Notifications {
    pub fn new(
        last_seen_seq: i64,
        changes: &duplex_sync::Changes,
        snapshot: &project_sync::Snapshot,
    ) -> Self {
        let seen_join_requests = changes
            .pending_requests()
            .into_iter()
            .map(|r| r.pubkey)
            .collect();
        let seen_link_requests = changes
            .pending_link_requests()
            .into_iter()
            .map(|r| r.device)
            .collect();
        let seen_conflicts = snapshot
            .2
            .values()
            .flatten()
            .filter_map(|f| {
                f.conflict
                    .as_ref()
                    .map(|c| (f.project, f.path.clone(), f.hash, c.remote_hash))
            })
            .collect();
        Self {
            last_seen_seq,
            seen_join_requests,
            seen_link_requests,
            seen_conflicts,
            notified_update: None,
            unread_channels: HashMap::new(),
        }
    }

    pub fn unread_count(&self, channel_id: ChannelId) -> usize {
        self.unread_channels.get(&channel_id).copied().unwrap_or(0)
    }
}

/// Formats a compact single-line preview for a chat message body.
pub fn message_preview(msg: &IncomingMessage) -> String {
    let trimmed = msg.body.trim();
    if !trimmed.is_empty() {
        let single_line: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        return truncate_preview(&single_line, 120);
    }
    match (msg.image_count, msg.attachment_count) {
        (1, 0) => "Sent an image".into(),
        (n, 0) if n > 1 => format!("Sent {n} images"),
        (0, 1) => "Sent an attachment".into(),
        (0, n) if n > 1 => format!("Sent {n} attachments"),
        (i, a) if i > 0 && a > 0 => format!("Sent {} files", i + a),
        _ => "New message".into(),
    }
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

impl View {
    #[allow(clippy::too_many_arguments)]
    fn dispatch_notification(
        &self,
        delivery: Delivery,
        tag: String,
        glyph: Glyph,
        tone: ToastTone,
        title: String,
        body: String,
        on_click: Option<ClickAction>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match delivery {
            Delivery::InApp => {
                if let Some(toasts) = cx.try_global::<AppToasts>().map(|t| t.0.clone()) {
                    toasts.update(cx, |center, cx| {
                        center.push(tag, glyph, tone, title, body, on_click, cx);
                    });
                }
            }
            Delivery::System => {
                post_system_notification(tag, title, body, on_click, window, cx);
            }
        }
    }

    pub(super) fn clear_channel_notification(
        &mut self,
        channel_id: ChannelId,
        cx: &mut Context<Self>,
    ) {
        self.notifications.unread_channels.remove(&channel_id);
        let tag = format!("channel:{}", channel_id.0);
        if let Some(toasts) = cx.try_global::<AppToasts>().map(|t| t.0.clone()) {
            toasts.update(cx, |center, cx| center.dismiss_tag(&tag, cx));
        }
        cx.dismiss_system_notification(&format!("{SYSTEM_TAG_PREFIX}{tag}"))
            .detach();
    }

    fn is_own_peer(&self, peer: PeerId) -> bool {
        if peer == self.peer {
            return true;
        }
        self.changes
            .member_summary(peer)
            .is_some_and(|(uid, _)| self.changes.local_user_id() == Some(uid))
    }

    fn is_viewing_channel(&self, channel: ChannelId) -> bool {
        if self.target() != channel {
            return false;
        }
        match self.screen {
            Screen::Chat => true,
            Screen::Board => self.panes.detail == Some(panes::Detail::Chat),
            _ => false,
        }
    }

    fn is_viewing_agent(&self, scope_key: Option<ProjectId>) -> bool {
        self.screen == Screen::Board
            && self.panes.detail == Some(panes::Detail::AgentChat)
            && self.sync.selected == scope_key
    }

    fn is_viewing_updates(&self) -> bool {
        self.screen == Screen::Settings
            && self
                .settings
                .as_ref()
                .is_some_and(|s| s.category == settings::SettingsCategory::Updates)
    }

    fn channel_label(&self, channel_id: ChannelId) -> String {
        let Some(ch) = self.channels.iter().find(|c| c.id == channel_id) else {
            return "#chat".into();
        };
        if let Some(pid) = ch.project
            && let Some(proj) = self.sync.projects.iter().find(|p| p.id == pid)
        {
            return format!("{} · #{}", proj.name, ch.name);
        }
        format!("#{}", ch.name)
    }

    /// Processes newly persisted chat messages and posts coalesced notifications
    /// per channel (skipping own messages and respecting per-type settings).
    pub(super) fn notify_incoming_messages(
        &mut self,
        incoming: &[IncomingMessage],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(max_seq) = incoming.iter().map(|m| m.seq).max() {
            self.notifications.last_seen_seq = self.notifications.last_seen_seq.max(max_seq);
        }

        // Group remote messages by channel so bursts coalesce into one alert.
        let mut by_channel: HashMap<ChannelId, Vec<&IncomingMessage>> = HashMap::new();
        for msg in incoming {
            if !self.is_own_peer(msg.author) {
                by_channel.entry(msg.channel).or_default().push(msg);
            }
        }
        if by_channel.is_empty() {
            return;
        }

        let focused = window.is_window_active();
        let view = cx.entity().downgrade();
        for (channel_id, msgs) in by_channel {
            let has_reply = msgs
                .iter()
                .any(|m| m.reply_to_author.is_some_and(|a| self.is_own_peer(a)));
            let kind = if has_reply && self.app_settings.notifications.replies {
                NotificationKind::Replies
            } else {
                NotificationKind::Chat
            };
            let viewing = self.is_viewing_channel(channel_id);
            if !viewing {
                *self
                    .notifications
                    .unread_channels
                    .entry(channel_id)
                    .or_insert(0) += msgs.len();
            }
            let Some(delivery) = self
                .app_settings
                .notifications
                .resolve_delivery(kind, focused, viewing)
            else {
                continue;
            };

            let channel_name = self.channel_label(channel_id);
            let last = msgs[msgs.len() - 1];
            let author = self.member_display_name(last.author);
            let title = if has_reply {
                format!("{author} replied in {channel_name}")
            } else if msgs.len() == 1 {
                format!("{author} in {channel_name}")
            } else {
                format!("{} new messages in {channel_name}", msgs.len())
            };
            let body = if msgs.len() == 1 || has_reply {
                message_preview(last)
            } else {
                format!("{author}: {}", message_preview(last))
            };

            let weak = view.clone();
            let on_click: ClickAction = Rc::new(move |window, cx| {
                let _ = weak.update(cx, |v, cx| {
                    cx.emit(workspaces::Request::Activate(v.workspace_id));
                    v.run(Command::Select(channel_id), window, cx);
                });
            });
            self.dispatch_notification(
                delivery,
                format!("channel:{}", channel_id.0),
                if has_reply { ICON_REPLY } else { ICON_CHAT },
                ToastTone::Info,
                title,
                body,
                Some(on_click),
                window,
                cx,
            );
        }
    }

    /// Notifies on newly arrived workspace join requests (when local user can
    /// approve) and device link requests.
    pub(super) fn notify_pending_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let can_accept = self.changes.can_accept_device();

        let pending_joins = self.changes.pending_requests();
        let current_joins: HashSet<PublicKey> = pending_joins.iter().map(|r| r.pubkey).collect();
        let new_joins: Vec<_> = if can_accept {
            pending_joins
                .iter()
                .filter(|r| !self.notifications.seen_join_requests.contains(&r.pubkey))
                .collect()
        } else {
            Vec::new()
        };
        self.notifications.seen_join_requests = current_joins;

        let pending_links = self.changes.pending_link_requests();
        let current_links: HashSet<PublicKey> = pending_links.iter().map(|r| r.device).collect();
        let new_links: Vec<_> = pending_links
            .iter()
            .filter(|r| !self.notifications.seen_link_requests.contains(&r.device))
            .collect();
        self.notifications.seen_link_requests = current_links;

        if new_joins.is_empty() && new_links.is_empty() {
            return;
        }

        let focused = window.is_window_active();
        let viewing = self.screen == Screen::Users;
        let Some(delivery) = self.app_settings.notifications.resolve_delivery(
            NotificationKind::Requests,
            focused,
            viewing,
        ) else {
            return;
        };

        let view = cx.entity().downgrade();
        for req in new_joins {
            let weak = view.clone();
            let on_click: ClickAction = Rc::new(move |window, cx| {
                let _ = weak.update(cx, |v, cx| {
                    cx.emit(workspaces::Request::Activate(v.workspace_id));
                    v.run(Command::ShowUsers, window, cx);
                });
            });
            self.dispatch_notification(
                delivery,
                format!("join:{}", req.pubkey.short_id()),
                ICON_USER_PLUS,
                ToastTone::Warning,
                "Workspace join request".into(),
                format!("{} wants to join this workspace", req.display_name),
                Some(on_click),
                window,
                cx,
            );
        }

        for req in new_links {
            let weak = view.clone();
            let on_click: ClickAction = Rc::new(move |window, cx| {
                let _ = weak.update(cx, |v, cx| {
                    cx.emit(workspaces::Request::Activate(v.workspace_id));
                    v.run(Command::ShowUsers, window, cx);
                });
            });
            self.dispatch_notification(
                delivery,
                format!("link:{}", req.device.short_id()),
                ICON_QR,
                ToastTone::Info,
                "Device link request".into(),
                format!("{} wants to link to your account", req.device_name),
                Some(on_click),
                window,
                cx,
            );
        }
    }

    /// Notifies on newly detected file conflicts that require manual review.
    pub(super) fn notify_conflict(
        &mut self,
        file: &duplex_chat::ProjectFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(other) = &file.conflict else {
            return;
        };
        let key = (file.project, file.path.clone(), file.hash, other.remote_hash);
        if !self.notifications.seen_conflicts.insert(key) {
            return;
        }
        let focused = window.is_window_active();
        let viewing = self
            .conflicts
            .review
            .as_ref()
            .is_some_and(|r| r.file.project == file.project && r.file.path == file.path);
        let Some(delivery) = self.app_settings.notifications.resolve_delivery(
            NotificationKind::Conflicts,
            focused,
            viewing,
        ) else {
            return;
        };

        let project_name = self
            .sync
            .project(file.project)
            .map(|p| p.name.as_str())
            .unwrap_or("Project");
        let target = file.clone();
        let weak = cx.entity().downgrade();
        let on_click: ClickAction = Rc::new(move |window, cx| {
            let target = target.clone();
            let _ = weak.update(cx, |v, cx| {
                cx.emit(workspaces::Request::Activate(v.workspace_id));
                v.screen = Screen::Board;
                v.sync.selected = Some(target.project);
                v.review_conflict(target, window, cx);
            });
        });
        self.dispatch_notification(
            delivery,
            format!("conflict:{}:{}", file.project.0, file.path),
            STATUS_CONFLICT,
            ToastTone::Warning,
            format!("File conflict in {project_name}"),
            format!("{} needs review", file.path),
            Some(on_click),
            window,
            cx,
        );
    }

    /// Drops resolved conflicts from the dedup set so a future conflict on the
    /// same file notifies again.
    pub(super) fn prune_seen_conflicts(&mut self) {
        let active: HashSet<(ProjectId, String, Hash, Hash)> = self
            .sync
            .files
            .values()
            .flatten()
            .filter_map(|f| {
                f.conflict
                    .as_ref()
                    .map(|c| (f.project, f.path.clone(), f.hash, c.remote_hash))
            })
            .collect();
        self.notifications
            .seen_conflicts
            .retain(|k| active.contains(k));
    }

    /// Notifies when an Agent Chat request finishes or fails while the user is
    /// looking elsewhere.
    pub(super) fn notify_agent_result(
        &mut self,
        scope_key: Option<ProjectId>,
        succeeded: bool,
        preview: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = window.is_window_active();
        let viewing = self.is_viewing_agent(scope_key);
        let Some(delivery) = self.app_settings.notifications.resolve_delivery(
            NotificationKind::Agent,
            focused,
            viewing,
        ) else {
            return;
        };

        let scope_label = scope_key
            .and_then(|pid| self.sync.project(pid).map(|p| p.name.as_str()))
            .unwrap_or("Workspace");
        let title = if succeeded {
            format!("Agent replied ({scope_label})")
        } else {
            format!("Agent request failed ({scope_label})")
        };
        let body = truncate_preview(
            &preview.split_whitespace().collect::<Vec<_>>().join(" "),
            120,
        );
        let weak = cx.entity().downgrade();
        let on_click: ClickAction = Rc::new(move |_window, cx| {
            let _ = weak.update(cx, |v, cx| {
                cx.emit(workspaces::Request::Activate(v.workspace_id));
                v.screen = Screen::Board;
                if let Some(pid) = scope_key {
                    v.sync.selected = Some(pid);
                }
                v.panes.detail = Some(panes::Detail::AgentChat);
                v.panes.active = panes::Pane::L2;
                cx.notify();
            });
        });
        self.dispatch_notification(
            delivery,
            format!("agent:{scope_key:?}"),
            ICON_SPARKLES,
            if succeeded {
                ToastTone::Info
            } else {
                ToastTone::Error
            },
            title,
            body,
            Some(on_click),
            window,
            cx,
        );
    }

    /// Notifies once per newly discovered app release.
    pub(super) fn notify_update_available(
        &mut self,
        version: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.notifications.notified_update.as_deref() == Some(version) {
            return;
        }
        self.notifications.notified_update = Some(version.to_owned());

        let focused = window.is_window_active();
        let viewing = self.is_viewing_updates();
        let Some(delivery) = self.app_settings.notifications.resolve_delivery(
            NotificationKind::Updates,
            focused,
            viewing,
        ) else {
            return;
        };

        let weak = cx.entity().downgrade();
        let on_click: ClickAction = Rc::new(move |window, cx| {
            let _ = weak.update(cx, |v, cx| {
                v.open_settings_category(settings::SettingsCategory::Updates, window, cx);
            });
        });
        self.dispatch_notification(
            delivery,
            format!("update:{version}"),
            ICON_DOWNLOAD,
            ToastTone::Info,
            format!("Duplex v{version} available"),
            "Open Settings to install the update.".into(),
            Some(on_click),
            window,
            cx,
        );
    }

    /// In-app toast when an on-demand attachment download finishes or fails.
    pub(super) fn notify_transfer_result(
        &mut self,
        filename: &str,
        succeeded: bool,
        error: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(delivery) = self.app_settings.notifications.resolve_delivery(
            NotificationKind::Transfers,
            window.is_window_active(),
            false,
        ) else {
            return;
        };

        let (glyph, tone, title, message) = if succeeded {
            (
                ICON_CHECK,
                ToastTone::Success,
                "Download complete".to_owned(),
                filename.to_owned(),
            )
        } else {
            (
                STATUS_CONFLICT,
                ToastTone::Error,
                format!("Download failed: {filename}"),
                error.unwrap_or("Transfer interrupted").to_owned(),
            )
        };
        self.dispatch_notification(
            delivery,
            format!("transfer:{filename}"),
            glyph,
            tone,
            title,
            message,
            None,
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn resolve_delivery_respects_global_and_individual_toggles() {
        let mut s = NotificationSettings::default();

        // Focused & viewing target: suppressed for non-transfer types.
        assert_eq!(s.resolve_delivery(NotificationKind::Chat, true, true), None);
        // Focused & elsewhere: in-app toast.
        assert_eq!(
            s.resolve_delivery(NotificationKind::Chat, true, false),
            Some(Delivery::InApp)
        );
        // Unfocused: OS system notification.
        assert_eq!(
            s.resolve_delivery(NotificationKind::Chat, false, true),
            Some(Delivery::System)
        );

        // Transfers are always in-app only.
        assert_eq!(
            s.resolve_delivery(NotificationKind::Transfers, false, false),
            Some(Delivery::InApp)
        );

        // System-only mode: OS notification even when focused on another screen,
        // and transfers are suppressed because in-app is off.
        s.in_app = false;
        s.system = true;
        assert_eq!(
            s.resolve_delivery(NotificationKind::Chat, true, false),
            Some(Delivery::System)
        );
        assert_eq!(s.resolve_delivery(NotificationKind::Chat, true, true), None);
        assert_eq!(
            s.resolve_delivery(NotificationKind::Transfers, true, false),
            None
        );

        // In-app-only mode: falls back to in-app when unfocused.
        s.in_app = true;
        s.system = false;
        assert_eq!(
            s.resolve_delivery(NotificationKind::Chat, false, false),
            Some(Delivery::InApp)
        );

        // Off mode suppresses everything.
        s.turn_off();
        assert!(s.is_off());
        assert_eq!(
            s.resolve_delivery(NotificationKind::Replies, false, false),
            None
        );

        // Individual category toggle suppresses only that category.
        let mut s = NotificationSettings::default();
        s.toggle(NotificationKind::Agent);
        assert!(!s.is_enabled(NotificationKind::Agent));
        assert_eq!(
            s.resolve_delivery(NotificationKind::Agent, false, false),
            None
        );
        assert_eq!(
            s.resolve_delivery(NotificationKind::Chat, false, false),
            Some(Delivery::System)
        );
    }

    #[::core::prelude::v1::test]
    fn notification_settings_json_round_trip() {
        let mut s = NotificationSettings::default();
        s.system = false;
        s.chat = false;
        s.updates = false;

        let json = s.to_json();
        assert_eq!(NotificationSettings::from_json(Some(&json)), s);
        assert_eq!(
            NotificationSettings::from_json(None),
            NotificationSettings::default()
        );
    }

    #[::core::prelude::v1::test]
    fn message_preview_handles_text_and_media() {
        let base = IncomingMessage {
            seq: 1,
            channel: ChannelId(Uuid::nil()),
            author: PeerId(Uuid::nil()),
            body: "  hello\n   world  ".into(),
            reply_to_author: None,
            attachment_count: 0,
            image_count: 0,
        };
        assert_eq!(message_preview(&base), "hello world");

        let img = IncomingMessage {
            body: String::new(),
            image_count: 1,
            ..base.clone()
        };
        assert_eq!(message_preview(&img), "Sent an image");

        let files = IncomingMessage {
            body: String::new(),
            attachment_count: 2,
            ..base
        };
        assert_eq!(message_preview(&files), "Sent 2 attachments");
    }
}
