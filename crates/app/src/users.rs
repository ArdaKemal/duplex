//! Users board: all workspace members (online and offline), permissions, pending join/link
//! requests, your linked devices, invite/link QR creation, and relay configuration.

use super::*;
use crate::design::*;
use duplex_sync::{
    DeviceInfo, InviteCode, JoinStatus, LinkCode, MemberInfo, PendingLinkRequest, Permissions,
    PublicKey, Role, UserId,
};
use gpui_component::{Sizable, WindowExt};
use std::collections::HashSet;

#[derive(Default)]
pub struct UsersUi {
    pub editing_relay: Option<(Entity<InputState>, Subscription)>,
    pub editing_name: Option<(Entity<InputState>, Subscription)>,
    pub code_modal: Option<CodeModal>,
    pub join: Option<JoinModal>,
}

pub struct CodeModal {
    pub title: &'static str,
    pub code: String,
    pub link: String,
    pub qr_width: usize,
    pub qr_modules: Vec<bool>,
    pub copied: Option<&'static str>,
}

pub struct JoinModal {
    pub name: Entity<InputState>,
    pub code: Entity<InputState>,
    pub error: Option<String>,
    _subs: Vec<Subscription>,
}

impl View {
    pub(super) fn member_display_name(&self, peer: PeerId) -> String {
        if peer == self.peer {
            return "You".to_owned();
        }
        if let Some(ws) = self.changes.workspace_state()
            && let Some(m) = ws.member_by_peer(peer)
        {
            if self.changes.local_user_id() == Some(m.user_id) {
                return "You".to_owned();
            }
            return m.display_name.clone();
        }
        peer_name(peer, self.peer)
    }

    pub(super) fn users_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let state = self.changes.workspace_state();
        let local_pk = self.changes.local_public_key();
        let local_uid = self.changes.local_user_id();
        let online_set: HashSet<PeerId> = self.changes.online_peers().into_iter().collect();
        let pending = self.changes.pending_requests();
        let pending_links = self.changes.pending_link_requests();
        let join_status = self.changes.join_status();
        let relay_url = self.changes.relay_url();
        let relay_connected = self.changes.relay_connected();

        let (members, own_devices, can_accept, is_owner, invites) = match (&state, local_pk) {
            (Some(ws), Some(me)) => {
                let is_member_online = |m: &MemberInfo| {
                    local_uid == Some(m.user_id)
                        || m.active_devices()
                            .iter()
                            .any(|d| online_set.contains(&d.public_key.peer_id()))
                };
                let mut list: Vec<MemberInfo> = ws.active_members().into_iter().cloned().collect();
                list.sort_by(|a, b| {
                    let a_owner = a.role == Role::Owner;
                    let b_owner = b.role == Role::Owner;
                    let a_online = is_member_online(a);
                    let b_online = is_member_online(b);
                    b_owner
                        .cmp(&a_owner)
                        .then_with(|| b_online.cmp(&a_online))
                        .then_with(|| {
                            a.display_name
                                .to_lowercase()
                                .cmp(&b.display_name.to_lowercase())
                        })
                });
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
                    list,
                    own_devices,
                    ws.can_accept_device(&me),
                    ws.is_owner_device(&me),
                    active_invites,
                )
            }
            _ => (Vec::new(), Vec::new(), false, false, Vec::new()),
        };

        let total_count = members.len();
        let online_count = members
            .iter()
            .filter(|m| {
                local_uid == Some(m.user_id)
                    || m.active_devices()
                        .iter()
                        .any(|d| online_set.contains(&d.public_key.peer_id()))
            })
            .count();
        let summary = match total_count {
            0 => "No members".to_owned(),
            1 => "1 member · 1 online".to_owned(),
            n => format!("{n} members · {online_count} online"),
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(surface::WORKSPACE)
            .child(self.users_toolbar(
                summary,
                &relay_url,
                relay_connected,
                can_accept,
                window,
                cx,
            ))
            .children(self.error_bar(cx))
            .children(self.join_status_strip(&join_status, cx))
            .child(
                div()
                    .id("users-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_5()
                    .py_4()
                    .flex()
                    .flex_col()
                    .gap_5()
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
            )
    }

    fn users_toolbar(
        &self,
        summary: String,
        relay_url: &str,
        relay_connected: bool,
        can_accept: bool,
        _window: &mut Window,
        cx: &Context<Self>,
    ) -> Div {
        let relay_control = if let Some((input, _)) = &self.users_ui.editing_relay {
            line()
                .child(
                    div()
                        .w(px(210.))
                        .child(Input::new(input).small().rounded(radius::CONTROL)),
                )
                .child(
                    small_button("save-relay", Paint::TONAL)
                        .on_click(cx.listener(|v, _, w, cx| v.commit_relay_url(w, cx)))
                        .child("Save"),
                )
                .child(
                    icon_button_small("cancel-relay", ICON_CLOSE, "Cancel", Paint::QUIET)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.users_ui.editing_relay = None;
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            let dot = if relay_url.is_empty() {
                text::DISABLED
            } else if relay_connected {
                semantic::SUCCESS
            } else {
                semantic::WARNING
            };
            let label = if relay_url.is_empty() {
                "Set relay".to_owned()
            } else {
                relay_url.to_owned()
            };
            button("edit-relay", Paint::GHOST)
                .tip("Relay server address (host:port)")
                .on_click(cx.listener(|v, _, w, cx| v.begin_edit_relay(w, cx)))
                .child(div().size(px(6.)).rounded_full().bg(dot))
                .child(
                    div()
                        .max_w(px(180.))
                        .truncate()
                        .type_style(Type::Meta)
                        .text_color(if relay_url.is_empty() {
                            text::MUTED
                        } else {
                            text::SECONDARY
                        })
                        .child(label),
                )
                .into_any_element()
        };

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(metric::TOOLBAR))
            .px_5()
            .border_b_1()
            .border_color(border::SUBTLE)
            .child(icon(ICON_MEMBERS).color(text::SECONDARY))
            .child(
                div()
                    .type_style(Type::Section)
                    .text_color(text::PRIMARY)
                    .child("Users"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .type_style(Type::Meta)
                    .text_color(text::MUTED)
                    .truncate()
                    .child(summary),
            )
            .child(relay_control)
            .child(
                button("join-workspace", Paint::SECONDARY)
                    .tip("Join a workspace or link this device to an existing account")
                    .on_click(cx.listener(|v, _, w, cx| v.open_join_dialog(w, cx)))
                    .child(icon(ICON_LINK).small())
                    .child("Join"),
            )
            .when(can_accept, |bar| {
                bar.child(
                    button("create-invite", Paint::PRIMARY)
                        .on_click(cx.listener(|v, _, w, cx| v.create_and_open_invite(w, cx)))
                        .child(icon(ICON_USER_PLUS).small())
                        .child("Invite"),
                )
            })
    }

    fn join_status_strip(&self, status: &JoinStatus, cx: &Context<Self>) -> Option<Div> {
        let (glyph, color, text, action_label) = match status {
            JoinStatus::Idle => return None,
            JoinStatus::Requesting { relay, .. } => (
                STATUS_TRANSFER,
                semantic::INFO,
                format!("Sending request via {relay}…"),
                "Cancel",
            ),
            JoinStatus::PendingApproval { .. } => (
                STATUS_PENDING,
                semantic::WARNING,
                "Request sent — waiting for approval…".to_owned(),
                "Cancel",
            ),
            JoinStatus::Accepted { workspace_name } => (
                STATUS_SYNCED,
                semantic::SUCCESS,
                format!("Connected to {workspace_name}"),
                "Dismiss",
            ),
            JoinStatus::Declined => (
                STATUS_CONFLICT,
                semantic::ERROR,
                "Request was declined".to_owned(),
                "Dismiss",
            ),
            JoinStatus::Failed(reason) => (
                STATUS_CONFLICT,
                semantic::ERROR,
                reason.clone(),
                "Dismiss",
            ),
        };

        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_5()
                .py_2()
                .bg(surface::ELEVATED)
                .border_b_1()
                .border_color(border::SUBTLE)
                .child(icon(glyph).small().color(color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .type_style(Type::Body)
                        .text_color(text::PRIMARY)
                        .truncate()
                        .child(text),
                )
                .child(
                    small_button("dismiss-join-status", Paint::GHOST)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.changes.cancel_join();
                            cx.notify();
                        }))
                        .child(action_label),
                ),
        )
    }

    fn pending_links_section(
        &self,
        pending: &[PendingLinkRequest],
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
                    .text_color(semantic::INFO)
                    .child(format!("Device link requests ({})", pending.len())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::ELEVATED)
                    .border_1()
                    .border_color(border::SUBTLE)
                    .children(pending.iter().enumerate().map(|(i, req)| {
                        let dev = req.device;
                        let key = dev.peer_id().0.as_u128() as u64;
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(44.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::SUBTLE))
                            .child(icon(ICON_QR).color(semantic::INFO))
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
                                            .text_color(text::PRIMARY)
                                            .truncate()
                                            .child(req.device_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(text::MUTED)
                                            .child(dev.short_id()),
                                    ),
                            )
                            .child(
                                small_button(("approve-link", key), Paint::TONAL)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.approve_device_link(dev) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(ICON_CHECK).small())
                                    .child("Approve"),
                            )
                            .child(
                                small_button(("decline-link", key), Paint::DANGER)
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
                    .text_color(semantic::WARNING)
                    .child(format!("Pending requests ({})", pending.len())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::ELEVATED)
                    .border_1()
                    .border_color(border::SUBTLE)
                    .children(pending.iter().enumerate().map(|(i, req)| {
                        let pk = req.pubkey;
                        let key = pk.peer_id().0.as_u128() as u64;
                        let m = Member {
                            peer: pk.peer_id(),
                            active: true,
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(44.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::SUBTLE))
                            .child(avatar(m, self.peer, metric::AVATAR))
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
                                            .text_color(text::PRIMARY)
                                            .truncate()
                                            .child(req.display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(text::MUTED)
                                            .child(pk.short_id()),
                                    ),
                            )
                            .child(
                                small_button(("accept-req", key), Paint::TONAL)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.accept_join_request(pk) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(ICON_CHECK).small())
                                    .child("Accept"),
                            )
                            .child(
                                small_button(("decline-req", key), Paint::DANGER)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.decline_join_request(pk) {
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

    fn members_section(
        &self,
        members: &[MemberInfo],
        local_uid: Option<UserId>,
        online_set: &HashSet<PeerId>,
        is_owner: bool,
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
                    .h(px(24.))
                    .type_style(Type::Label)
                    .text_color(text::MUTED)
                    .child("Members"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::ELEVATED)
                    .border_1()
                    .border_color(border::SUBTLE)
                    .children(members.iter().enumerate().map(|(i, member)| {
                        self.member_row(i, member, local_uid, online_set, is_owner, cx)
                    })),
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
    ) -> Div {
        let uid = member.user_id;
        let is_self = local_uid == Some(uid);
        let devices = member.active_devices();
        let online = is_self
            || devices
                .iter()
                .any(|d| online_set.contains(&d.public_key.peer_id()));
        let key = uid.peer_id().0.as_u128() as u64;
        let group = SharedString::from(format!("member-row-{key}"));
        let av = Member {
            peer: if is_self { self.peer } else { uid.peer_id() },
            active: online,
        };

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
                    small_button("save-display-name", Paint::TONAL)
                        .on_click(cx.listener(|v, _, w, cx| v.commit_display_name(w, cx)))
                        .child("Save"),
                )
                .child(
                    icon_button_small("cancel-display-name", ICON_CLOSE, "Cancel", Paint::QUIET)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.users_ui.editing_name = None;
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .type_style(Type::Project)
                        .text_color(if online {
                            text::PRIMARY
                        } else {
                            text::SECONDARY
                        })
                        .truncate()
                        .child(member.display_name.clone()),
                )
                .when(is_self, |d| {
                    d.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(text::MUTED)
                            .child("You"),
                    )
                    .child(
                        icon_button_small("edit-own-name", ICON_EDIT, "Rename", Paint::QUIET)
                            .revealed_by(group.clone())
                            .on_click(cx.listener(|v, _, w, cx| v.begin_edit_display_name(w, cx))),
                    )
                })
                .when(devices.len() > 1, |d| {
                    d.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(text::MUTED)
                            .child(format!("{} devices", devices.len())),
                    )
                })
                .child(
                    div()
                        .type_style(Type::Meta)
                        .text_color(text::MUTED)
                        .child(uid.short_id()),
                )
                .into_any_element()
        };

        let status_cell = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .w(px(76.))
            .type_style(Type::Status)
            .text_color(if online {
                semantic::SUCCESS
            } else {
                text::MUTED
            })
            .child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(if online {
                        semantic::SUCCESS
                    } else {
                        text::DISABLED
                    }),
            )
            .child(if online { "Online" } else { "Offline" });

        let role_cell = if member.role == Role::Owner {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .w(px(148.))
                .justify_end()
                .type_style(Type::Label)
                .text_color(accent::BASE)
                .child(icon(ICON_SHIELD).small().color(accent::BASE))
                .child("Owner")
                .into_any_element()
        } else if local_is_owner {
            let can_accept = member.permissions.accept_users;
            line()
                .flex_none()
                .w(px(148.))
                .justify_end()
                .child(
                    small_button(("perm-accept", key), Paint::GHOST)
                        .selected(can_accept, Paint::SELECTED)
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
                        .child(
                            icon(ICON_SHIELD)
                                .small()
                                .color(if can_accept { accent::BASE } else { text::MUTED }),
                        )
                        .child("Accept users"),
                )
                .child(
                    icon_button_small(
                        ("remove-member", key),
                        ICON_CLOSE,
                        "Remove member",
                        Paint::DANGER,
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
                .gap(px(5.))
                .w(px(148.))
                .type_style(Type::Label)
                .text_color(if member.permissions.accept_users {
                    text::SECONDARY
                } else {
                    text::MUTED
                })
                .when(member.permissions.accept_users, |d| {
                    d.child(icon(ICON_SHIELD).small().color(text::SECONDARY))
                })
                .child(if member.permissions.accept_users {
                    "Accept users"
                } else {
                    "Member"
                })
                .into_any_element()
        };

        div()
            .group(group)
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(44.))
            .when(index > 0, |row| row.border_t_1().border_color(border::SUBTLE))
            .child(avatar(av, self.peer, metric::AVATAR))
            .child(name_cell)
            .child(status_cell)
            .child(role_cell)
    }

    fn devices_section(
        &self,
        devices: &[DeviceInfo],
        local_uid: Option<UserId>,
        local_pk: Option<PublicKey>,
        online_set: &HashSet<PeerId>,
        cx: &Context<Self>,
    ) -> Div {
        let can_revoke = devices.len() > 1;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .child(
                        div()
                            .flex_1()
                            .type_style(Type::Label)
                            .text_color(text::MUTED)
                            .child("Your devices"),
                    )
                    .child(
                        small_button("link-new-device", Paint::TONAL)
                            .on_click(cx.listener(|v, _, w, cx| v.create_and_open_device_link(w, cx)))
                            .child(icon(ICON_QR).small())
                            .child("Link device"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::ELEVATED)
                    .border_1()
                    .border_color(border::SUBTLE)
                    .children(devices.iter().enumerate().map(|(i, dev)| {
                        let pk = dev.public_key;
                        let is_this = local_pk == Some(pk);
                        let online = is_this || online_set.contains(&pk.peer_id());
                        let key = pk.peer_id().0.as_u128() as u64;
                        let group = SharedString::from(format!("device-row-{key}"));
                        div()
                            .group(group.clone())
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(40.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::SUBTLE))
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(if online {
                                        semantic::SUCCESS
                                    } else {
                                        text::DISABLED
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .type_style(Type::Body)
                                            .text_color(text::PRIMARY)
                                            .truncate()
                                            .child(dev.name.clone()),
                                    )
                                    .when(is_this, |d| {
                                        d.child(
                                            div()
                                                .type_style(Type::Meta)
                                                .text_color(accent::BASE)
                                                .child("This device"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(text::MUTED)
                                            .child(pk.short_id()),
                                    ),
                            )
                            .child(
                                div()
                                    .type_style(Type::Status)
                                    .text_color(if online {
                                        semantic::SUCCESS
                                    } else {
                                        text::MUTED
                                    })
                                    .child(if online { "Online" } else { "Offline" }),
                            )
                            .when(can_revoke && !is_this, |row| {
                                row.when_some(local_uid, |row, uid| {
                                    row.child(
                                        small_button(("revoke-dev", key), Paint::DANGER)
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
                    })),
            )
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
                    .text_color(text::MUTED)
                    .child("Active invites"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::NODE)
                    .bg(surface::ELEVATED)
                    .border_1()
                    .border_color(border::SUBTLE)
                    .children(invites.iter().enumerate().map(|(i, inv)| {
                        let id = inv.invite_id;
                        let key = u64::from_be_bytes([
                            id[0], id[1], id[2], id[3], id[4], id[5], id[6], id[7],
                        ]);
                        let short =
                            format!("{:02x}{:02x}{:02x}{:02x}", id[0], id[1], id[2], id[3]);
                        let group = SharedString::from(format!("invite-row-{key}"));
                        let uses_label = match inv.max_uses {
                            Some(max) => format!("{}/{max} used", inv.uses),
                            None => format!("{} used", inv.uses),
                        };
                        div()
                            .group(group.clone())
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(36.))
                            .when(i > 0, |row| row.border_t_1().border_color(border::SUBTLE))
                            .child(icon(ICON_QR).small().color(text::MUTED))
                            .child(
                                div()
                                    .flex_1()
                                    .type_style(Type::Meta)
                                    .text_color(text::SECONDARY)
                                    .child(format!("Invite #{short}")),
                            )
                            .child(
                                div()
                                    .type_style(Type::Meta)
                                    .text_color(text::MUTED)
                                    .child(uses_label),
                            )
                            .child(
                                small_button(("revoke-inv", key), Paint::DANGER)
                                    .revealed_by(group)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v.changes.revoke_invite(id) {
                                            v.error = Some(e.to_string());
                                        }
                                        cx.notify();
                                    }))
                                    .child("Revoke"),
                            )
                    })),
            )
    }

    pub(super) fn begin_edit_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.changes.relay_url();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("relay.example.com:47840");
            s.set_value(current, window, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.commit_relay_url(window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.users_ui.editing_relay = Some((input, sub));
        cx.notify();
    }

    pub(super) fn commit_relay_url(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = self.users_ui.editing_relay.take() else {
            return;
        };
        let url = input.read(cx).value().trim().to_owned();
        if let Err(e) = self.changes.set_relay_url(url) {
            self.error = Some(e.to_string());
        } else {
            self.error = None;
        }
        cx.notify();
    }

    fn begin_edit_display_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .changes
            .local_public_key()
            .and_then(|pk| {
                self.changes
                    .workspace_state()?
                    .member_by_device(&pk)
                    .map(|m| m.display_name.clone())
            })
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

    pub(super) fn create_and_open_invite(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.changes.relay_url().is_empty() {
            self.error = Some("Set a relay address (host:port) first to create an invite".into());
            self.begin_edit_relay(window, cx);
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
            self.begin_edit_relay(window, cx);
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

            dialog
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
                                .bg(surface::ELEVATED)
                                .border_1()
                                .border_color(border::DEFAULT)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .type_style(Type::Meta)
                                        .text_color(text::SECONDARY)
                                        .truncate()
                                        .child(link),
                                )
                                .child(
                                    small_button("copy-modal-link", Paint::TONAL)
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
                                .bg(surface::ELEVATED)
                                .border_1()
                                .border_color(border::DEFAULT)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .type_style(Type::Meta)
                                        .text_color(text::MUTED)
                                        .truncate()
                                        .child(code),
                                )
                                .child(
                                    small_button("copy-modal-code", Paint::SECONDARY)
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
                        button("close-code-modal", Paint::PRIMARY)
                            .on_click(|_, w, cx| w.close_dialog(cx))
                            .child("Done"),
                    ),
                )
        });
    }

    pub(super) fn open_join_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.users_ui.join.is_some() {
            return;
        }
        let default_name = self
            .changes
            .local_public_key()
            .and_then(|pk| {
                self.changes
                    .workspace_state()?
                    .member_by_device(&pk)
                    .map(|m| m.display_name.clone())
            })
            .unwrap_or_default();
        let name = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Name (or device name)");
            s.set_value(default_name, window, cx);
            s
        });
        let code = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Paste invite or device link code")
        });
        let s1 = cx.subscribe_in(&code, window, |this, _, event, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_join_dialog(w, cx);
            }
        });
        let owner = cx.weak_entity();
        let name_field = name.clone();
        let code_field = code.clone();

        window.open_dialog(cx, move |dialog, _, cx| {
            let err = owner
                .upgrade()
                .and_then(|v| v.read(cx).users_ui.join.as_ref()?.error.clone());
            let close_v = owner.clone();
            let cancel_v = owner.clone();
            let submit_v = owner.clone();
            let ok_v = owner.clone();
            dialog
                .w(px(420.))
                .title("Join or link device")
                .close_button(false)
                .on_ok(move |_, w, cx| {
                    let _ = ok_v.update(cx, |v, cx| v.submit_join_dialog(w, cx));
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = close_v.update(cx, |v, _| v.users_ui.join = None);
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .pt_1()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(Type::Label)
                                        .text_color(text::SECONDARY)
                                        .child("Display / device name"),
                                )
                                .child(Input::new(&name_field).rounded(radius::BUTTON)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(Type::Label)
                                        .text_color(text::SECONDARY)
                                        .child("Invite or device link"),
                                )
                                .child(Input::new(&code_field).rounded(radius::BUTTON)),
                        )
                        .when_some(err, |d, e| {
                            d.child(
                                div()
                                    .type_style(Type::Meta)
                                    .text_color(semantic::ERROR)
                                    .child(e),
                            )
                        }),
                )
                .footer(
                    line()
                        .justify_end()
                        .child(
                            button("cancel-join", Paint::GHOST)
                                .on_click(move |_, w, cx| {
                                    let _ = cancel_v.update(cx, |v, _| v.users_ui.join = None);
                                    w.close_dialog(cx);
                                })
                                .child("Cancel"),
                        )
                        .child(
                            button("submit-join", Paint::PRIMARY)
                                .on_click(move |_, w, cx| {
                                    let _ =
                                        submit_v.update(cx, |v, cx| v.submit_join_dialog(w, cx));
                                })
                                .child("Send request"),
                        ),
                )
        });
        window.focus(&code.focus_handle(cx), cx);
        self.users_ui.join = Some(JoinModal {
            name,
            code,
            error: None,
            _subs: vec![s1],
        });
    }

    fn submit_join_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.users_ui.join else {
            return;
        };
        let label = modal.name.read(cx).value().trim().to_owned();
        let raw_code = modal.code.read(cx).value().trim().to_owned();
        if raw_code.is_empty() {
            modal.error = Some("Paste an invite or device link code".into());
            cx.notify();
            return;
        }
        // Automatically detect device link vs workspace invite.
        let result = if LinkCode::is_link_format(&raw_code) {
            match LinkCode::parse(&raw_code) {
                Ok(link) => self.changes.request_device_link(link, label),
                Err(_) => {
                    modal.error = Some("Invalid device link code".into());
                    cx.notify();
                    return;
                }
            }
        } else if let Ok(invite) = InviteCode::parse(&raw_code) {
            if label.is_empty() {
                modal.error = Some("Enter your display name".into());
                cx.notify();
                return;
            }
            self.changes.request_join(invite, label)
        } else if let Ok(link) = LinkCode::parse(&raw_code) {
            self.changes.request_device_link(link, label)
        } else {
            modal.error = Some("Invalid invite or device link code".into());
            cx.notify();
            return;
        };

        if let Err(e) = result {
            modal.error = Some(e.to_string());
            cx.notify();
            return;
        }
        self.users_ui.join = None;
        window.close_dialog(cx);
        cx.notify();
    }
}

/// Crisp, device-pixel-snapped QR code rendered with Cactus semantic high-contrast tokens.
fn qr_card(width: usize, modules: Vec<bool>) -> Div {
    let quiet = 3usize;
    let total = width + quiet * 2;
    let size_px = 188.0f32;
    div()
        .p_2()
        .rounded(radius::NODE)
        .bg(text::PRIMARY)
        .border_1()
        .border_color(border::DEFAULT)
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
                                    surface::CANVAS,
                                ));
                            }
                        }
                    }
                },
            )
            .size(px(size_px)),
        )
}
