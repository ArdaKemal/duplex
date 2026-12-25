use super::*;
use crate::design::*;
use gpui_component::{ActiveTheme, menu::ContextMenuExt};
use std::collections::HashSet;

fn columns(width: f32) -> u16 {
    if width >= 1080. {
        3
    } else if width >= 740. {
        2
    } else {
        1
    }
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn metric_label(glyph: Glyph, label: String) -> Div {
    line()
        .gap_1()
        .type_style(Type::Meta)
        .text_color(text::secondary())
        .child(icon(glyph).small().color(text::muted()))
        .child(label)
}

impl Workspaces {
    fn card(&self, index: usize, cx: &Context<Self>) -> impl IntoElement {
        let session = &self.sessions[index];
        let v = session.view.read(cx);
        let name = v.sync.workspace_name.clone();
        let current = self.active == Some(index);
        let identity = project_identity(&name);
        let local_member = v.changes.local_member_info();
        let worker = session.worker.read(cx);
        let member = local_member.as_ref().or(worker.offline_member.as_ref());
        let byline = member
            .map(|m| {
                let role = match m.role {
                    duplex_sync::Role::Owner => "Owner",
                    duplex_sync::Role::Member => "Member",
                    duplex_sync::Role::Replicant => "Replicant",
                };
                format!("{}  ·  {role}", m.display_name)
            })
            .unwrap_or_else(|| "Local workspace".into());
        let projects = &v.sync.projects;
        let preview = if projects.is_empty() {
            v.channels
                .iter()
                .take(3)
                .map(|c| format!("#{}", c.name))
                .collect::<Vec<_>>()
                .join("   ")
        } else {
            projects
                .iter()
                .take(3)
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join("   ·   ")
        };
        let peers: HashSet<_> = v.changes.online_peers().into_iter().collect();
        let (people, presence) = v
            .changes
            .with_workspace_state(|state| {
                let mut total = 0;
                let mut online = 0;
                for person in state.members.values().filter(|m| m.active && !m.is_replicant()) {
                    total += 1;
                    if member.is_some_and(|me| me.user_id == person.user_id)
                        || person
                            .devices
                            .values()
                            .any(|d| d.active && peers.contains(&d.public_key.peer_id()))
                    {
                        online += 1;
                    }
                }
                (count(total, "member"), Some(format!("{online} online")))
            })
            .unwrap_or_else(|| ("Offline".to_owned(), None));
        let label = format!("{} {name}", if current { "Return to" } else { "Open" });
        let session_id = session.id;
        let saving = self.saving;
        let host = cx.weak_entity();
        control(("workspace-card", index), Paint::workspace_card())
            .debug_selector(|| format!("workspace-card-{index}"))
            .selected(current, Paint::current_workspace())
            .role(Role::Button)
            .aria_label(label)
            .tip_with({
                let full = SharedString::from(format!("{name} · {}", &session_id.to_string()[..8]));
                move || full.clone()
            })
            .w_full()
            .min_w_0()
            .rounded(radius::NODE)
            .flex_col()
            .items_start()
            .overflow_hidden()
            .on_click(cx.listener(move |host, _, window, cx| {
                if !host.saving {
                    host.activate(index, window, cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                menu_frame(menu)
                    .item(
                        menu_item(ICON_WORKSPACE, "Open", &host, move |host, window, cx| {
                            if !host.saving {
                                host.activate(index, window, cx);
                            }
                        })
                        .disabled(saving),
                    )
                    .separator()
                    .item(menu_item(
                        ICON_COPY,
                        "Copy workspace ID",
                        &host,
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                session_id.to_string(),
                            ));
                        },
                    ))
            })
            .child(
                line()
                    .w_full()
                    .min_w_0()
                    .gap_3()
                    .p_4()
                    .child(project_badge(identity, 40.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().truncate().type_style(Type::Section).child(name))
                            .child(
                                div()
                                    .truncate()
                                    .type_style(Type::Meta)
                                    .text_color(text::muted())
                                    .child(byline),
                            ),
                    )
                    .when(current, |row| {
                        row.child(
                            line()
                                .gap_1()
                                .type_style(Type::Label)
                                .text_color(semantic::success())
                                .child(icon(ICON_CHECK).small())
                                .child("Current"),
                        )
                    })
                    .when(!current, |row| {
                        row.child(icon(ICON_CHEVRON).small().color(text::muted()))
                    }),
            )
            .child(
                line()
                    .w_full()
                    .min_w_0()
                    .px_4()
                    .pb_4()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .type_style(Type::Body)
                            .text_color(text::secondary())
                            .child(preview),
                    )
                    .when_some(presence, |row, presence| {
                        row.child(
                            line()
                                .flex_none()
                                .gap(px(6.))
                                .type_style(Type::Meta)
                                .text_color(text::muted())
                                .child(div().size(px(6.)).rounded_full().bg(semantic::success()))
                                .child(presence),
                        )
                    }),
            )
            .child(
                line()
                    .w_full()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(wash::rest())
                    .child(metric_label(ICON_FOLDER, count(projects.len(), "project")))
                    .child(metric_label(ICON_HASH, count(v.channels.len(), "channel")))
                    .child(metric_label(ICON_MEMBERS, people)),
            )
    }

    fn close_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.creating.take().is_some() {
            self.error = None;
            window.focus(&self.focus, cx);
            cx.notify();
        } else if let Some(i) = self.active {
            self.activate(i, window, cx);
        }
    }
}

impl Render for Workspaces {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.gallery
            && let Some(session) = self.current()
        {
            return div()
                .relative()
                .size_full()
                .child(session.view.clone())
                .child(self.toasts.clone())
                .into_any_element();
        }
        let cols = columns(window.viewport_size().width.into());
        let cards = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.accessible(cx))
            .map(|(i, _)| self.card(i, cx));
        let actions = line()
            .when(self.creating.is_none() && self.pending.is_none(), |row| {
                row.child(
                    button("gallery-join", Paint::secondary())
                        .debug_selector(|| "gallery-join".into())
                        .on_click(cx.listener(|host, _, w, cx| host.open_join_dialog(w, cx)))
                        .child(icon(ICON_LINK).small())
                        .child("Join"),
                )
                .child(
                    button("gallery-create", Paint::primary())
                        .debug_selector(|| "gallery-create".into())
                        .on_click(cx.listener(|host, _, w, cx| host.begin_create(w, cx)))
                        .child(icon(ICON_PLUS).small())
                        .child("New workspace"),
                )
            })
            .when(self.active.is_some() && self.creating.is_none(), |row| {
                row.child(
                    icon_button_with("gallery-close", ICON_CLOSE, "Close (Esc)", Paint::quiet())
                        .on_click(cx.listener(|host, _, w, cx| host.close_gallery(w, cx))),
                )
            });
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .font_family(cx.theme().font_family.clone())
            .type_style(Type::Body)
            .text_color(text::primary())
            .bg(surface::canvas())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|host, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" && host.join.is_none() {
                    host.close_gallery(w, cx);
                }
            }))
            .child(
                div()
                    .id("workspace-gallery")
                    .w_full()
                    .max_w(px(1184.))
                    .h_full()
                    .overflow_y_scroll()
                    .px_8()
                    .py_8()
                    .child(
                        line()
                            .mb_5()
                            .justify_between()
                            .child(div().type_style(Type::Workspace).child("Workspaces"))
                            .child(actions),
                    )
                    .when_some(self.creating.as_ref(), |d, (input, _)| {
                        d.child(
                            line()
                                .mb_4()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Input::new(input).disabled(self.saving)),
                                )
                                .child(
                                    button("cancel-create-workspace", Paint::ghost())
                                        .disabled(self.saving)
                                        .on_click(
                                            cx.listener(|host, _, w, cx| host.close_gallery(w, cx)),
                                        )
                                        .child("Cancel"),
                                )
                                .child(
                                    button("save-workspace", Paint::primary())
                                        .disabled(self.saving)
                                        .on_click(cx.listener(|host, _, w, cx| host.create(w, cx)))
                                        .child(if self.saving { "Creating…" } else { "Create" }),
                                ),
                        )
                    })
                    .when_some(self.status.clone(), |d, status| {
                        d.child(
                            line()
                                .mb_4()
                                .child(icon(STATUS_PENDING).color(semantic::warning()))
                                .child(status)
                                .child(
                                    small_button("cancel-join-request", Paint::ghost())
                                        .on_click(cx.listener(|host, _, _, cx| {
                                            host.pending = None;
                                            host.status = None;
                                            cx.notify();
                                        }))
                                        .child("Cancel"),
                                ),
                        )
                    })
                    .when_some(self.error.clone(), |d, error| {
                        d.child(div().mb_4().text_color(semantic::error()).child(error))
                    })
                    .child(
                        div()
                            .grid()
                            .grid_cols(cols)
                            .gap_4()
                            .w_full()
                            .children(cards),
                    ),
            )
            .child(self.toasts.clone())
            .into_any_element()
    }
}
