//! The board: the project graph above the files of the selected project.

mod canvas;
mod category;
mod graph;
mod pins;
mod workspace;

use super::*;
use crate::{
    design::*,
    files::format_bytes,
    panes::{Detail, Pane},
};
use canvas::GraphUi;
pub(crate) use canvas::project_menu;
pub use category::{FileCategory, categorize_file};
use workspace::RowCache;

struct ResizeL0;
struct ResizeL1;

/// What can be renamed right in the sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Channel(ChannelId),
    VoiceRoom(VoiceRoomId),
}

#[derive(Default)]
pub struct BoardUi {
    pub editing_root: Option<(Entity<InputState>, Subscription)>,
    pub editing_project: Option<(ProjectId, Entity<InputState>, Subscription)>,
    pub editing_name: Option<(Named, Entity<InputState>, Subscription)>,
    pub editing_exclusions: Option<(ProjectId, Entity<InputState>, Subscription)>,
    pub creating_file: Option<(ProjectId, Entity<InputState>, Subscription)>,
    pub editing_file: Option<(ProjectId, String, Entity<InputState>, Subscription)>,
    pub active_category: Option<FileCategory>,
    keys: Option<FocusHandle>,
    graph: GraphUi,
    rows: RowCache,
}

impl BoardUi {
    pub fn files_scroll(&self) -> UniformListScrollHandle {
        self.rows.scroll.clone()
    }
}

impl View {
    /// The one project the local user is in, by what is on screen. An editor
    /// kept open behind something else does not count.
    pub fn visible_project(&self) -> Option<&Project> {
        let id = match self.screen {
            Screen::Board => match (self.panes.detail, &self.editor) {
                (Some(Detail::File), Some(editor)) => Some(editor.project_id),
                (Some(Detail::Chat), _) => self.sync.selected.or(self.current().project),
                _ => self.sync.selected,
            },
            Screen::Chat => self.current().project,
            Screen::Users | Screen::Settings | Screen::Voice => None,
        };
        self.sync.project(id?)
    }

    /// People working in `project` right now, with the local user first.
    fn working_peers(&self, project: &Project) -> Vec<PeerId> {
        let mut peers = Vec::new();
        if self.visible_project().is_some_and(|p| p.id == project.id) {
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
        members(self.working_peers(project), known, |peer, active| {
            self.member(peer, active)
        })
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
        let local_uid = self.changes.local_user_id();
        for uid in self.changes.active_member_user_ids() {
            if local_uid != Some(uid) {
                let pid = uid.peer_id();
                if !known.contains(&pid) {
                    known.push(pid);
                }
            }
        }
        members(online, &known, |peer, active| self.member(peer, active))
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

    pub fn begin_edit_project(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.sync.project(project) else {
            return;
        };
        let current = found.name.clone();
        self.select_board_project(project, window, cx);
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Project name");
            s.set_value(current, window, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, move |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.commit_edit_project(window, cx),
            InputEvent::Blur => {
                if this
                    .board_ui
                    .editing_project
                    .as_ref()
                    .is_some_and(|(id, _, _)| *id == project)
                {
                    this.board_ui.editing_project = None;
                }
                cx.notify();
            }
            _ => {}
        });
        window.focus(&input.focus_handle(cx), cx);
        self.board_ui.editing_project = Some((project, input, sub));
        cx.notify();
    }

    pub fn commit_edit_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, input, _)) = self.board_ui.editing_project.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if name.is_empty()
            || self
                .sync
                .project(project)
                .is_some_and(|p| p.name == name)
        {
            cx.notify();
            return;
        }
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                db.rename_project(project, &name)?;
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

    /// The name of something in the sidebar, if that is its own. A project's channel is
    /// renamed with its project, and the workspace default is General.
    fn own_name(&self, item: Named) -> Option<&str> {
        match item {
            Named::Channel(id) => self
                .channels
                .iter()
                .find(|c| c.id == id && c.project.is_none() && !c.is_default)
                .map(|c| c.name.as_str()),
            Named::VoiceRoom(id) => self
                .voice_rooms
                .iter()
                .find(|room| room.id == id)
                .map(|room| room.name.as_str()),
        }
    }

    pub fn begin_rename(&mut self, item: Named, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.own_name(item).map(str::to_owned) else {
            return;
        };
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Channel name");
            s.set_value(current, window, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, move |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
            InputEvent::Blur => {
                this.board_ui
                    .editing_name
                    .take_if(|(editing, _, _)| *editing == item);
                cx.notify();
            }
            _ => {}
        });
        window.focus(&input.focus_handle(cx), cx);
        self.board_ui.editing_name = Some((item, input, sub));
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((item, input, _)) = self.board_ui.editing_name.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        // It may have been deleted meanwhile.
        if name.is_empty() || self.own_name(item).is_none_or(|current| current == name) {
            cx.notify();
            return;
        }
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                match item {
                    Named::Channel(id) => db.rename_channel(id, &name)?,
                    Named::VoiceRoom(id) => {
                        db.rename_voice_room(id, &name)?;
                    }
                }
                changes.wake();
                anyhow::Ok(())
            },
            |this, renamed, window, cx| {
                if let Err(e) = renamed {
                    let message = if e.to_string().contains("UNIQUE constraint failed") {
                        "That name is already in use".to_owned()
                    } else {
                        e.to_string()
                    };
                    this.error = Some(message);
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Asks before deleting a workspace channel for everyone. Its messages
    /// stay in the journal on every peer, as with deleted projects.
    pub fn delete_channel(
        &mut self,
        channel: ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.channels.iter().find(|c| c.id == channel) else {
            return;
        };
        let name = found.name.clone();
        confirm_alert(
            window,
            cx,
            format!("Delete {name} for everyone?"),
            Some("Its messages stay in the journal.".into()),
            "Delete",
            true,
            move |v, w, cx| v.delete_channel_now(channel, w, cx),
        );
    }

    fn delete_channel_now(
        &mut self,
        channel: ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.channels.iter().any(|c| c.id == channel) {
            return;
        }
        let fallback = if self.active == channel || self.opening == Some(channel) {
            self.channels
                .iter()
                .find(|c| c.project.is_none() && c.is_default)
                .or_else(|| self.channels.iter().find(|c| c.project.is_none()))
                .map(|c| c.id)
        } else {
            None
        };
        self.board_ui
            .editing_name
            .take_if(|(editing, _, _)| *editing == Named::Channel(channel));
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                if db.delete_channel(channel)? {
                    changes.wake();
                }
                Ok(())
            },
            move |this, deleted, window, cx| {
                if let Err(e) = deleted {
                    this.error = Some(format!("Could not delete channel: {e}"));
                }
                if let Some(channel) = fallback {
                    this.active = channel;
                    this.opening = None;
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

    pub fn begin_edit_file(
        &mut self,
        project: ProjectId,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("File name");
            s.set_value(name, window, cx);
            s
        });
        let edited = input.entity_id();
        let sub = cx.subscribe_in(&input, window, move |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.commit_edit_file(window, cx),
            InputEvent::Blur => {
                if this
                    .board_ui
                    .editing_file
                    .as_ref()
                    .is_some_and(|(_, _, input, _)| input.entity_id() == edited)
                {
                    this.board_ui.editing_file = None;
                }
                cx.notify();
            }
            _ => {}
        });
        window.focus(&input.focus_handle(cx), cx);
        self.board_ui.editing_file = Some((project, path, input, sub));
        cx.notify();
    }

    /// Has the board hear the keys that no text field takes.
    pub fn take_board_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = self.board_ui.keys.get_or_insert_with(|| cx.focus_handle());
        window.focus(keys, cx);
    }

    fn board_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A text field that was clicked has the keys by now.
        if !window.default_prevented() {
            self.take_board_keys(window, cx);
        }
    }

    pub fn commit_edit_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, path, input, _)) = self.board_ui.editing_file.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if !name.is_empty() {
            self.rename_project_file(project, path, &name, window, cx);
        }
        self.take_board_keys(window, cx);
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

    pub(super) fn sync_project_chat_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.detail != Some(Detail::Chat) {
            return;
        }
        let Some(pid) = self.sync.selected else {
            return;
        };
        let target = self.target();
        let belongs = self
            .channels
            .iter()
            .find(|c| c.id == target)
            .is_some_and(|c| c.project == Some(pid));
        if belongs {
            self.clear_channel_notification(target, cx);
            return;
        }
        if let Some(ch) = self
            .channels
            .iter()
            .find(|c| c.project == Some(pid) && c.is_default)
            .map(|c| c.id)
        {
            self.open_channel(ch, window, cx);
            self.clear_channel_notification(ch, cx);
        }
    }

    pub fn select_board_project(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.screen = Screen::Board;
        let changed = self.sync.selected != Some(project);
        if changed {
            self.opening_file = None;
            self.sync.selected = Some(project);
            self.board_ui.editing_project = None;
            self.board_ui.editing_exclusions = None;
            self.board_ui.creating_file = None;
            self.board_ui.active_category = None;
            if self.panes.detail == Some(Detail::File)
                && self.editor.as_ref().is_some_and(|e| e.project_id != project)
            {
                self.panes.detail = None;
            }
        }
        self.panes.active = Pane::L1;
        self.sync_project_chat_detail(window, cx);
        cx.notify();
    }

    pub fn close_project_pane(&mut self, cx: &mut Context<Self>) {
        self.opening_file = None;
        let closing = self.sync.selected.take();
        self.board_ui.editing_project = None;
        self.board_ui.editing_exclusions = None;
        self.board_ui.creating_file = None;
        self.board_ui.active_category = None;
        if let Some(pid) = closing {
            match self.panes.detail {
                Some(Detail::File) => {
                    self.panes.detail = None;
                }
                Some(Detail::Chat) if self.current().project == Some(pid) => {
                    self.panes.detail = None;
                    self.inspector = None;
                }
                _ => {}
            }
        }
        self.panes.active = Pane::L0;
        cx.notify();
    }

    pub fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.opening_file = None;
        self.stop_typing(cx);
        self.panes.detail = None;
        self.inspector = None;
        self.panes.active = if self.sync.selected.is_some() {
            Pane::L1
        } else {
            Pane::L0
        };
        cx.notify();
    }

    pub fn jump_project_chat(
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
            self.run(Command::Select(ch), window, cx);
        }
    }

    /// Settles pane and graph layout that depend on the window before the frame is built.
    pub fn prepare_board(&mut self, window: &mut Window, _cx: &mut App) {
        let viewport = window.viewport_size();
        let tray = 2. * panes::TRAY_INSET;
        // The sidebar sheet also sits a tray inset in from the left edge.
        let main_width =
            (f32::from(viewport.width) - metric::SIDEBAR - tray - panes::TRAY_INSET).max(1.);
        let maximized = window.is_maximized();
        let l1_open = self.sync.selected.is_some();
        self.panes.prepare(main_width, maximized, l1_open);
        let l0_width = self.panes.layout.l0.unwrap_or(main_width);
        let l0_height = (f32::from(viewport.height) - metric::TOOLBAR - tray).max(1.);
        let tree = self.pin_tree();
        self.board_ui.graph.prepare(tree, l0_width, l0_height);
        self.prepare_rows();
    }

    pub(super) fn l2_toolbar(&self, active: bool, cx: &Context<Self>) -> Div {
        let show_back = self.panes.layout.l1.is_none() && self.panes.layout.l0.is_none();
        toolbar(if active {
            surface::pane_l2_active()
        } else {
            surface::pane_l2_inactive()
        })
        .rounded_tl(radius::PANE_INNER)
        .rounded_tr(radius::PANE_INNER)
        .pl_4()
        .pr_3()
        .when(show_back, |bar| {
            bar.child(
                icon_button_small("l2-back", ICON_CHEVRON_LEFT, "Back", Paint::quiet()).on_click(
                    cx.listener(|v, _, _, cx| {
                        v.panes.active = if v.sync.selected.is_some() {
                            Pane::L1
                        } else {
                            Pane::L0
                        };
                        cx.notify();
                    }),
                ),
            )
        })
    }

    pub(super) fn l2_mode_switcher(&self, cx: &Context<Self>) -> Div {
        let current = self.panes.detail;
        let has_file = self.editor.is_some();
        let compact = self.panes.layout.l2.is_some_and(|w| w < 490.);
        let selected_project = self.sync.selected_project().map(|p| p.id);
        let tab = |id: &'static str, glyph: Glyph, label: &'static str, selected: bool| {
            control(id, Paint::quiet())
                .selected(selected, Paint::selected())
                .role(Role::Button)
                .h(px(metric::CONTROL_SMALL))
                .px(px(7.))
                .gap(px(5.))
                .rounded(radius::CONTROL)
                .type_style(Type::Label)
                .child(
                    icon(glyph)
                        .small()
                        .color(if selected { accent::base() } else { text::muted() }),
                )
                .when(compact, |tab| tab.tip(label).aria_label(label))
                .when(!compact, |tab| tab.child(label))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(radius::BUTTON)
            .bg(surface::pane_l1_inactive())
            .border_1()
            .border_color(border::subtle())
            .when(has_file, |d| {
                d.child(
                    tab("l2-tab-file", ICON_FILE_CODE, "File", current == Some(Detail::File))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.panes.detail = Some(Detail::File);
                            v.panes.active = Pane::L2;
                            cx.notify();
                        })),
                )
            })
            .child(
                tab("l2-tab-chat", ICON_CHAT, "Chat", current == Some(Detail::Chat)).on_click(
                    cx.listener(move |v, _, w, cx| {
                        if let Some(pid) = selected_project {
                            if v.current().project != Some(pid) {
                                v.jump_project_chat(pid, w, cx);
                                return;
                            }
                        }
                        v.panes.detail = Some(Detail::Chat);
                        v.panes.active = Pane::L2;
                        let target = v.target();
                        v.clear_channel_notification(target, cx);
                        cx.notify();
                    }),
                ),
            )
            .child(
                tab(
                    "l2-tab-agent-chat",
                    ICON_SPARKLES,
                    "Agent",
                    current == Some(Detail::AgentChat),
                )
                .on_click(cx.listener(|v, _, w, cx| v.open_agent_chat(w, cx))),
            )
    }

    pub fn board_view(&self, window: &Window, cx: &Context<Self>) -> Div {
        let layout = self.panes.layout;
        let origin = self.panes.main_origin.clone();

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .bg(surface::app())
            .child(
                canvas(
                    move |bounds, _, _| origin.set(bounds.origin),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(
                self.board_ui
                    .keys
                    .as_ref()
                    .map(|keys| div().absolute().size_0().track_focus(keys)),
            )
            .when_some(layout.l0, |d, w| {
                let is_last = layout.l1.is_none() && layout.l2.is_none();
                d.child(self.l0_pane(w, is_last, cx))
            })
            .when(
                layout.l0.is_some() && (layout.l1.is_some() || layout.l2.is_some()),
                |d| d.child(self.pane_divider_l0(cx)),
            )
            .when_some(layout.l1, |d, w| {
                let is_last = layout.l2.is_none();
                d.child(self.l1_pane(w, is_last, cx))
            })
            .when(layout.l1.is_some() && layout.l2.is_some(), |d| {
                d.child(self.pane_divider_l1(cx))
            })
            .when_some(layout.l2, |d, _| d.child(self.l2_pane(window, cx)))
    }

    fn l0_pane(&self, width: f32, fill: bool, cx: &Context<Self>) -> Div {
        let active = self.panes.active == Pane::L0;
        let online: Vec<Member> = self
            .workspace_members()
            .into_iter()
            .filter(|m| m.active)
            .collect();
        let bar_bg = if active {
            surface::pane_l0_bar_active()
        } else {
            surface::pane_l0_bar()
        };
        let header = toolbar(bar_bg)
            .rounded_tl(radius::PANE_INNER)
            .rounded_tr(radius::PANE_INNER)
            .pl_4()
            .pr_3()
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active {
                        text::primary()
                    } else {
                        text::secondary()
                    })
                    .child(icon(ICON_BOARD).color(accent::base()))
                    .when(width >= 300., |d| d.child("Board")),
            )
            .when(self.graph_has_nodes(), |bar| {
                bar.child(self.canvas_controls(cx))
            })
            .child(div().flex_1())
            .when(width >= 530., |bar| {
                bar.child(avatar_stack(
                    "board-members",
                    online,
                    self.peer,
                    4,
                    metric::AVATAR,
                    bar_bg,
                ))
            })
            .child(if width >= 390. {
                button("board-new-project", Paint::primary())
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.run(Command::Open(Kind::Project), w, cx);
                    }))
                    .child(icon(ICON_PLUS).small())
                    .child("New project")
            } else {
                icon_button_with(
                    "board-new-project",
                    ICON_PLUS,
                    "New project",
                    Paint::primary(),
                )
                .on_click(cx.listener(|v, _, w, cx| {
                    v.run(Command::Open(Kind::Project), w, cx);
                }))
            });

        div()
            .relative()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(radius::PANE)
            .border_1()
            .border_color(if active {
                border::pane_active()
            } else {
                border::pane_inactive()
            })
            .bg(if active {
                surface::pane_l0_active()
            } else {
                surface::pane_l0_inactive()
            })
            .map(|d| if fill { d.flex_1() } else { d.flex_none().w(px(width)) })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, w, cx| {
                    v.board_clicked(w, cx);
                    if v.panes.active != Pane::L0 {
                        v.panes.active = Pane::L0;
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .when_some(self.error_bar(cx), |d, bar| {
                d.child(div().flex_none().px_3().py_2().child(bar))
            })
            .child(self.graph_canvas(active, cx))
    }

    fn l1_pane(&self, width: f32, fill: bool, cx: &Context<Self>) -> Div {
        let active = self.panes.active == Pane::L1;
        let bg = if active {
            surface::pane_l1_active()
        } else {
            surface::pane_l1_inactive()
        };
        div()
            .relative()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(radius::PANE)
            .border_1()
            .border_color(if active {
                border::pane_active()
            } else {
                border::pane_inactive()
            })
            .bg(bg)
            .map(|d| if fill { d.flex_1() } else { d.flex_none().w(px(width)) })
            .on_any_mouse_down(cx.listener(|v, _, w, cx| {
                v.board_clicked(w, cx);
                if v.panes.active != Pane::L1 {
                    v.panes.active = Pane::L1;
                    cx.notify();
                }
            }))
            .child(self.project_workspace(active, width, cx))
    }

    fn l2_pane(&self, window: &Window, cx: &Context<Self>) -> Div {
        let active = self.panes.active == Pane::L2;
        let bg = if active {
            surface::pane_l2_active()
        } else {
            surface::pane_l2_inactive()
        };
        let content = match self.panes.detail {
            Some(Detail::File) => self.editor_pane(active, cx),
            Some(Detail::Chat) => div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .child(self.chat_view(active, true, window, cx))
                .children(self.inspector_panel(cx)),
            Some(Detail::AgentChat) => self.agent_chat_view(window, cx),
            None => div(),
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(radius::PANE)
            .border_1()
            .border_color(if active {
                border::pane_active()
            } else {
                border::pane_inactive()
            })
            .bg(bg)
            .on_any_mouse_down(cx.listener(|v, _, _, cx| {
                if v.panes.active != Pane::L2 {
                    v.panes.active = Pane::L2;
                    cx.notify();
                }
            }))
            .child(content)
    }

    fn pane_divider_l0(&self, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("resize-l0")
            .group("pane-div-l0")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(panes::PANE_GAP))
            .h_full()
            .cursor_col_resize()
            .on_drag(ResizeL0, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(|v, e: &DragMoveEvent<ResizeL0>, _, cx| {
                v.panes.resize_l0(e.event.position);
                cx.notify();
            }))
            .on_click(cx.listener(|v, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    v.panes.l0_width = None;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .w(px(2.))
                    .h(px(36.))
                    .rounded_full()
                    .bg(wash::none())
                    .group_hover("pane-div-l0", |s| s.bg(border::strong())),
            )
    }

    fn pane_divider_l1(&self, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("resize-l1")
            .group("pane-div-l1")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(panes::PANE_GAP))
            .h_full()
            .cursor_col_resize()
            .on_drag(ResizeL1, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(|v, e: &DragMoveEvent<ResizeL1>, _, cx| {
                v.panes.resize_l1(e.event.position);
                cx.notify();
            }))
            .on_click(cx.listener(|v, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    v.panes.l1_width = None;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .w(px(2.))
                    .h(px(36.))
                    .rounded_full()
                    .bg(wash::none())
                    .group_hover("pane-div-l1", |s| s.bg(border::strong())),
            )
    }
}

/// Lists each person once, however many devices they use, active ones first.
fn members(
    active: Vec<PeerId>,
    known: &[PeerId],
    member: impl Fn(PeerId, bool) -> Member,
) -> Vec<Member> {
    let mut seen = std::collections::HashSet::new();
    active
        .into_iter()
        .map(|peer| (peer, true))
        .chain(known.iter().map(|&peer| (peer, false)))
        .map(|(peer, active)| member(peer, active))
        .filter(|m| seen.insert(m.identity))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn members_list_active_people_first_and_everyone_once() {
        let [a, b, c] = [(); 3].map(|_| PeerId::generate());
        let anonymous = |peer, active| Member::new(peer, peer, active, None);
        let list = members(vec![b], &[a, b, c], anonymous);
        assert_eq!(
            list.iter().map(|m| (m.peer, m.active)).collect::<Vec<_>>(),
            [(b, true), (a, false), (c, false)]
        );
        assert!(members(vec![], &[], anonymous).is_empty());
        // `a` and `b` are two devices of one person, who is active on one.
        let shared = |peer, active| Member::new(peer, if peer == b { a } else { peer }, active, None);
        let list = members(vec![b], &[a, c], shared);
        assert_eq!(
            list.iter().map(|m| (m.peer, m.active)).collect::<Vec<_>>(),
            [(b, true), (c, false)]
        );
    }
}
