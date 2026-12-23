mod collaboration;
mod io;
mod presence;

use super::*;
use crate::{board::categorize_file, design::*};
use duplex_core::{PeerId, ProjectId};
use duplex_files::Hash;
use duplex_sync::{LiveDocument, LiveEdit, Operation, PeerActivity, Replacement, Selection};
use gpui_component::input::{
    Editor, EditorState, InputEditsEvent, RangeDecorationCollection, Redo, Undo,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    time::Duration,
};

pub struct OpenEditor {
    pub project_id: ProjectId,
    pub project_name: String,
    pub path: String,
    pub state: Entity<EditorState>,
    /// Structured render instead of code, for JSON/CSV-like files. A snapshot
    /// taken when preview is entered; editing happens in code view.
    pub preview: Option<crate::inspector::State>,
    pub dirty: bool,
    saved_hash: Hash,
    saving: bool,
    revision: u64,
    document: LiveDocument,
    peers: HashSet<PeerId>,
    cursors: HashMap<PeerId, presence::PeerCursor>,
    decorations: RangeDecorationCollection,
    outgoing: async_channel::Sender<(Option<PeerId>, LiveEdit)>,
    echoes: VecDeque<Replacement>,
    sent_selection: Option<Selection>,
    cursor_tick: Option<Task<()>>,
    digest_task: Option<Task<()>>,
    clear_highlights: Option<Task<()>>,
    sync_tick: Option<Task<()>>,
    _writer: Task<()>,
    _subscriptions: [Subscription; 2],
}

/// Parses `text` as the structured document its path names, for preview.
fn structured_state(path: &str, text: &str) -> crate::inspector::State {
    use crate::inspector::State;
    if text.len() as u64 > crate::inspector::MAX_PREVIEW_BYTES {
        return State::Error("File exceeds 4 MiB preview limit".into());
    }
    match crate::inspector::parse(path, text.as_bytes()) {
        Ok((_, data)) => State::Ready(data),
        Err(e) => State::Error(e.to_string()),
    }
}

fn language_for_path(path: &str) -> &'static str {
    match Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("rs") => "rust",
        Some("ts" | "tsx") => "typescript",
        Some("js" | "jsx" | "mjs") => "javascript",
        Some("py") => "python",
        Some("json" | "jsonl") => "json",
        Some("toml") => "toml",
        Some("yaml" | "yml") => "yaml",
        Some("md") => "markdown",
        Some("sql") => "sql",
        Some("html" | "htm") => "html",
        Some("css") => "css",
        Some("c" | "h") => "c",
        Some("cpp" | "cc" | "hpp") => "cpp",
        Some("go") => "go",
        Some("sh" | "bash") => "bash",
        _ => "",
    }
}

impl View {
    pub fn broadcast_activity(&self, cx: &Context<Self>) {
        let project = if let Some(ed) = self.editor.as_ref() {
            Some(ed.project_name.clone())
        } else {
            match self.screen {
                Screen::Board => {
                    if self.panes.detail == Some(panes::Detail::Chat) {
                        self.current()
                            .project
                            .and_then(|pid| self.sync.project(pid))
                            .map(|p| p.name.clone())
                            .or_else(|| self.sync.selected_project().map(|p| p.name.clone()))
                    } else {
                        self.sync.selected_project().map(|p| p.name.clone())
                    }
                }
                Screen::Users => None,
                Screen::Settings => None,
                Screen::Chat => self
                    .current()
                    .project
                    .and_then(|pid| self.sync.project(pid))
                    .map(|p| p.name.clone()),
            }
        };
        let open_file = self
            .editor
            .as_ref()
            .map(|ed| (ed.project_name.clone(), ed.path.clone()));
        let activity = PeerActivity { project, open_file };
        let changes = self.changes.clone();
        cx.background_executor()
            .spawn(async move {
                changes.set_activity(activity).await;
            })
            .detach();
    }

    pub fn editor_pane(&self, active: bool, cx: &Context<Self>) -> Div {
        let Some(ed) = self.editor.as_ref() else {
            return div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    self.l2_toolbar(active, cx)
                        .child(div().flex_1())
                        .child(self.l2_mode_switcher(cx))
                        .child(
                            icon_button("close-editor", ICON_CLOSE, "Close detail")
                                .on_click(cx.listener(|v, _, _, cx| v.close_detail(cx))),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .type_style(Type::Body)
                        .text_color(text::muted())
                        .child("Select a file to open"),
                );
        };
        let bg = if active {
            surface::pane_l2_active()
        } else {
            surface::pane_l2_inactive()
        };
        let live = self.changes.file_peers(&ed.project_name, &ed.path);
        let state = if !live.is_empty() {
            let count = live.len() + 1;
            let members = live
                .into_iter()
                .map(|peer| Member::new(peer, true, self.member_name(peer)))
                .collect();
            line()
                .flex_none()
                .child(avatar_stack(
                    "editor-peers",
                    members,
                    self.peer,
                    3,
                    metric::AVATAR_SMALL,
                    bg,
                ))
                .when(ed.dirty, |row| row.child(status(Status::Pending, "Unsaved", 1.)))
                .child(status(Status::Live, format!("{count} live"), 1.))
        } else if ed.dirty {
            status(Status::Pending, "Unsaved", 1.)
        } else {
            status(Status::Synced, "Synced", 1.)
        };
        let category = categorize_file(&ed.path);
        let name = ed.path.rsplit('/').next().unwrap_or(&ed.path).to_owned();
        let body: AnyElement = if let Some(state) = &ed.preview {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(
                    div()
                        .id("editor-structured-preview")
                        .track_scroll(&self.structured_scroll)
                        .size_full()
                        .overflow_scroll()
                        .bg(surface::canvas())
                        .p_4()
                        .child(crate::inspector::render_state(state)),
                )
                .child(self.structured_scrollbar.clone())
                .into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .bg(surface::canvas())
                .p_2()
                .capture_action(cx.listener(|v, _: &Undo, w, cx| {
                    cx.stop_propagation();
                    v.editor_history(false, w, cx);
                }))
                .capture_action(cx.listener(|v, _: &Redo, w, cx| {
                    cx.stop_propagation();
                    v.editor_history(true, w, cx);
                }))
                .child(Editor::new(&ed.state).h(relative(1.)).appearance(false).bordered(false))
                .child(self.peer_overlay(ed, cx))
                .into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                self.l2_toolbar(active, cx)
                    .child(icon(category.icon()).color(category.color()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .type_style(Type::Nav)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if active {
                                text::primary()
                            } else {
                                text::secondary()
                            })
                            .child(name),
                    )
                    .child(
                        button(
                            "save-editor",
                            if ed.dirty { Paint::tonal() } else { Paint::ghost() },
                        )
                        .disabled(ed.saving)
                        .tip("Save  Ctrl+S")
                        .on_click(cx.listener(|v, _, w, cx| v.save_editor(w, cx)))
                        .child("Save"),
                    )
                    .when(crate::inspector::is_structured(&ed.path), |bar| {
                        bar.child(
                            button("toggle-structured-preview", Paint::ghost())
                                .tip(if ed.preview.is_some() {
                                    "Show code"
                                } else {
                                    "Show structured view"
                                })
                                .on_click(cx.listener(|v, _, _, cx| {
                                    let Some(ed) = v.editor.as_mut() else {
                                        return;
                                    };
                                    if ed.preview.is_some() {
                                        ed.preview = None;
                                    } else {
                                        let text = ed.state.read(cx).text().to_string();
                                        ed.preview = Some(structured_state(&ed.path, &text));
                                        v.structured_scroll = ScrollHandle::new();
                                        let scroll = v.structured_scroll.clone();
                                        v.structured_scrollbar.update(cx, |s, _| s.set_scroll(scroll));
                                    }
                                    cx.notify();
                                }))
                                .child(if ed.preview.is_some() { "Code" } else { "Structured" }),
                        )
                    })
                    .child(self.l2_mode_switcher(cx))
                    .child(
                        icon_button("close-editor", ICON_CLOSE, "Close file")
                            .on_click(cx.listener(|v, _, w, cx| v.request_close(w, cx))),
                    ),
            )
            .child(body)
            .child(
                line()
                    .flex_none()
                    .h(px(32.))
                    .px_4()
                    .border_t_1()
                    .border_color(border::subtle())
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(div().min_w_0().flex_1().truncate().child(
                        ed.path.rsplit_once('/').map_or_else(
                            || ed.project_name.clone(),
                            |(folder, _)| format!("{}/{folder}", ed.project_name),
                        ),
                    ))
                    .child(state),
            )
    }
}
