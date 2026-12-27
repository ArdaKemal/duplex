//! Users board: all workspace members (online and offline), permissions, pending join/link
//! requests, your linked devices, and invite/link QR creation.

use super::*;
use crate::design::*;
use duplex_sync::{
    DeviceInfo, MemberInfo, PeerRoute, PendingLinkRequest, Permissions, PublicKey, Role, UserId,
};
use gpui_component::{Sizable, WindowExt, menu::ContextMenuExt};
use std::collections::HashSet;

pub struct UsersUi {
    pub editing_name: Option<(Entity<InputState>, Subscription)>,
    pub code_modal: Option<CodeModal>,
    pub scroll: ScrollHandle,
    scrollbar: Entity<crate::chat::ScrollbarView>,
}

impl UsersUi {
    pub fn new(cx: &mut App) -> Self {
        let scroll = ScrollHandle::new();
        Self {
            editing_name: None,
            code_modal: None,
            scrollbar: cx
                .new(|_| crate::chat::ScrollbarView::new(scroll.clone(), "users-scrollbar")),
            scroll,
        }
    }
}

pub struct CodeModal {
    pub title: &'static str,
    pub code: String,
    pub link: String,
    pub qr_width: usize,
    pub qr_modules: Vec<bool>,
    pub copied: Option<&'static str>,
}

/// The account a device peer belongs to, seen from the device `me`. Falls back to the device
/// itself when governance does not know it.
pub(super) fn identity(changes: &duplex_sync::Changes, me: PeerId, peer: PeerId) -> PeerId {
    let summary = if peer == me {
        changes.local_member()
    } else {
        None
    };
    summary
        .or_else(|| changes.member_summary(peer))
        .map_or(peer, |(uid, _)| uid.peer_id())
}

/// Another device's real name, and the one to show: your own devices read as "You".
fn names(
    changes: &duplex_sync::Changes,
    me: PeerId,
    peer: PeerId,
) -> (Option<String>, String) {
    match changes.member_summary(peer) {
        Some((uid, name)) => {
            let display = if changes.local_user_id() == Some(uid) {
                "You".to_owned()
            } else {
                name.clone()
            };
            (Some(name), display)
        }
        None => (None, peer_name(peer, me)),
    }
}

/// The name to show for a device, seen from the device `me`.
pub(super) fn display_name(changes: &duplex_sync::Changes, me: PeerId, peer: PeerId) -> String {
    if peer == me {
        return "You".to_owned();
    }
    names(changes, me, peer).1
}

impl View {
    /// The member's real display name for a device peer, including for this
    /// device's own user (unlike [`member_display_name`], which says "You").
    /// `None` when governance does not know the peer as an active member.
    pub(super) fn member_name(&self, peer: PeerId) -> Option<String> {
        if peer == self.peer
            && let Some((_, name)) = self.changes.local_member()
        {
            return Some(name);
        }
        self.changes.member_summary(peer).map(|(_, name)| name)
    }

    /// The account a device peer belongs to, which its bot and color are generated from.
    /// Falls back to the device itself when governance does not know it.
    pub(super) fn member_identity(&self, peer: PeerId) -> PeerId {
        identity(&self.changes, self.peer, peer)
    }

    /// A device peer as a [`Member`], with its account identity and real name resolved in one
    /// governance lookup.
    pub(super) fn member(&self, peer: PeerId, active: bool) -> Member {
        let summary = if peer == self.peer {
            self.changes.local_member()
        } else {
            None
        };
        match summary.or_else(|| self.changes.member_summary(peer)) {
            Some((uid, name)) => Member::new(peer, uid.peer_id(), active, Some(name)),
            None => Member::new(peer, peer, active, None),
        }
    }

    pub(super) fn member_display_name(&self, peer: PeerId) -> String {
        display_name(&self.changes, self.peer, peer)
    }

    /// The real display name (for avatars) and the label to show (own user
    /// reads as "You"), resolved in one governance lookup. Render paths
    /// resolve names per row; this must never clone the whole state.
    pub(super) fn member_names(&self, peer: PeerId) -> (Option<String>, String) {
        if peer == self.peer {
            return (self.member_name(peer), "You".to_owned());
        }
        names(&self.changes, self.peer, peer)
    }

    /// Runs a governance action (which writes to SQLite) with the other
    /// database jobs in the background instead of in the click handler.
    fn run_governance<F>(&mut self, window: &mut Window, cx: &mut Context<Self>, work: F)
    where
        F: FnOnce(duplex_sync::Changes) -> anyhow::Result<()> + Send + 'static,
    {
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |_| work(changes),
            |this, result, _, cx| {
                if let Err(e) = result {
                    this.error = Some(e.to_string());
                }
                cx.notify();
            },
        );
    }

    pub(super) fn users_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let local_pk = self.changes.local_public_key();
        let local_uid = self.changes.local_user_id();
        let online_set: HashSet<PeerId> = self.changes.online_peers().into_iter().collect();
        let pending = self.changes.pending_requests();
        let pending_links = self.changes.pending_link_requests();

        // Snapshot only what this view shows, under one lock, instead of
        // cloning the whole governance state per render.
        let (members, online_count, own_devices, can_accept, is_owner, invites) =
            self.changes
                .with_workspace_state(|ws| {
                    let Some(me) = local_pk else {
                        return (Vec::new(), 0, Vec::new(), false, false, Vec::new());
                    };
                    // Resolve online once per member: the sort compares
                    // pairs many times, and each check hashes device keys.
                    let mut list: Vec<(bool, MemberInfo)> = ws
                        .active_members()
                        .into_iter()
                        .map(|m| {
                            let online = local_uid == Some(m.user_id)
                                || m.devices.values().any(|d| {
                                    d.active && online_set.contains(&d.public_key.peer_id())
                                });
                            (online, m.clone())
                        })
                        .collect();
                    let online_count = list.iter().filter(|(online, _)| *online).count();
                    list.sort_by(|(a_online, a), (b_online, b)| {
                        let rank = |role: Role| match role {
                            Role::Owner => 0u8,
                            Role::Member => 1,
                            Role::Replicant => 2,
                        };
                        rank(a.role)
                            .cmp(&rank(b.role))
                            .then_with(|| b_online.cmp(a_online))
                            .then_with(|| {
                                a.display_name
                                    .to_lowercase()
                                    .cmp(&b.display_name.to_lowercase())
                            })
                    });
                    let members: Vec<MemberInfo> =
                        list.into_iter().map(|(_, m)| m).collect();
                    let own_devices: Vec<DeviceInfo> = local_uid
                        .and_then(|uid| ws.member(&uid))
                        .map(|m| m.active_devices().into_iter().cloned().collect())
                        .unwrap_or_default();
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    let active_invites: Vec<_> =
                        ws.active_invites(now).into_iter().cloned().collect();
                    (
                        members,
                        online_count,
                        own_devices,
                        ws.can_accept_device(&me),
                        ws.is_owner_device(&me),
                        active_invites,
                    )
                })
                .unwrap_or_else(|| (Vec::new(), 0, Vec::new(), false, false, Vec::new()));

        let total_count = members.len();
        let summary = match total_count {
            0 => "No members".to_owned(),
            1 => "1 member · 1 online".to_owned(),
            n => format!("{n} members · {online_count} online"),
        };

        let is_origin = local_uid
            .zip(local_pk)
            .is_some_and(|(uid, pk)| pk == uid.0);
        let can_leave = local_uid.is_some() && (!is_owner || !is_origin);

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .rounded(radius::PANE_INNER)
            .bg(surface::workspace())
            .child(self.users_toolbar(summary, can_accept, can_leave, window, cx))
            .children(self.error_bar(cx))
            .child(crate::chat::scroll_frame(
                div()
                    .id("users-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.users_ui.scroll)
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(800.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_6()
                            .when(!pending_links.is_empty(), |col| {
                                col.child(self.pending_links_section(&pending_links, cx))
                            })
                            .when(can_accept && !pending.is_empty(), |col| {
                                col.child(self.pending_section(&pending, cx))
                            })
                            .child(self.members_section(
                                &members,
                                local_uid,
                                &online_set,
                                is_owner,
                                cx,
                            ))
                            .when(!own_devices.is_empty(), |col| {
                                col.child(self.devices_section(
                                    &own_devices,
                                    local_uid,
                                    local_pk,
                                    &online_set,
                                    cx,
                                ))
                            })
                            .when(can_accept && !invites.is_empty(), |col| {
                                col.child(self.invites_section(&invites, cx))
                            }),
                    ),
                self.users_ui.scrollbar.clone(),
            ))
    }

    fn confirm_leave_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        confirm_alert(
            window,
            cx,
            "Leave workspace?",
            None,
            "Leave",
            true,
            |v, w, cx| v.run_governance(w, cx, |changes| changes.leave_workspace()),
        );
    }

    fn users_toolbar(
        &self,
        summary: String,
        can_accept: bool,
        can_leave: bool,
        _window: &mut Window,
        cx: &Context<Self>,
    ) -> Div {
        toolbar(surface::pane_l0_bar_active())
            .rounded_tl(radius::PANE_INNER)
            .rounded_tr(radius::PANE_INNER)
            .gap_3()
            .child(symbol_tile(ICON_MEMBERS, accent::base(), 32.))
            .child(
                div()
                    .type_style(Type::Section)
                    .text_color(text::primary())
                    .child("Users"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .truncate()
                    .child(summary),
            )
            .when(can_leave, |bar| {
                bar.child(
                    button("leave-workspace", Paint::danger())
                        .on_click(cx.listener(|v, _, w, cx| v.confirm_leave_workspace(w, cx)))
                        .child(icon(ICON_CLOSE).small())
                        .child("Leave"),
                )
            })
            .child(
                button("join-workspace", Paint::secondary())
                    .tip("Join a workspace or link this device to an existing account")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(workspaces::Request::OpenJoin)))
                    .child(icon(ICON_LINK).small())
                    .child("Join"),
            )
            .when(can_accept, |bar| {
                bar.child(
                    button("create-invite", Paint::primary())
                        .on_click(cx.listener(|v, _, w, cx| v.create_and_open_invite(w, cx)))
                        .child(icon(ICON_USER_PLUS).small())
                        .child("Invite"),
                )
            })
    }

    fn pending_links_section(&self, pending: &[PendingLinkRequest], cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(24.))
                    .type_style(Type::Label)
                    .text_color(semantic::info())
                    .child(format!("Device link requests ({})", pending.len())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::pane_l2_active())
                    .border_1()
                    .border_color(border::subtle())
                    .children(pending.iter().enumerate().map(|(i, req)| {
                        let dev = req.device;
                        let key = dev.peer_id().0.as_u128() as u64;
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(44.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::subtle()))
                            .child(icon(ICON_QR).color(semantic::info()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .type_style(Type::Project)
                                            .text_color(text::primary())
                                            .truncate()
                                            .child(req.device_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(text::muted())
                                            .child(dev.short_id()),
                                    ),
                            )
                            .child(
                                small_button(("approve-link", key), Paint::tonal())
                                    .on_click(cx.listener(move |v, _, window, cx| {
                                        v.run_governance(window, cx, move |changes| {
                                            changes.approve_device_link(dev)
                                        });
                                    }))
                                    .child(icon(ICON_CHECK).small())
                                    .child("Approve"),
                            )
                            .child(
                                small_button(("decline-link", key), Paint::danger())
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.decline_device_link(dev) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(ICON_CLOSE).small())
                                    .child("Decline"),
                            )
                    })),
            )
    }

    fn pending_section(
        &self,
        pending: &[duplex_sync::PendingJoinRequest],
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(24.))
                    .type_style(Type::Label)
                    .text_color(semantic::warning())
                    .child(format!("Pending requests ({})", pending.len())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::pane_l2_active())
                    .border_1()
                    .border_color(border::subtle())
                    .children(pending.iter().enumerate().map(|(i, req)| {
                        let pk = req.pubkey;
                        let key = pk.peer_id().0.as_u128() as u64;
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(44.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::subtle()))
                            .child(bot_avatar(pk.peer_id(), true, metric::AVATAR))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .type_style(Type::Project)
                                            .text_color(text::primary())
                                            .truncate()
                                            .child(req.display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(text::muted())
                                            .child(if req.replicant {
                                                format!("Replicant · {}", pk.short_id())
                                            } else {
                                                pk.short_id()
                                            }),
                                    ),
                            )
                            .child(
                                small_button(("accept-req", key), Paint::tonal())
                                    .on_click(cx.listener(move |v, _, window, cx| {
                                        v.run_governance(window, cx, move |changes| {
                                            changes.accept_join_request(pk)
                                        });
                                    }))
                                    .child(icon(ICON_CHECK).small())
                                    .child("Accept"),
                            )
                            .child(
                                small_button(("decline-req", key), Paint::danger())
                                    .on_click(cx.listener(move |v, _, window, cx| {
                                        v.run_governance(window, cx, move |changes| {
                                            changes.decline_join_request(pk)
                                        });
                                    }))
                                    .child(icon(ICON_CLOSE).small())
                                    .child("Decline"),
                            )
                    })),
            )
    }

    fn members_section(
        &self,
        members: &[MemberInfo],
        local_uid: Option<UserId>,
        online_set: &HashSet<PeerId>,
        is_owner: bool,
        cx: &Context<Self>,
    ) -> Div {
        directory_section("Members", div()).children(
            members
                .iter()
                .enumerate()
                .map(|(i, member)| self.member_row(i, member, local_uid, online_set, is_owner, cx)),
        )
    }

    fn member_row(
        &self,
        index: usize,
        member: &MemberInfo,
        local_uid: Option<UserId>,
        online_set: &HashSet<PeerId>,
        local_is_owner: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let uid = member.user_id;
        let is_self = local_uid == Some(uid);
        let devices = member.devices.values().filter(|d| d.active);
        let online = is_self
            || devices
                .clone()
                .any(|d| online_set.contains(&d.public_key.peer_id()));
        let key = uid.peer_id().0.as_u128() as u64;
        let group = SharedString::from(format!("member-row-{key}"));
        let name_cell = if is_self && self.users_ui.editing_name.is_some() {
            let (input, _) = self.users_ui.editing_name.as_ref().unwrap();
            line()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .w(px(180.))
                        .child(Input::new(input).small().rounded(radius::CONTROL)),
                )
                .child(
                    small_button("save-display-name", Paint::tonal())
                        .on_click(cx.listener(|v, _, w, cx| v.commit_display_name(w, cx)))
                        .child("Save"),
                )
                .child(
                    icon_button_small("cancel-display-name", ICON_CLOSE, "Cancel", Paint::quiet())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.users_ui.editing_name = None;
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            let route = if online && !is_self {
                route_label(
                    devices
                        .clone()
                        .filter_map(|device| self.changes.peer_route(device.public_key.peer_id())),
                )
            } else {
                None
            };
            let device_count = match devices.count() {
                1 => "1 device".to_owned(),
                n => format!("{n} devices"),
            };
            directory_identity(
                line()
                    .min_w_0()
                    .gap(px(6.))
                    .child(directory_name(member.display_name.clone()))
                    .when(is_self, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .type_style(Type::Meta)
                                .text_color(text::muted())
                                .child("You"),
                        )
                        .child(
                            icon_button_small("edit-own-name", ICON_EDIT, "Rename", Paint::quiet())
                                .debug_selector(|| "edit-own-name".into())
                                .revealed_by(group.clone())
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.begin_edit_display_name(w, cx)),
                                ),
                        )
                    }),
                online,
                route,
                device_count,
            )
            .into_any_element()
        };

        let role_cell = if member.role == Role::Owner {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .justify_end()
                .type_style(Type::Label)
                .text_color(accent::base())
                .child(icon(ICON_SHIELD).small().color(accent::base()))
                .child("Owner")
                .into_any_element()
        } else if member.role == Role::Replicant {
            line()
                .flex_none()
                .justify_end()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .type_style(Type::Label)
                        .text_color(text::secondary())
                        .child(icon(ICON_REFRESH).small().color(text::secondary()))
                        .child("Replicant"),
                )
                .when(local_is_owner, |d| {
                    d.child(
                        icon_button_small(
                            ("remove-member", key),
                            ICON_CLOSE,
                            "Remove replicant",
                            Paint::danger(),
                        )
                        .revealed_by(group.clone())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Err(e) = v.changes.remove_member(uid) {
                                v.error = Some(e.to_string());
                            }
                            cx.notify();
                        })),
                    )
                })
                .into_any_element()
        } else if local_is_owner {
            let can_accept = member.permissions.accept_users;
            line()
                .flex_none()
                .justify_end()
                .child(
                    small_button(("perm-accept", key), Paint::ghost())
                        .selected(can_accept, Paint::selected())
                        .tip("Allow this user to create invites and accept join requests")
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let next = Permissions {
                                accept_users: !can_accept,
                            };
                            if let Err(e) = v.changes.set_member_permissions(uid, next) {
                                v.error = Some(e.to_string());
                            }
                            cx.notify();
                        }))
                        .child(icon(ICON_SHIELD).small().color(if can_accept {
                            accent::base()
                        } else {
                            text::muted()
                        }))
                        .child("Accept users"),
                )
                .child(
                    icon_button_small(
                        ("remove-member", key),
                        ICON_CLOSE,
                        "Remove member",
                        Paint::danger(),
                    )
                    .revealed_by(group.clone())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Err(e) = v.changes.remove_member(uid) {
                            v.error = Some(e.to_string());
                        }
                        cx.notify();
                    })),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_end()
                .gap(px(6.))
                .type_style(Type::Label)
                .text_color(if member.permissions.accept_users {
                    text::secondary()
                } else {
                    text::muted()
                })
                .when(member.permissions.accept_users, |d| {
                    d.child(icon(ICON_SHIELD).small().color(text::secondary()))
                })
                .child(if member.permissions.accept_users {
                    "Accept users"
                } else {
                    "Member"
                })
                .into_any_element()
        };

        let name = member.display_name.clone();
        let is_replicant = member.role == Role::Replicant;
        let can_manage = local_is_owner && member.role != Role::Owner;
        let can_accept = member.permissions.accept_users;
        let view = cx.weak_entity();
        directory_row(index)
            .id(("member-row", key))
            .group(group)
            .debug_selector(|| format!("member-row-{index}"))
            .child(
                bot_avatar(uid.peer_id(), online, 36.)
                    .id(("member-avatar", key))
                    .tip_with(move || format!("{name} · Member ID {}", uid.short_id()).into()),
            )
            .child(name_cell)
            .child(role_cell)
            .context_menu(move |menu, _, _| {
                let mut menu = menu_frame(menu);
                if is_self {
                    menu = menu.item(menu_item(ICON_EDIT, "Rename", &view, |v, w, cx| {
                        v.begin_edit_display_name(w, cx);
                    }));
                }
                if can_manage && !is_replicant {
                    let label = if can_accept {
                        "Revoke accept users"
                    } else {
                        "Allow accept users"
                    };
                    menu = menu.item(menu_item(ICON_SHIELD, label, &view, move |v, _, cx| {
                        let next = Permissions {
                            accept_users: !can_accept,
                        };
                        if let Err(e) = v.changes.set_member_permissions(uid, next) {
                            v.error = Some(e.to_string());
                        }
                        cx.notify();
                    }));
                }
                menu = menu.item(menu_item(
                    ICON_COPY,
                    "Copy member ID",
                    &view,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(uid.short_id()));
                    },
                ));
                if can_manage {
                    let remove_label = if is_replicant {
                        "Remove replicant"
                    } else {
                        "Remove member"
                    };
                    menu = menu.separator().item(destructive_menu_item(
                        ICON_DELETE,
                        remove_label,
                        &view,
                        move |v, _, cx| {
                            if let Err(e) = v.changes.remove_member(uid) {
                                v.error = Some(e.to_string());
                            }
                            cx.notify();
                        },
                    ));
                }
                menu
            })
    }

    fn devices_section(
        &self,
        devices: &[DeviceInfo],
        local_uid: Option<UserId>,
        local_pk: Option<PublicKey>,
        online_set: &HashSet<PeerId>,
        cx: &Context<Self>,
    ) -> Div {
        let is_origin = local_uid
            .zip(local_pk)
            .is_some_and(|(uid, pk)| pk == uid.0);
        let can_revoke = is_origin && devices.len() > 1;
        let link = small_button("link-new-device", Paint::secondary())
            .debug_selector(|| "link-new-device".into())
            .on_click(cx.listener(|v, _, w, cx| v.create_and_open_device_link(w, cx)))
            .child(icon(ICON_QR).small())
            .child("Link device");

        directory_section("Your devices", link).children(devices.iter().enumerate().map(
            |(i, dev)| {
                let pk = dev.public_key;
                let is_this = local_pk == Some(pk);
                let online = is_this || online_set.contains(&pk.peer_id());
                let key = pk.peer_id().0.as_u128() as u64;
                let group = SharedString::from(format!("device-row-{key}"));
                let name = dev.name.clone();
                let linked = jiff::Timestamp::from_second(dev.linked_at)
                    .ok()
                    .map(|date| {
                        date.to_zoned_datetime(jiff::tz::TimeZone::system())
                            .strftime("Linked %b %-d, %Y")
                            .to_string()
                    })
                    .unwrap_or_else(|| pk.short_id());
                let view = cx.weak_entity();
                directory_row(i)
                    .id(("device-row", key))
                    .debug_selector(|| format!("device-row-{i}"))
                    .group(group.clone())
                    .child(
                        symbol_tile(ICON_MONITOR, text::secondary(), 36.)
                            .id(("device-icon", key))
                            .tip_with(move || {
                                format!("{name} · Device ID {}", pk.short_id()).into()
                            }),
                    )
                    .child(directory_identity(
                        line().min_w_0().child(directory_name(dev.name.clone())),
                        online,
                        route_label(self.changes.peer_route(pk.peer_id()).into_iter()),
                        linked,
                    ))
                    .when(is_this, |row| {
                        row.child(
                            line()
                                .flex_none()
                                .gap(px(6.))
                                .type_style(Type::Label)
                                .text_color(text::secondary())
                                .child(icon(ICON_CHECK).small())
                                .child("This device"),
                        )
                    })
                    .when(can_revoke && !is_this, |row| {
                        row.when_some(local_uid, |row, uid| {
                            row.child(
                                small_button(("revoke-dev", key), Paint::danger())
                                    .revealed_by(group)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.revoke_device(uid, pk) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    }))
                                    .child("Revoke"),
                            )
                        })
                    })
                    .context_menu(move |menu, _, _| {
                        let mut menu = menu_frame(menu).item(menu_item(
                            ICON_COPY,
                            "Copy device ID",
                            &view,
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(pk.short_id()));
                            },
                        ));
                        if can_revoke
                            && !is_this
                            && let Some(uid) = local_uid
                        {
                            menu = menu.separator().item(destructive_menu_item(
                                ICON_DELETE,
                                "Revoke device",
                                &view,
                                move |v, _, cx| {
                                    if let Err(e) = v.changes.revoke_device(uid, pk) {
                                        v.error = Some(e.to_string());
                                    }
                                    cx.notify();
                                },
                            ));
                        }
                        menu
                    })
            },
        ))
    }

    fn invites_section(&self, invites: &[duplex_sync::InviteRecord], cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(24.))
                    .type_style(Type::Label)
                    .text_color(text::muted())
                    .child("Active invites"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::pane_l2_active())
                    .border_1()
                    .border_color(border::subtle())
                    .children(invites.iter().enumerate().map(|(i, inv)| {
                        let id = inv.invite_id;
                        let key = u64::from_be_bytes([
                            id[0], id[1], id[2], id[3], id[4], id[5], id[6], id[7],
                        ]);
                        let short = format!("{:02x}{:02x}{:02x}{:02x}", id[0], id[1], id[2], id[3]);
                        let group = SharedString::from(format!("invite-row-{key}"));
                        let uses_label = match inv.max_uses {
                            Some(max) => format!("{}/{max} used", inv.uses),
                            None => format!("{} used", inv.uses),
                        };
                        let view = cx.weak_entity();
                        div()
                            .id(("invite-row", key))
                            .group(group.clone())
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(36.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::subtle()))
                            .child(icon(ICON_QR).small().color(text::muted()))
                            .child(
                                div()
                                    .flex_1()
                                    .type_style(Type::Meta)
                                    .text_color(text::secondary())
                                    .child(format!("Invite #{short}")),
                            )
                            .child(
                                div()
                                    .type_style(Type::Meta)
                                    .text_color(text::muted())
                                    .child(uses_label),
                            )
                            .child(
                                small_button(("revoke-inv", key), Paint::danger())
                                    .revealed_by(group)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.revoke_invite(id) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    }))
                                    .child("Revoke"),
                            )
                            .context_menu(move |menu, _, _| {
                                menu_frame(menu).item(destructive_menu_item(
                                    ICON_DELETE,
                                    "Revoke invite",
                                    &view,
                                    move |v, _, cx| {
                                        if let Err(e) = v.changes.revoke_invite(id) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    },
                                ))
                            })
                    })),
            )
    }

    fn begin_edit_display_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .changes
            .local_member()
            .map(|(_, name)| name)
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Display name");
            s.set_value(current, window, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.commit_display_name(window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.users_ui.editing_name = Some((input, sub));
        cx.notify();
    }

    fn commit_display_name(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = self.users_ui.editing_name.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if !name.is_empty()
            && let Err(e) = self.changes.set_display_name(name)
        {
            self.error = Some(e.to_string());
        }
        cx.notify();
    }

    pub(super) fn create_and_open_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.relay_url().is_empty() {
            self.error = Some("Set a relay address (host:port) first to create an invite".into());
            self.open_settings(true, window, cx);
            return;
        }
        let invite = match self.changes.create_invite(Some(7 * 86_400), None) {
            Ok(inv) => inv,
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        match (invite.to_code(), invite.to_link(), invite.to_qr_matrix()) {
            (Ok(code), Ok(link), Ok((qr_width, qr_modules))) => {
                self.error = None;
                self.open_code_modal(
                    CodeModal {
                        title: "Invite to workspace",
                        code,
                        link,
                        qr_width,
                        qr_modules,
                        copied: None,
                    },
                    window,
                    cx,
                );
            }
            _ => {
                self.error = Some("Failed to encode invite".into());
                cx.notify();
            }
        }
    }

    pub(super) fn create_and_open_device_link(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.changes.relay_url().is_empty() {
            self.error = Some("Set a relay address (host:port) first to link a device".into());
            self.open_settings(true, window, cx);
            return;
        }
        let link_code = match self.changes.create_device_link() {
            Ok(l) => l,
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        match (
            link_code.to_code(),
            link_code.to_link(),
            link_code.to_qr_matrix(),
        ) {
            (Ok(code), Ok(link), Ok((qr_width, qr_modules))) => {
                self.error = None;
                self.open_code_modal(
                    CodeModal {
                        title: "Link another device",
                        code,
                        link,
                        qr_width,
                        qr_modules,
                        copied: None,
                    },
                    window,
                    cx,
                );
            }
            _ => {
                self.error = Some("Failed to encode device link".into());
                cx.notify();
            }
        }
    }

    fn open_code_modal(&mut self, modal: CodeModal, window: &mut Window, cx: &mut Context<Self>) {
        self.users_ui.code_modal = Some(modal);
        let owner = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let data = owner.upgrade().and_then(|v| {
                let ui = &v.read(cx).users_ui;
                ui.code_modal.as_ref().map(|m| {
                    (
                        m.title,
                        m.code.clone(),
                        m.link.clone(),
                        m.qr_width,
                        m.qr_modules.clone(),
                        m.copied,
                    )
                })
            });
            let Some((title, code, link, qr_w, qr_bits, copied)) = data else {
                return dialog;
            };
            let close_v = owner.clone();
            let copy_link_v = owner.clone();
            let copy_code_v = owner.clone();
            let link_for_copy = link.clone();
            let code_for_copy = code.clone();

            dialog_frame(dialog)
                .w(px(420.))
                .title(title)
                .close_button(false)
                .on_close(move |_, _, cx| {
                    let _ = close_v.update(cx, |v, _| v.users_ui.code_modal = None);
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .pt_2()
                        .child(qr_card(qr_w, qr_bits))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded(radius::BUTTON)
                                .bg(surface::elevated())
                                .border_1()
                                .border_color(border::default())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .type_style(Type::Meta)
                                        .text_color(text::secondary())
                                        .truncate()
                                        .child(link),
                                )
                                .child(
                                    small_button("copy-modal-link", Paint::tonal())
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                link_for_copy.clone(),
                                            ));
                                            let _ = copy_link_v.update(cx, |v, cx| {
                                                if let Some(m) = v.users_ui.code_modal.as_mut() {
                                                    m.copied = Some("link");
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(icon(ICON_COPY).small())
                                        .child(if copied == Some("link") {
                                            "Copied"
                                        } else {
                                            "Link"
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded(radius::BUTTON)
                                .bg(surface::elevated())
                                .border_1()
                                .border_color(border::default())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .type_style(Type::Meta)
                                        .text_color(text::muted())
                                        .truncate()
                                        .child(code),
                                )
                                .child(
                                    small_button("copy-modal-code", Paint::secondary())
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                code_for_copy.clone(),
                                            ));
                                            let _ = copy_code_v.update(cx, |v, cx| {
                                                if let Some(m) = v.users_ui.code_modal.as_mut() {
                                                    m.copied = Some("code");
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(icon(ICON_COPY).small())
                                        .child(if copied == Some("code") {
                                            "Copied"
                                        } else {
                                            "Code"
                                        }),
                                ),
                        ),
                )
                .footer(
                    line().justify_end().child(
                        button("close-code-modal", Paint::primary())
                            .on_click(|_, w, cx| w.close_dialog(cx))
                            .child("Done"),
                    ),
                )
        });
    }
}

fn directory_section(title: &'static str, action: impl IntoElement) -> Div {
    div().flex().flex_col().flex_none().w_full().child(
        line()
            .justify_between()
            .pb_2()
            .border_b_1()
            .border_color(border::default())
            .child(
                div()
                    .type_style(Type::Section)
                    .text_color(text::primary())
                    .child(title),
            )
            .child(action),
    )
}

fn directory_row(index: usize) -> Div {
    line()
        .flex_none()
        .h(px(64.))
        .gap_3()
        .when(index > 0, |row| {
            row.border_t_1().border_color(border::subtle())
        })
}

fn directory_name(name: String) -> Div {
    div()
        .min_w_0()
        .truncate()
        .type_style(Type::Project)
        .text_color(text::primary())
        .child(name)
}

fn route_label(mut routes: impl Iterator<Item = PeerRoute>) -> Option<&'static str> {
    let first = routes.next()?;
    Some(if routes.any(|route| route != first) {
        "Direct + relay"
    } else {
        match first {
            PeerRoute::Direct => "Direct",
            PeerRoute::Relay => "Relayed",
        }
    })
}

fn directory_identity(name: Div, online: bool, route: Option<&'static str>, detail: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(name.h(px(24.)))
        .child(
            line()
                .min_w_0()
                .gap(px(6.))
                .type_style(Type::Meta)
                .text_color(text::muted())
                .child(div().flex_none().size(px(6.)).rounded_full().bg(if online {
                    semantic::success()
                } else {
                    text::disabled()
                }))
                .child(if online { "Online" } else { "Offline" })
                .when_some(route, |row, path| row.child("·").child(path))
                .child("·")
                .child(div().min_w_0().truncate().child(detail)),
        )
}

/// Crisp, device-pixel-snapped QR code rendered with high-contrast theme tokens.
fn qr_card(width: usize, modules: Vec<bool>) -> Div {
    let quiet = 3usize;
    let total = width + quiet * 2;
    let size_px = 188.0f32;
    div()
        .p_2()
        .rounded(radius::NODE)
        .bg(text::primary())
        .border_1()
        .border_color(border::default())
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    if total == 0 || modules.len() != width * width {
                        return;
                    }
                    let cell = f32::from(bounds.size.width).min(f32::from(bounds.size.height))
                        / total as f32;
                    let origin_x = f32::from(bounds.origin.x);
                    let origin_y = f32::from(bounds.origin.y);
                    for row in 0..width {
                        for col in 0..width {
                            if modules[row * width + col] {
                                let x0 = origin_x + (col + quiet) as f32 * cell;
                                let y0 = origin_y + (row + quiet) as f32 * cell;
                                let x1 = origin_x + (col + quiet + 1) as f32 * cell;
                                let y1 = origin_y + (row + quiet + 1) as f32 * cell;
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(x0.floor()), px(y0.floor())),
                                        size(
                                            px((x1.ceil() - x0.floor()).max(1.)),
                                            px((y1.ceil() - y0.floor()).max(1.)),
                                        ),
                                    ),
                                    surface::canvas(),
                                ));
                            }
                        }
                    }
                },
            )
            .size(px(size_px)),
        )
}
