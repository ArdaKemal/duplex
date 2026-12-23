//! Workspace navigation: the board, workspace channels and projects, and who is online.

use super::*;
use crate::board::project_menu;
use crate::design::*;
use gpui_component::menu::{ContextMenuExt, PopupMenu};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarActive {
    Board,
    Users,
    Settings,
    Project(ProjectId),
    Channel(ChannelId),
}

impl View {
    fn sidebar_active(&self) -> SidebarActive {
        if self.screen == Screen::Settings {
            return SidebarActive::Settings;
        }
        if self.screen == Screen::Users {
            return SidebarActive::Users;
        }
        if self.screen == Screen::Chat {
            return SidebarActive::Channel(self.target());
        }
        if self.panes.active == panes::Pane::L2
            && self.panes.detail == Some(panes::Detail::Chat)
        {
            let target = self.target();
            if let Some(ch) = self.channels.iter().find(|c| c.id == target)
                && let Some(pid) = ch.project
                && ch.is_default
            {
                return SidebarActive::Project(pid);
            }
            return SidebarActive::Channel(target);
        }
        if self.panes.active == panes::Pane::L0 {
            return SidebarActive::Board;
        }
        if let Some(pid) = self.sync.selected {
            return SidebarActive::Project(pid);
        }
        SidebarActive::Board
    }

    pub(super) fn sidebar(&self, cx: &Context<Self>) -> Div {
        let active_item = self.sidebar_active();
        // Projects appear in the same order here and on the board.
        let order: HashMap<ProjectId, usize> = self
            .sync
            .projects
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();
        let mut channels: Vec<(Option<usize>, &Channel)> = self
            .channels
            .iter()
            .map(|c| {
                let place = c
                    .project
                    .map(|p| order.get(&p).copied().unwrap_or(usize::MAX));
                (place, c)
            })
            .collect();
        channels.sort_by_key(|(place, _)| *place);
        let split = channels.partition_point(|(place, _)| place.is_none());
        let (workspace, projects) = channels.split_at(split);

        let add = |id, label, kind| {
            icon_button_small(id, ICON_PLUS, label, Paint::quiet())
                .on_click(cx.listener(move |v, _, w, cx| v.run(Command::Open(kind), w, cx)))
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(metric::SIDEBAR))
            .ml(px(panes::TRAY_INSET))
            .mt(px(panes::TRAY_INSET))
            .mb(px(panes::TRAY_INSET))
            .rounded(radius::PANE)
            .border_1()
            .border_color(border::default())
            .bg(surface::sidebar())
            .child(
                div()
                    .id("workspace-root-header")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .h(px(metric::TOOLBAR))
                    .px_4()
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, w, cx| v.run(Command::ShowBoard, w, cx)))
                    .child(logo())
                    .child(
                        div()
                            .type_style(Type::Workspace)
                            .text_color(text::primary())
                            .child("Duplex"),
                    ),
            )
            .child(
                div()
                    .id("sidebar")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(10.))
                    .pt_2()
                    .pb_3()
                    .child(section_label(
                        "Workspace",
                        add("add-channel", "New channel", Kind::Channel),
                    ))
                    .child({
                        let active = active_item == SidebarActive::Board;
                        nav_item("nav-board", active)
                            .on_click(cx.listener(|v, _, w, cx| v.run(Command::ShowBoard, w, cx)))
                            .child(nav_icon(ICON_BOARD, active))
                            .child("Board")
                    })
                    .child({
                        let active = active_item == SidebarActive::Users;
                        let pending = self.changes.pending_request_count()
                            + self.changes.pending_link_request_count();
                        nav_item("nav-users", active)
                            .debug_selector(|| "nav-users".into())
                            .on_click(cx.listener(|v, _, w, cx| v.run(Command::ShowUsers, w, cx)))
                            .child(nav_icon(ICON_MEMBERS, active))
                            .child(div().flex_1().child("Users"))
                            .when(pending > 0, |row| {
                                row.child(
                                    div()
                                        .type_style(Type::Status)
                                        .text_color(accent::base())
                                        .child(pending.to_string()),
                                )
                            })
                    })
                    .children(
                        workspace
                            .iter()
                            .map(|(_, c)| self.channel_row(c, active_item, cx)),
                    )
                    .child(
                        section_label("Projects", add("add-project", "New project", Kind::Project))
                            .mt_5(),
                    )
                    // Projects have only their default channel; any other
                    // project channel in storage is not listed.
                    .children(projects.iter().filter_map(|(place, c)| {
                        let project = place.and_then(|i| self.sync.projects.get(i))?;
                        Some(self.project_row(project, c, active_item, cx))
                    })),
            )
            .children(self.voice_bar(cx))
            .child(self.presence_footer(cx))
    }

    fn channel_row(
        &self,
        channel: &Channel,
        active_item: SidebarActive,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = channel.id;
        let active = active_item == SidebarActive::Channel(id);
        let editing = match &self.board_ui.editing_channel {
            Some((cid, input, _)) if *cid == id => Some(input.clone()),
            _ => None,
        };
        // The rename field replaces the row instead of sitting inside the
        // clickable control, whose press handling would fight the input.
        if let Some(input) = editing {
            return div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(metric::ROW))
                .pl(px(10.))
                .pr(px(8.))
                .gap(px(10.))
                .rounded(radius::NAV)
                .type_style(Type::Nav)
                .when(active, |row| row.bg(accent::selected()))
                .child(nav_icon(ICON_HASH, active))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .mx(px(-5.))
                        .rounded(radius::CONTROL)
                        .bg(surface::canvas())
                        .child(Input::new(&input).appearance(false).type_style(Type::Nav)),
                )
                .into_any_element();
        }
        let view = cx.weak_entity();
        let unread = self.notifications.unread_count(id);
        let voice_count = self.voice_participant_count(id);
        let row = nav_item(("channel", id.0.as_u128() as u64), active)
            .on_click(cx.listener(move |v, _, w, cx| v.run(Command::Select(id), w, cx)))
            .child(nav_icon(ICON_HASH, active))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(channel.name.clone()),
            )
            .when(voice_count > 0, |row| row.child(voice_indicator(voice_count)))
            .when(unread > 0, |row| row.child(unread_indicator(unread)));
        // The workspace default keeps the name peers identify it by.
        if channel.is_default {
            row.into_any_element()
        } else {
            row.context_menu(move |menu, _, _| channel_menu(menu, id, &view))
                .into_any_element()
        }
    }

    fn project_row(
        &self,
        project: &Project,
        channel: &Channel,
        active_item: SidebarActive,
        cx: &Context<Self>,
    ) -> AnyElement {
        let project_id = project.id;
        let view = cx.weak_entity();
        let key = project_id.0.as_u128() as u64;
        let active = active_item == SidebarActive::Project(project_id);
        let identity = project_identity(&project.name);
        // Unread messages take the trailing slot over presence, so the
        // "who is working here" avatars give way to the count.
        let unread = self.notifications.unread_count(channel.id);
        let voice_count = self.voice_participant_count(channel.id);
        let others: Vec<Member> = if unread > 0 || voice_count > 0 {
            Vec::new()
        } else {
            self.project_members(project)
                .into_iter()
                .filter(|m| m.active && m.peer != self.peer)
                .collect()
        };
        nav_item(("project", key), active)
            .on_click(cx.listener(move |v, _, w, cx| v.select_board_project(project_id, w, cx)))
            .child(icon(identity.icon).color(mix(identity.color, text::muted(), 0.4)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(channel.name.clone()),
            )
            .when(voice_count > 0, |row| row.child(voice_indicator(voice_count)))
            .when(unread > 0, |row| row.child(unread_indicator(unread)))
            .when(!others.is_empty(), |row| {
                row.child(avatar_stack(
                    ("project-peers", key),
                    others,
                    self.peer,
                    2,
                    metric::AVATAR_SMALL,
                    surface::sidebar(),
                ))
            })
            .context_menu(move |menu, _, _| project_menu(menu, project_id, &view))
            .into_any_element()
    }

    fn voice_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let active_call = self.voice.active_call?;
        let channel_id = active_call.channel;
        let channel_name = self
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "Voice".to_owned());

        let (own_name, own_identity) = self
            .changes
            .local_member()
            .map(|(uid, name)| (name, uid.peer_id()))
            .unwrap_or_else(|| ("You".to_owned(), self.peer));

        let mut participants: Vec<(PeerId, String, String, bool, bool, bool)> = vec![(
            own_identity,
            own_name,
            "You".to_owned(),
            self.voice.local_speaking,
            self.voice.muted,
            self.voice.deafened,
        )];
        if let Some(room) = self.voice.rooms.get(&active_call.call) {
            let mut remote: Vec<(PeerId, voice::RemoteVoicePeer)> =
                room.iter().map(|(&p, &s)| (p, s)).collect();
            remote.sort_by_key(|(p, _)| p.0);
            for (peer, state) in remote {
                let (name, display) = self.member_names(peer);
                let label = name.unwrap_or_else(|| display.clone());
                participants.push((
                    peer,
                    label,
                    display,
                    state.speaking,
                    state.muted,
                    state.deafened,
                ));
            }
        }

        const MAX_SHOWN: usize = 4;
        const VOICE_AVATAR: f32 = 24.;

        let extra = participants.len().saturating_sub(MAX_SHOWN);
        let avatars = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            // 5 px padding + 2 px speaking ring = 7 px, matching the 1 px border + 6 px
            // padding of the channel control above and the profile switcher below.
            .pl(px(5.))
            .gap(px(2.))
            .children(participants.into_iter().take(MAX_SHOWN).enumerate().map(
                |(i, (identity, label, display, speaking, muted, deafened))| {
                    let tip = if deafened {
                        format!("{display} (deafened)")
                    } else if muted {
                        format!("{display} (muted)")
                    } else {
                        display
                    };
                    let ring_color = if speaking {
                        semantic::success()
                    } else {
                        wash::none()
                    };
                    div()
                        .id(("voice-peer", i))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(VOICE_AVATAR + 4.))
                        .rounded_full()
                        .border_2()
                        .border_color(ring_color)
                        .tip_with(move || SharedString::from(tip.clone()))
                        .child(
                            profile_avatar(&label, identity, true, VOICE_AVATAR)
                                .when(muted || deafened, |d| d.opacity(0.55)),
                        )
                },
            ))
            .when(extra > 0, |row| {
                row.child(
                    div()
                        .ml(px(2.))
                        .type_style(Type::Status)
                        .text_color(text::muted())
                        .child(format!("+{extra}")),
                )
            });

        let leave_btn = icon_button_with("voice-leave", ICON_PHONE_OFF, "Leave voice", Paint::danger())
            .on_click(cx.listener(|v, _, _, cx| v.leave_voice(cx)));

        let mute_btn = icon_button_with(
            "voice-mute",
            if self.voice.muted {
                ICON_MIC_OFF
            } else {
                ICON_MIC
            },
            if self.voice.muted { "Unmute" } else { "Mute" },
            if self.voice.muted {
                Paint::tonal_danger()
            } else {
                Paint::quiet()
            },
        )
        .on_click(cx.listener(|v, _, _, cx| v.toggle_voice_mute(cx)));

        let deafen_btn = icon_button_with(
            "voice-deafen",
            if self.voice.deafened {
                ICON_HEADPHONE_OFF
            } else {
                ICON_HEADPHONES
            },
            if self.voice.deafened {
                "Undeafen"
            } else {
                "Deafen"
            },
            if self.voice.deafened {
                Paint::tonal_danger()
            } else {
                Paint::quiet()
            },
        )
        .on_click(cx.listener(|v, _, _, cx| v.toggle_voice_deafen(cx)));

        Some(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .gap_1()
                .mx(px(10.))
                .py_2()
                .border_t_1()
                .border_color(border::subtle())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            control("voice-channel", Paint::row())
                                .role(Role::Button)
                                .flex_1()
                                .min_w_0()
                                .h(px(metric::CONTROL))
                                .px(px(6.))
                                .gap_2()
                                .rounded(radius::NAV)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.run(Command::Select(channel_id), w, cx);
                                }))
                                .child(icon(ICON_HEADPHONES).color(semantic::success()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .type_style(Type::Nav)
                                        .text_color(text::primary())
                                        .child(channel_name),
                                ),
                        )
                        .child(leave_btn),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .h(px(metric::CONTROL))
                        .child(avatars)
                        .child(mute_btn)
                        .child(deafen_btn),
                ),
        )
    }

    fn presence_footer(&self, cx: &Context<Self>) -> Stateful<Div> {
        let active_item = self.sidebar_active();
        let (own_name, identity) = self
            .changes
            .local_member()
            .map(|(uid, name)| (name, uid.peer_id()))
            .unwrap_or_else(|| ("You".to_owned(), self.peer));
        div()
            .id("presence-footer")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .mx(px(10.))
            .py_2()
            .border_t_1()
            .border_color(border::subtle())
            .child(
                control("switch-workspace", Paint::row())
                    .debug_selector(|| "switch-workspace".into())
                    .role(Role::Button)
                    .aria_label("Switch workspace")
                    .tip("Switch workspace")
                    .flex_1()
                    .min_w_0()
                    .rounded(radius::NAV)
                    .gap_2()
                    .px(px(6.))
                    .h(px(44.))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.stop_typing(cx);
                        cx.emit(workspaces::Request::Browse);
                    }))
                    .child(profile_avatar(&own_name, identity, true, 32.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().truncate().type_style(Type::Button).child(own_name))
                            .child(
                                div()
                                    .truncate()
                                    .type_style(Type::Meta)
                                    .text_color(text::muted())
                                    .child(self.sync.workspace_name.clone()),
                            ),
                    )
                    .child(icon(ICON_SWITCH).small().color(text::muted())),
            )
            .child({
                let active = active_item == SidebarActive::Settings;
                let has_update = cx
                    .try_global::<crate::update::AppUpdater>()
                    .and_then(|u| u.0.read(cx).available_release())
                    .is_some();
                icon_button_with(
                    "open-settings",
                    ICON_SETTINGS,
                    if has_update {
                        "Settings (Update available)"
                    } else {
                        "Settings"
                    },
                    if active { Paint::selected() } else { Paint::quiet() },
                )
                .relative()
                .when(has_update, |btn| {
                    btn.child(
                        div()
                            .absolute()
                            .top(px(5.))
                            .right(px(5.))
                            .size(px(6.))
                            .rounded_full()
                            .bg(semantic::info()),
                    )
                })
                .debug_selector(|| "open-settings".into())
                .on_click(cx.listener(|v, _, w, cx| {
                    cx.stop_propagation();
                    if v.screen == Screen::Settings {
                        v.run(Command::ShowBoard, w, cx);
                    } else {
                        v.open_settings(false, w, cx);
                    }
                }))
            })
    }
}

/// Two offset lanes on a graphite tile.
fn logo() -> Div {
    let lane = || {
        div()
            .w(px(3.))
            .h(px(16.))
            .rounded_full()
            .bg(text::primary())
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .size(px(28.))
        .rounded(radius::BUTTON)
        .bg(surface::elevated())
        .border_1()
        .border_color(border::default())
        .child(lane().mb(px(2.)))
        .child(lane().mt(px(2.)))
}

fn nav_icon(glyph: Glyph, active: bool) -> Icon {
    icon(glyph).color(if active { accent::base() } else { text::muted() })
}

fn voice_indicator(count: usize) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .type_style(Type::Status)
        .text_color(semantic::success())
        .child(icon(ICON_HEADPHONES).sized(12.).color(semantic::success()))
        .child(count.to_string())
}

fn unread_indicator(unread: usize) -> Div {
    div()
        .type_style(Type::Status)
        .text_color(accent::base())
        .child(if unread > 99 {
            "99+".to_owned()
        } else {
            unread.to_string()
        })
}

fn channel_menu(menu: PopupMenu, channel: ChannelId, view: &WeakEntity<View>) -> PopupMenu {
    menu_frame(menu)
        .item(menu_item(ICON_EDIT, "Rename", view, move |v, w, cx| {
            v.begin_edit_channel(channel, w, cx)
        }))
        .separator()
        .item(destructive_menu_item(
            ICON_DELETE,
            "Delete channel",
            view,
            move |v, w, cx| {
                v.delete_channel(channel, w, cx)
            },
        ))
}

fn section_label(label: &'static str, action: Control) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(30.))
        .pl_2()
        .pr(px(4.))
        .type_style(Type::Label)
        .text_color(text::muted())
        .child(div().flex_1().child(label))
        .child(action)
}
