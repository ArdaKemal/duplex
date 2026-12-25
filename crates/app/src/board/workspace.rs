//! Files of the selected project: its toolbar, category filters, list and empty state.

use super::*;
use duplex_chat::{ProjectFile, Resolution};
use gpui_component::menu::{ContextMenuExt, PopupMenu};
use std::{ops::Range, path::Path};

/// Below this pane width, rows hide size and hash columns to keep names readable.
const COMPACT_WIDTH: f32 = 480.;
const SIZE_WIDTH: f32 = 72.;
const HASH_WIDTH: f32 = 72.;
const STATUS_WIDTH: f32 = 84.;

#[derive(Clone, Copy)]
enum Row {
    Section(FileCategory),
    File(usize, FileCategory),
}

/// The list as it is displayed, rebuilt only when the files or the filter change.
#[derive(Default)]
pub struct RowCache {
    key: Option<(u64, ProjectId, Option<FileCategory>)>,
    rows: Vec<Row>,
    counts: [usize; FileCategory::ALL.len()],
    pub(super) scroll: UniformListScrollHandle,
}

impl RowCache {
    fn rebuild(&mut self, files: &[ProjectFile], filter: Option<FileCategory>) {
        let mut groups: [Vec<usize>; FileCategory::ALL.len()] = Default::default();
        for (i, file) in files.iter().enumerate().filter(|(_, f)| !f.deleted) {
            groups[categorize_file(&file.path) as usize].push(i);
        }
        self.counts = std::array::from_fn(|i| groups[i].len());
        self.rows.clear();
        for (category, group) in FileCategory::ALL.into_iter().zip(&groups) {
            if group.is_empty() || filter.is_some_and(|f| f != category) {
                continue;
            }
            // The active filter already names its section.
            if filter.is_none() {
                self.rows.push(Row::Section(category));
            }
            self.rows
                .extend(group.iter().map(|&i| Row::File(i, category)));
        }
    }
}

impl View {
    pub(super) fn prepare_rows(&mut self) {
        let Some(project) = self.sync.selected_project().map(|p| p.id) else {
            return;
        };
        let files = self.sync.files.get(&project).map_or(&[][..], Vec::as_slice);
        let ui = &mut self.board_ui;
        let key = (self.sync.revision, project, ui.active_category);
        if ui.rows.key == Some(key) {
            return;
        }
        ui.rows.rebuild(files, ui.active_category);
        // The last file of the filtered kind can disappear while the filter is on.
        if ui
            .active_category
            .is_some_and(|c| ui.rows.counts[c as usize] == 0)
        {
            ui.active_category = None;
            ui.rows.rebuild(files, None);
        }
        if ui
            .rows
            .key
            .is_none_or(|(_, p, c)| (p, c) != (project, ui.active_category))
        {
            ui.rows.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        ui.rows.key = Some((self.sync.revision, project, ui.active_category));
    }

    pub(super) fn project_workspace(&self, active: bool, width: f32, cx: &Context<Self>) -> Div {
        let Some(project) = self.sync.selected_project() else {
            return div();
        };
        let empty = self.sync.stats(project.id).files == 0;
        let compact = width < COMPACT_WIDTH;
        let bg = if active {
            surface::pane_l1_active()
        } else {
            surface::pane_l1_inactive()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.file_toolbar(project, active, width, empty, bg, cx))
            .children(self.create_file_bar(project.id, cx))
            .children(self.exclusions_bar(project.id, cx))
            .children(self.pinned_section(project.id, cx))
            .when(!empty, |d| d.child(self.category_filters(cx)))
            .child({
                let id = project.id;
                let view = cx.weak_entity();
                div()
                    .id("project-body")
                    .group("project-drop")
                    .on_drop(cx.listener(move |v, dropped: &ExternalPaths, w, cx| {
                        let files = dropped.paths().iter().filter(|p| p.is_file());
                        let files: Vec<_> = files.cloned().collect();
                        if !files.is_empty() {
                            v.import_dropped_project_files(id, files, w, cx);
                        }
                    }))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(if empty {
                        self.empty_project(project.id, cx).into_any_element()
                    } else {
                        self.file_list(compact, bg, cx)
                    })
                    .child(drop_overlay(
                        "project-drop",
                        format!("Add to {}", project.name),
                    ))
                    .context_menu(move |menu, _, _| project_area_menu(menu, id, &view))
            })
    }

    fn file_toolbar(
        &self,
        project: &Project,
        active: bool,
        width: f32,
        empty: bool,
        bg: Rgba,
        cx: &Context<Self>,
    ) -> Div {
        let id = project.id;
        let exclusions = project.exclusions.clone();
        let ignoring = self
            .board_ui
            .editing_exclusions
            .as_ref()
            .is_some_and(|(p, _, _)| *p == id);
        let chat_open = self.panes.detail == Some(Detail::Chat)
            && self.current().project == Some(id);
        let agent_open = self.panes.detail == Some(Detail::AgentChat);
        let show_back = self.panes.layout.l0.is_none();
        let wide = width >= 480.;
        let stacked = width < if show_back { 420. } else { 390. };
        let editing = match &self.board_ui.editing_project {
            Some((pid, input, _)) if *pid == id => Some(input.clone()),
            _ => None,
        };
        let name_field = match editing {
            Some(input) => div()
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .flex()
                .items_center()
                .mx(px(-5.))
                .rounded(radius::CONTROL)
                .bg(surface::canvas())
                .child(
                    Input::new(&input)
                        .appearance(false)
                        .type_style(Type::Nav),
                )
                .into_any_element(),
            None => {
                let view = cx.weak_entity();
                div()
                    .id("edit-project-name")
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .tip("Rename project")
                    .on_click(cx.listener(move |v, _, w, cx| v.begin_edit_project(id, w, cx)))
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active { text::primary() } else { text::secondary() })
                    .child(project.name.clone())
                    .context_menu(move |menu, _, _| project_menu(menu, id, &view))
                    .into_any_element()
            }
        };
        let title = toolbar(bg)
            .rounded_tl(radius::PANE_INNER)
            .rounded_tr(radius::PANE_INNER)
            .pl_4()
            .pr_3()
            .when(show_back, |bar| {
                bar.child(
                    icon_button_small("l1-back", ICON_CHEVRON_LEFT, "Show board", Paint::quiet())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.panes.active = Pane::L0;
                            cx.notify();
                        })),
                )
            })
            .child(project_badge(project_identity(&project.name), 28.))
            .child(name_field)
            .when(self.worker.read(cx).watching.folder_missing(id), |bar| {
                bar.child(status(Status::Pending, "Folder missing", 1.))
            })
            .when(width >= 560., |bar| {
                // Only people currently inside the project, as on the cards.
                let members: Vec<Member> = self
                    .project_members(project)
                    .into_iter()
                    .filter(|m| m.active)
                    .collect();
                bar.child(
                    avatar_stack(
                        "project-members",
                        members,
                        self.peer,
                        4,
                        metric::AVATAR,
                        bg,
                    )
                    .ml_1(),
                )
            })
            .child(div().flex_1());
        let actions = line()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(2.))
                    .child(
                        icon_button_small("open-folder", ICON_FOLDER, "Open folder", Paint::quiet())
                            .on_click(cx.listener(move |v, _, _, cx| v.open_project_folder(id, cx))),
                    )
                    .child(
                        icon_button_small("rescan-folder", ICON_REFRESH, "Rescan files", Paint::quiet())
                            .on_click(cx.listener(move |v, _, _, cx| v.rescan_project(id, cx))),
                    )
                    .child(
                        icon_button_small(
                            "toggle-exclusions",
                            ICON_IGNORE,
                            "Ignored files",
                            Paint::quiet(),
                        )
                        .selected(ignoring, Paint::selected())
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.toggle_edit_exclusions(id, exclusions.clone(), w, cx);
                        })),
                    ),
            )
            .child(divider_vertical())
            .child(
                icon_button_small("open-proj-chat", ICON_CHAT, "Project chat", Paint::ghost())
                    .selected(chat_open, Paint::selected())
                    .on_click(cx.listener(move |v, _, w, cx| v.jump_project_chat(id, w, cx))),
            )
            .child(
                icon_button_small("open-agent-chat", ICON_SPARKLES, "Agent chat", Paint::ghost())
                    .selected(agent_open, Paint::selected())
                    .on_click(cx.listener(|v, _, w, cx| v.open_agent_chat(w, cx))),
            )
            .when(stacked, |row| row.child(div().flex_1()))
            .child(if wide {
                button(
                    "new-project-file",
                    if empty { Paint::ghost() } else { Paint::tonal() },
                )
                .on_click(cx.listener(move |v, _, w, cx| v.toggle_create_file(id, w, cx)))
                .child(icon(ICON_PLUS).small())
                .child("New file")
            } else {
                icon_button_with(
                    "new-project-file",
                    ICON_PLUS,
                    "New file",
                    if empty { Paint::ghost() } else { Paint::tonal() },
                )
                .on_click(cx.listener(move |v, _, w, cx| v.toggle_create_file(id, w, cx)))
            });
        let close = icon_button_small(
            "close-project-pane",
            ICON_CLOSE,
            "Close project",
            Paint::quiet(),
        )
        .on_click(cx.listener(|v, _, _, cx| v.close_project_pane(cx)));
        if stacked {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .child(title.child(close))
                .child(
                    actions
                        .h(px(metric::TOOLBAR_SECONDARY))
                        .px_3()
                        .gap_3()
                        .border_b_1()
                        .border_color(border::subtle()),
                )
        } else {
            title.child(actions).child(close)
        }
    }

    fn create_file_bar(&self, project: ProjectId, cx: &Context<Self>) -> Option<Div> {
        let (_, input, _) = self
            .board_ui
            .creating_file
            .as_ref()
            .filter(|(id, _, _)| *id == project)?;
        let name = input.clone();
        Some(inline_form(
            CAT_DOCS,
            input,
            button("confirm-new-file", Paint::tonal())
                .on_click(cx.listener(move |v, _, w, cx| {
                    let raw = name.read(cx).value().to_string();
                    v.create_project_file(project, raw, w, cx);
                }))
                .child("Create"),
            icon_button("cancel-new-file", ICON_CLOSE, "Cancel").on_click(cx.listener(
                |v, _, _, cx| {
                    v.board_ui.creating_file = None;
                    cx.notify();
                },
            )),
        ))
    }

    fn exclusions_bar(&self, project: ProjectId, cx: &Context<Self>) -> Option<Div> {
        let (_, input, _) = self
            .board_ui
            .editing_exclusions
            .as_ref()
            .filter(|(id, _, _)| *id == project)?;
        let patterns = input.clone();
        Some(inline_form(
            ICON_IGNORE,
            input,
            button("save-exclusions", Paint::tonal())
                .on_click(cx.listener(move |v, _, w, cx| {
                    let raw = patterns.read(cx).value().to_string();
                    v.save_project_exclusions(project, raw, w, cx);
                }))
                .child("Apply"),
            icon_button("cancel-exclusions", ICON_CLOSE, "Cancel").on_click(cx.listener(
                |v, _, _, cx| {
                    v.board_ui.editing_exclusions = None;
                    cx.notify();
                },
            )),
        ))
    }

    fn category_filters(&self, cx: &Context<Self>) -> Div {
        let active = self.board_ui.active_category;
        let counts = self.board_ui.rows.counts;
        let chip = |id: usize, category: Option<FileCategory>, count: usize| {
            let selected = active == category;
            control(("category", id), Paint::ghost())
                .selected(selected, Paint::selected())
                .role(Role::Button)
                .flex_none()
                .h(px(metric::CONTROL_SMALL))
                .px(px(7.))
                .gap(px(6.))
                .rounded(radius::CONTROL)
                .type_style(Type::Label)
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.board_ui.active_category = if selected { None } else { category };
                    cx.notify();
                }))
                .children(category.map(|c| {
                    icon(c.icon())
                        .small()
                        .color(if selected { accent::base() } else { c.color() })
                }))
                .child(category.map_or("All", FileCategory::label))
                .child(
                    div()
                        .text_color(if selected {
                            text::secondary()
                        } else {
                            text::muted()
                        })
                        .child(count.to_string()),
                )
        };
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .gap_1()
            // Chip padding sits outside the 20 px text margin, so labels line up with the title.
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(border::subtle())
            .child(chip(0, None, counts.iter().sum()))
            .children(
                FileCategory::ALL
                    .into_iter()
                    .filter(|c| counts[*c as usize] > 0)
                    .map(|c| chip(c as usize + 1, Some(c), counts[c as usize])),
            )
    }

    fn empty_project(&self, project: ProjectId, cx: &Context<Self>) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            // Optical center, slightly above the measured one.
            .pb_5()
            .child(
                div()
                    .relative()
                    .flex_none()
                    .size(px(64.))
                    .child(icon(EMPTY_FOLDER).sized(64.).color(mix(
                        border::strong(),
                        text::muted(),
                        0.45,
                    )))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(icon(EMPTY_FOLDER_ACCENT).sized(64.).color(accent::base())),
                    ),
            )
            .child(
                div()
                    .mt_4()
                    .type_style(Type::Workspace)
                    .text_color(text::primary())
                    .child("This project is empty"),
            )
            .child(
                div()
                    .mt_1()
                    .px_4()
                    .text_center()
                    .type_style(Type::Body)
                    .text_color(text::secondary())
                    .child("Drop files here or open a folder to get started."),
            )
            .child(
                line()
                    .mt_4()
                    // The open form already asks for the file.
                    .when(self.board_ui.creating_file.is_none(), |d| {
                        d.child(
                            button("empty-create-file", Paint::tonal())
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.toggle_create_file(project, w, cx);
                                }))
                                .child(icon(ICON_PLUS).small())
                                .child("New file"),
                        )
                    })
                    .child(
                        button("empty-open-folder", Paint::secondary())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.open_project_folder(project, cx);
                            }))
                            .child(icon(ICON_FOLDER).small())
                            .child("Open folder"),
                    ),
            )
    }

    fn file_list(&self, compact: bool, bg: Rgba, cx: &Context<Self>) -> AnyElement {
        let cache = &self.board_ui.rows;
        let rows = uniform_list(
            "project-files",
            cache.rows.len(),
            cx.processor(move |v, range: Range<usize>, _, cx| {
                range
                    .map(|i| v.file_list_row(i, compact, bg, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&cache.scroll)
        .size_full()
        .px_3()
        .pb_3();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(rows)
            .child(self.files_scrollbar.clone())
            .into_any_element()
    }

    fn file_list_row(&self, index: usize, compact: bool, bg: Rgba, cx: &Context<Self>) -> AnyElement {
        let Some(project) = self.sync.selected_project() else {
            return Empty.into_any_element();
        };
        match self.board_ui.rows.rows.get(index) {
            Some(&Row::Section(category)) => section_row(category).into_any_element(),
            Some(&Row::File(file, category)) => self
                .sync
                .files
                .get(&project.id)
                .and_then(|files| files.get(file))
                .map(|file| self.project_file_row(index, project, file, category, compact, bg, cx))
                .unwrap_or_else(|| Empty.into_any_element()),
            None => Empty.into_any_element(),
        }
    }

    fn project_file_row(
        &self,
        index: usize,
        project: &Project,
        file: &ProjectFile,
        category: FileCategory,
        compact: bool,
        bg: Rgba,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = project.id;
        let path = Path::new(&file.path);
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&file.path)
            .to_owned();
        let folder = path
            .parent()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let open = self.panes.detail == Some(Detail::File)
            && self
                .editor
                .as_ref()
                .is_some_and(|e| e.project_id == id && e.path == file.path);
        let conflict = file.conflict.is_some();
        let meta = if open { text::secondary() } else { text::muted() };
        let column = |width: f32| {
            div()
                .flex_none()
                .w(px(width))
                .type_style(Type::Meta)
                .text_color(meta)
        };
        // Replaces the row, whose press handling would fight the input.
        if let Some((pid, path, input, _)) = &self.board_ui.editing_file
            && *pid == id
            && *path == file.path
        {
            return line()
                .h(px(metric::ROW))
                .w_full()
                .px(px(7.))
                .gap_2()
                .rounded(radius::NAV)
                .when(open, |row| row.bg(accent::selected()))
                .child(icon(category.icon()).color(category.color()))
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
                        .child(Input::new(input).appearance(false).type_style(Type::Body)),
                )
                .into_any_element();
        }
        let open_path = file.path.clone();

        let row = control(("file", index), Paint::row())
            .selected(open, Paint::selected())
            .role(Role::Button)
            .aria_label(file.path.clone())
            .h(px(metric::ROW))
            .w_full()
            .px(px(7.))
            .gap_2()
            .rounded(radius::NAV)
            .type_style(Type::Body)
            .on_click(cx.listener(move |v, _, w, cx| {
                v.open_file_in_editor(id, open_path.clone(), w, cx);
            }))
            .child(icon(category.icon()).color(if conflict {
                semantic::error()
            } else if open {
                accent::base()
            } else {
                category.color()
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(name))
                    .children(folder.map(|folder| {
                        div()
                            .min_w_0()
                            .truncate()
                            .type_style(Type::Meta)
                            .text_color(meta)
                            .child(folder)
                    })),
            )
            // A conflict needs a decision more than it needs its size and hash.
            .when(!conflict && !compact, |row| {
                row.child(
                    column(SIZE_WIDTH)
                        .text_right()
                        .child(format_bytes(file.size)),
                )
                .child(
                    column(HASH_WIDTH)
                        .ml_2()
                        .mono(cx)
                        .child(file.hash.to_hex()[..8].to_owned()),
                )
            })
            .child(if conflict {
                self.conflict_actions(index, id, file, compact, cx)
            } else {
                column(STATUS_WIDTH)
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(self.file_status(index, project, file, bg, cx))
            });

        let view = cx.weak_entity();
        let file = file.clone();
        let fetching = self.sync.transfers.contains_key(&(id, file.path.clone()));
        let available = self.is_available(&file);
        let settling = self.sync.settling.contains(&(id, file.path.clone()));
        let pin = self.file_pin(id, &file.path);
        row.context_menu(move |menu, _, _| {
            file_menu(menu, id, &file, fetching, available, settling, pin, &view)
        })
            .into_any_element()
    }

    fn conflict_actions(
        &self,
        index: usize,
        project: ProjectId,
        file: &ProjectFile,
        compact: bool,
        cx: &Context<Self>,
    ) -> Div {
        let settling = (project, file.path.clone());
        let settling = self.sync.settling.contains(&settling);
        let target = file.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(!compact, |d| {
                d.child(status(Status::Conflict, "Conflict", 1.).mr_2())
            })
            .child(small_button(("review-conflict", index), Paint::tonal())
                .tip("Compare and resolve versions")
                .disabled(settling)
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.review_conflict(target.clone(), w, cx);
                }))
                .child(if settling { "Working…" } else { "View diff" }))
    }

    fn file_status(
        &self,
        index: usize,
        project: &Project,
        file: &ProjectFile,
        bg: Rgba,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = project.id;
        let transfer = self.sync.transfers.get(&(id, file.path.clone()));
        if transfer.is_some() || (!file.cached && self.is_available(file)) {
            let target = file.clone();
            let (glyph, label, tip) = match transfer {
                Some(transfer) => (
                    ICON_PAUSE,
                    SharedString::from(transfer.label.clone()),
                    "Pause transfer",
                ),
                None => (STATUS_AVAILABLE, "Fetch".into(), "Download this file"),
            };
            // Pulled out by its padding, so the label ends where the status icons do.
            return small_button(("fetch-file", index), Paint::ghost())
                .mr(px(-8.))
                .tip(tip)
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.fetch_project_file(id, target.clone(), false, w, cx);
                }))
                .child(icon(glyph).small().color(semantic::info()))
                .child(label)
                .into_any_element();
        }
        if !file.cached {
            return status(Status::Offline, "Offline", 1.)
                .id(("file-offline", index))
                .tip("Available when its author is online")
                .into_any_element();
        }
        let live = self.changes.file_peers(&project.name, &file.path);
        if !live.is_empty() {
            let members = live
                .into_iter()
                .map(|peer| self.member(peer, true))
                .collect();
            return line()
                .type_style(Type::Meta)
                .text_color(semantic::collaboration())
                .child(avatar_stack(
                    ("file-peers", index),
                    members,
                    self.peer,
                    3,
                    metric::AVATAR_SMALL,
                    bg,
                ))
                .child("Live")
                .into_any_element();
        }
        div()
            .id(("file-synced", index))
            .tip("Synced")
            .child(icon(STATUS_SYNCED).small().color(Status::Synced.color()))
            .into_any_element()
    }
}

/// A one-line form below the toolbar it was opened from.
fn inline_form(glyph: Glyph, input: &Entity<InputState>, confirm: Control, cancel: Control) -> Div {
    line()
        .flex_none()
        .h(px(metric::TOOLBAR_SECONDARY))
        .px_5()
        .bg(surface::elevated())
        .border_b_1()
        .border_color(border::subtle())
        .text_color(text::secondary())
        .child(icon(glyph))
        .child(field().child(Input::new(input).appearance(false).type_style(Type::Body)))
        .child(confirm)
        .child(cancel)
}

fn section_row(category: FileCategory) -> Div {
    div()
        .flex()
        .items_end()
        .w_full()
        .h(px(metric::ROW))
        .pb_1()
        .px_2()
        .gap_2()
        .type_style(Type::Label)
        .text_color(category.color())
        .font_weight(FontWeight::SEMIBOLD)
        .child(category.label())
        .child(div().flex_1().mb(px(8.)).h(px(1.)).bg(border::subtle()))
}

fn project_area_menu(menu: PopupMenu, project: ProjectId, view: &WeakEntity<View>) -> PopupMenu {
    menu_frame(menu)
        .item(menu_item(ICON_PLUS, "New file", view, move |v, w, cx| {
            v.toggle_create_file(project, w, cx);
        }))
        .item(menu_item(ICON_NOTE, "New note", view, move |v, w, cx| {
            v.new_note(Some(project), w, cx);
        }))
        .item(menu_item(ICON_PIN, "Pin from clipboard", view, move |v, w, cx| {
            v.pin_clipboard(Some(project), w, cx);
        }))
        .separator()
        .item(menu_item(
            ICON_FOLDER,
            "Open folder",
            view,
            move |v, _, cx| v.open_project_folder(project, cx),
        ))
        .item(menu_item(
            ICON_REFRESH,
            "Rescan files",
            view,
            move |v, _, cx| v.rescan_project(project, cx),
        ))
        .item(menu_item(
            ICON_IGNORE,
            "Ignored files",
            view,
            move |v, w, cx| {
                if let Some(exclusions) = v.sync.project(project).map(|p| p.exclusions.clone()) {
                    v.toggle_edit_exclusions(project, exclusions, w, cx);
                }
            },
        ))
}

fn file_menu(
    menu: PopupMenu,
    project: ProjectId,
    file: &ProjectFile,
    fetching: bool,
    available: bool,
    settling: bool,
    pin: Option<PinId>,
    view: &WeakEntity<View>,
) -> PopupMenu {
    let path = file.path.clone();
    let mut menu = menu_frame(menu).item(
        menu_item(ICON_FILE, "Open", view, move |v, w, cx| {
            v.open_file_in_editor(project, path.clone(), w, cx);
        })
        .disabled(!file.cached && !available),
    );
    if crate::inspector::is_markdown(&file.path) {
        let path = file.path.clone();
        menu = menu.item(
            menu_item(ICON_FILE_CODE, "Preview", view, move |v, w, cx| {
                v.preview_file_in_editor(project, path.clone(), w, cx);
            })
            .disabled(!file.cached && !available),
        );
    }
    if fetching || !file.cached {
        let target = file.clone();
        let (glyph, label) = if fetching {
            (ICON_PAUSE, "Pause transfer")
        } else {
            (STATUS_AVAILABLE, "Fetch")
        };
        menu = menu.item(
            menu_item(glyph, label, view, move |v, w, cx| {
                v.fetch_project_file(project, target.clone(), false, w, cx);
            })
            .disabled(!fetching && !available),
        );
    }
    if file.conflict.is_some() {
        let target = file.clone();
        menu = menu.separator().item(
            menu_item(STATUS_CONFLICT, "View diff", view, move |v, w, cx| {
                v.review_conflict(target.clone(), w, cx);
            })
            .disabled(settling),
        );
        for (glyph, label, action) in [
            (ICON_CHECK, "Keep local", Resolution::Local),
            (STATUS_AVAILABLE, "Use remote", Resolution::Remote),
            (ICON_COPY, "Keep both", Resolution::Both),
        ] {
            let path = file.path.clone();
            menu = menu.item(
                menu_item(glyph, label, view, move |v, w, cx| {
                    v.resolve_conflict(project, path.clone(), action, w, cx);
                })
                .disabled(settling),
            );
        }
    }
    let pinned = duplex_chat::PinItem::ProjectFile(file.path.clone());
    let copy_path = file.path.clone();
    let rename_path = file.path.clone();
    let target = file.clone();
    menu.separator()
        .item(crate::pins::toggle_item(pin, Some(project), pinned, view))
        .item(
            menu_item(ICON_EDIT, "Rename", view, move |v, w, cx| {
                v.begin_edit_file(project, rename_path.clone(), w, cx);
            })
            .disabled(!file.cached || file.conflict.is_some() || settling),
        )
        .item(menu_item(ICON_COPY, "Copy path", view, move |v, _, cx| {
            let absolute = v
                .sync
                .project(project)
                .and_then(|p| p.root_dir.clone())
                .map(|root| {
                    Path::new(&root)
                        .join(&copy_path)
                        .to_string_lossy()
                        .into_owned()
                });
            cx.write_to_clipboard(ClipboardItem::new_string(
                absolute.unwrap_or_else(|| copy_path.clone()),
            ));
        }))
        .separator()
        .item(destructive_menu_item_disabled(
            ICON_DELETE,
            "Delete file",
            file.conflict.is_some() || settling,
            view,
            move |v, w, cx| {
                v.delete_project_file(project, target.clone(), w, cx);
            },
        ))
}
