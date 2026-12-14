//! The board: the project graph above the files of the selected project.

mod canvas;
mod category;
mod graph;
mod workspace;

use super::*;
use crate::{design::*, files::format_bytes};
use canvas::GraphUi;
pub use category::{FileCategory, categorize_file};
use workspace::RowCache;

#[derive(Default)]
pub struct BoardUi {
    pub editing_root: Option<(Entity<InputState>, Subscription)>,
    pub editing_exclusions: Option<(ProjectId, Entity<InputState>, Subscription)>,
    pub creating_file: Option<(ProjectId, Entity<InputState>, Subscription)>,
    pub active_category: Option<FileCategory>,
    graph: GraphUi,
    rows: RowCache,
}

impl View {
    /// People working in `project` right now, with the local user first.
    fn working_peers(&self, project: &Project) -> Vec<PeerId> {
        let mut peers = Vec::new();
        let local_here = self
            .editor
            .as_ref()
            .is_some_and(|e| e.project_id == project.id)
            || match self.screen {
                Screen::Board => self
                    .sync
                    .selected_project()
                    .is_some_and(|p| p.id == project.id),
                Screen::Users => false,
                Screen::Chat => self.current().project == Some(project.id),
            };
        if local_here {
            peers.push(self.peer);
        }
        for peer in self.changes.project_peers(&project.name) {
            if !peers.contains(&peer) {
                peers.push(peer);
            }
        }
        peers
    }

    /// Everyone who has contributed to `project` or is in it now, active people first.
    pub fn project_members(&self, project: &Project) -> Vec<Member> {
        let known = self
            .sync
            .contributors
            .get(&project.id)
            .map_or(&[][..], Vec::as_slice);
        members(self.working_peers(project), known)
    }

    /// Everyone in the workspace, online people first.
    pub fn workspace_members(&self) -> Vec<Member> {
        let mut online = vec![self.peer];
        for peer in self.changes.online_peers() {
            if !online.contains(&peer) {
                online.push(peer);
            }
        }
        let mut known = self.sync.known_peers.clone();
        if let Some(ws) = self.changes.workspace_state() {
            let local_pk = self.changes.local_public_key();
            for m in ws.active_members() {
                if local_pk != Some(m.public_key) {
                    let pid = m.public_key.peer_id();
                    if !known.contains(&pid) {
                        known.push(pid);
                    }
                }
            }
        }
        members(online, &known)
    }

    pub fn begin_edit_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.sync.workspace_name.clone();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Workspace name");
            s.set_value(current, window, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.commit_edit_root(window, cx),
            InputEvent::Blur => {
                this.board_ui.editing_root = None;
                cx.notify();
            }
            _ => {}
        });
        window.focus(&input.focus_handle(cx), cx);
        self.board_ui.editing_root = Some((input, sub));
        cx.notify();
    }

    pub fn commit_edit_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = self.board_ui.editing_root.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            cx.notify();
            return;
        }
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                db.set_workspace_name(&name)?;
                changes.wake();
                anyhow::Ok(())
            },
            |this, renamed, window, cx| {
                if let Err(e) = renamed {
                    this.error = Some(e.to_string());
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    pub fn toggle_create_file(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .board_ui
            .creating_file
            .as_ref()
            .is_some_and(|(id, _, _)| *id == project)
        {
            self.board_ui.creating_file = None;
            cx.notify();
            return;
        }
        self.board_ui.editing_exclusions = None;
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. notes.md or src/lib.rs"));
        let sub = cx.subscribe_in(&input, window, move |this, state, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let raw = state.read(cx).value().to_string();
                this.create_project_file(project, raw, window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.board_ui.creating_file = Some((project, input, sub));
        cx.notify();
    }

    pub fn toggle_edit_exclusions(
        &mut self,
        project: ProjectId,
        current: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .board_ui
            .editing_exclusions
            .as_ref()
            .is_some_and(|(id, _, _)| *id == project)
        {
            self.board_ui.editing_exclusions = None;
            cx.notify();
            return;
        }
        self.board_ui.creating_file = None;
        let csv = current.join(", ");
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(".git, target, node_modules");
            s.set_value(csv, window, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, move |this, state, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let raw = state.read(cx).value().to_string();
                this.save_project_exclusions(project, raw, window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.board_ui.editing_exclusions = Some((project, input, sub));
        cx.notify();
    }

    fn select_board_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self.sync.selected != Some(project) {
            self.sync.selected = Some(project);
            self.board_ui.editing_exclusions = None;
            self.board_ui.creating_file = None;
            self.board_ui.active_category = None;
            self.broadcast_activity(cx);
            cx.notify();
        }
    }

    fn jump_project_chat(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ch) = self
            .channels
            .iter()
            .find(|c| c.project == Some(project) && c.is_default)
            .map(|c| c.id)
        {
            self.screen = Screen::Chat;
            self.run(Command::Select(ch), window, cx);
        }
    }

    /// Settles layout that depends on the window before the board is built.
    pub fn prepare_board(&mut self, window: &mut Window, cx: &mut App) {
        self.board_ui
            .graph
            .prepare(self.sync.projects.len(), window, cx);
        self.prepare_rows();
    }

    pub fn board_view(&self, cx: &Context<Self>) -> Div {
        let has_projects = !self.sync.projects.is_empty();
        let collapsed = self.board_ui.graph.collapsed;
        let online: Vec<Member> = self
            .workspace_members()
            .into_iter()
            .filter(|m| m.active)
            .collect();
        let header =
            toolbar(metric::TOOLBAR)
                .child(breadcrumb(self.sync.workspace_name.clone(), None, "Board"))
                .child(div().flex_1())
                .child(avatar_stack(
                    "board-members",
                    online,
                    self.peer,
                    5,
                    metric::AVATAR,
                    surface::WORKSPACE,
                ))
                .when(has_projects, |bar| {
                    let (glyph, label) = if collapsed {
                        (ICON_PANEL_OPEN, "Show graph")
                    } else {
                        (ICON_PANEL_CLOSE, "Hide graph")
                    };
                    bar.child(icon_button("toggle-graph", glyph, label).ml_1().on_click(
                        cx.listener(|v, _, _, cx| {
                            v.board_ui.graph.collapsed ^= true;
                            cx.notify();
                        }),
                    ))
                })
                .child(
                    button("board-new-project", Paint::PRIMARY)
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.run(Command::Open(Kind::Project), w, cx);
                        }))
                        .child(icon(ICON_PLUS).small())
                        .child("New project"),
                );

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .when_some(self.error_bar(cx), |d, bar| {
                d.child(div().flex_none().px_3().py_2().child(bar))
            })
            .child(self.graph_canvas(cx))
            .when(has_projects, |d| {
                d.child(self.graph_divider(cx))
                    .child(self.project_workspace(cx))
            })
    }
}

fn members(active: Vec<PeerId>, known: &[PeerId]) -> Vec<Member> {
    let here = active.len();
    let mut members: Vec<Member> = active
        .into_iter()
        .map(|peer| Member { peer, active: true })
        .collect();
    for &peer in known {
        if !members[..here].iter().any(|m| m.peer == peer) {
            members.push(Member {
                peer,
                active: false,
            });
        }
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn members_list_active_people_first_and_everyone_once() {
        let [a, b, c] = [(); 3].map(|_| PeerId::generate());
        let list = members(vec![b], &[a, b, c]);
        assert_eq!(
            list.iter().map(|m| (m.peer, m.active)).collect::<Vec<_>>(),
            [(b, true), (a, false), (c, false)]
        );
        assert!(members(vec![], &[]).is_empty());
    }
}
