//! Workspace navigation: the board, channels by project, and who is online.

use super::*;
use crate::design::*;
use std::collections::HashMap;

impl View {
    pub(super) fn sidebar(&self, cx: &Context<Self>) -> Div {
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
            icon_button_small(id, ICON_PLUS, label, Paint::QUIET)
                .on_click(cx.listener(move |v, _, w, cx| v.run(Command::Open(kind), w, cx)))
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(metric::SIDEBAR))
            .bg(surface::SIDEBAR)
            .border_r_1()
            .border_color(border::SUBTLE)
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
                            .type_style(Type::Section)
                            .text_color(text::PRIMARY)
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
                    .gap(px(1.))
                    .px_2()
                    .pb_3()
                    .child(section_label(
                        "Workspace",
                        add("add-channel", "New channel", Kind::Channel(None)),
                    ))
                    .child({
                        let active = self.screen == Screen::Board;
                        nav_item("nav-board", active)
                            .on_click(cx.listener(|v, _, w, cx| v.run(Command::ShowBoard, w, cx)))
                            .child(nav_icon(ICON_BOARD, active))
                            .child("Board")
                    })
                    .child({
                        let active = self.screen == Screen::Users;
                        let pending = self.changes.pending_requests().len()
                            + self.changes.pending_link_requests().len();
                        nav_item("nav-users", active)
                            .on_click(cx.listener(|v, _, w, cx| v.run(Command::ShowUsers, w, cx)))
                            .child(nav_icon(ICON_MEMBERS, active))
                            .child(div().flex_1().child("Users"))
                            .when(pending > 0, |row| {
                                row.child(
                                    div()
                                        .type_style(Type::Status)
                                        .text_color(accent::BASE)
                                        .child(pending.to_string()),
                                )
                            })
                    })
                    .children(
                        workspace
                            .iter()
                            .map(|(_, c)| self.channel_row(c, false, cx)),
                    )
                    .child(
                        section_label("Projects", add("add-project", "New project", Kind::Project))
                            .mt_3(),
                    )
                    .children(projects.iter().map(|(place, c)| {
                        let project = place.and_then(|i| self.sync.projects.get(i));
                        match project.filter(|_| c.is_default) {
                            Some(project) => self.project_row(project, c, cx),
                            None => self.channel_row(c, true, cx),
                        }
                    })),
            )
            .child(self.presence_footer(cx))
    }

    fn channel_row(&self, channel: &Channel, nested: bool, cx: &Context<Self>) -> Control {
        let id = channel.id;
        let active = self.screen == Screen::Chat && id == self.target();
        nav_item(("channel", id.0.as_u128() as u64), active)
            .when(nested, |row| row.ml_4())
            .on_click(cx.listener(move |v, _, w, cx| v.run(Command::Select(id), w, cx)))
            .child(nav_icon(ICON_HASH, active))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(channel.name.clone()),
            )
    }

    fn project_row(&self, project: &Project, channel: &Channel, cx: &Context<Self>) -> Control {
        let id = channel.id;
        let project_id = project.id;
        let key = project_id.0.as_u128() as u64;
        let active = self.screen == Screen::Chat && id == self.target();
        let identity = project_identity(&project.name);
        let group = SharedString::from(format!("project-row-{key}"));
        let others: Vec<Member> = self
            .project_members(project)
            .into_iter()
            .filter(|m| m.active && m.peer != self.peer)
            .collect();
        nav_item(("project", key), active)
            .group(group.clone())
            .relative()
            .on_click(cx.listener(move |v, _, w, cx| v.run(Command::Select(id), w, cx)))
            .child(icon(identity.icon).color(identity.color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(channel.name.clone()),
            )
            .when(!others.is_empty(), |row| {
                row.child(
                    avatar_stack(
                        ("project-peers", key),
                        others,
                        self.peer,
                        2,
                        metric::AVATAR_SMALL,
                        surface::SIDEBAR,
                    )
                    .group_hover(group.clone(), |s| s.invisible()),
                )
            })
            .child(
                icon_button_small(
                    ("add-project-channel", key),
                    ICON_PLUS,
                    "New channel",
                    Paint::QUIET,
                )
                .absolute()
                .right(px(3.))
                .revealed_by(group)
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.run(Command::Open(Kind::Channel(Some(project_id))), w, cx);
                })),
            )
    }

    fn presence_footer(&self, cx: &Context<Self>) -> Stateful<Div> {
        let online = self.changes.online_peers().len();
        let (color, label) = match online {
            0 => (text::DISABLED, "No peers online".to_owned()),
            n => (semantic::SUCCESS, format!("{n} online")),
        };
        let local = Member {
            peer: self.peer,
            active: true,
        };
        let own_name = self
            .changes
            .local_public_key()
            .and_then(|pk| {
                self.changes
                    .workspace_state()?
                    .member_by_device(&pk)
                    .map(|m| m.display_name.clone())
            })
            .unwrap_or_else(|| "You".to_owned());
        div()
            .id("presence-footer")
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(metric::TOOLBAR_SECONDARY))
            .px(px(14.))
            .border_t_1()
            .border_color(border::SUBTLE)
            .cursor_pointer()
            .on_click(cx.listener(|v, _, w, cx| v.run(Command::ShowUsers, w, cx)))
            .child(avatar(local, self.peer, metric::AVATAR))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Nav)
                    .text_color(text::SECONDARY)
                    .child(own_name),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .type_style(Type::Status)
                    .text_color(text::MUTED)
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(label),
            )
    }
}

/// Two offset lanes on a green tile.
fn logo() -> Div {
    let lane = || {
        div()
            .w(px(3.))
            .h(px(12.))
            .rounded_full()
            .bg(accent::FOREGROUND)
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .size(px(20.))
        .rounded(radius::BUTTON)
        .bg(accent::BASE)
        .child(lane().mb(px(2.)))
        .child(lane().mt(px(2.)))
}

fn nav_icon(glyph: Glyph, active: bool) -> Icon {
    icon(glyph).color(if active { accent::BASE } else { text::MUTED })
}

fn section_label(label: &'static str, action: Control) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(28.))
        .pl_2()
        .pr(px(4.))
        .type_style(Type::Label)
        .text_color(text::MUTED)
        .child(div().flex_1().child(label))
        .child(action)
}
