use super::*;
use crate::{board::categorize_file, design::*};
use duplex_core::{PeerId, ProjectId};
use duplex_files::{Hash, apply_atomic_bytes, hash_bytes, safe_join};
use duplex_sync::{EditPayload, LiveEdit, PeerActivity, apply_edit, compute_edit};
use gpui_component::input::{Editor, EditorState, InputEvent};
use std::{
    collections::HashSet,
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_EDITOR_BYTES: u64 = 2 * 1024 * 1024;

pub struct OpenEditor {
    pub project_id: ProjectId,
    pub project_name: String,
    pub path: String,
    pub state: Entity<EditorState>,
    pub last_text: String,
    pub saved_hash: Hash,
    pub dirty: bool,
    pub revision: u64,
    pub applying_remote: bool,
    pub known_peers: HashSet<PeerId>,
    _sub: Subscription,
}

impl OpenEditor {
    /// Shows a text that did not come from typing, so it is not sent to anyone.
    fn replace_text(&mut self, text: String, window: &mut Window, cx: &mut Context<View>) {
        self.last_text = text.clone();
        self.applying_remote = true;
        self.state
            .update(cx, |s, cx| s.set_value(text, window, cx));
        self.applying_remote = false;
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
    pub fn open_file_in_editor(
        &mut self,
        project_id: ProjectId,
        rel_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(proj) = self.sync.project(project_id).cloned() else {
            return;
        };
        let tracked = self
            .sync
            .files
            .get(&project_id)
            .and_then(|list| list.iter().find(|f| f.path == rel_path))
            .cloned();

        // Try local disk first, then local content-addressed store.
        let disk_path = proj
            .root_dir
            .as_deref()
            .and_then(|root| safe_join(Path::new(root), &rel_path).ok());

        let bytes = if let Some(full) = disk_path.as_ref().filter(|p| p.is_file()) {
            match fs::metadata(full) {
                Ok(m) if m.len() > MAX_EDITOR_BYTES => {
                    self.error = Some("File is too large for the live editor (> 2 MiB)".into());
                    cx.notify();
                    return;
                }
                Ok(_) => match fs::read(full) {
                    Ok(b) => Some(b),
                    Err(e) => {
                        self.error = Some(format!("Could not read {rel_path}: {e}"));
                        cx.notify();
                        return;
                    }
                },
                Err(e) => {
                    self.error = Some(e.to_string());
                    cx.notify();
                    return;
                }
            }
        } else if let Some(ref f) = tracked {
            if self.files.store.contains(f.hash, f.size) {
                if f.size > MAX_EDITOR_BYTES {
                    self.error = Some("File is too large for the live editor (> 2 MiB)".into());
                    cx.notify();
                    return;
                }
                fs::read(self.files.store.path(f.hash)).ok()
            } else {
                // Lazy sync: fetch content on demand first, then open!
                self.fetch_project_file(project_id, f.clone(), true, window, cx);
                return;
            }
        } else {
            None
        };

        let Some(bytes) = bytes else {
            self.error = Some(format!("File {rel_path} is not available locally"));
            cx.notify();
            return;
        };

        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => {
                self.error = Some(format!("{rel_path} is a binary file"));
                cx.notify();
                return;
            }
        };

        let saved_hash = hash_bytes(text.as_bytes());
        let lang = language_for_path(&rel_path);
        let initial = text.clone();
        let state = cx.new(|cx| {
            let mut s = EditorState::new(window, cx);
            if !lang.is_empty() {
                s = s.language(lang);
            }
            s.set_value(initial, window, cx);
            s
        });
        let sub = cx.subscribe_in(&state, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.on_editor_changed(cx);
            }
        });
        let known_peers: HashSet<PeerId> = self
            .changes
            .file_peers(&proj.name, &rel_path)
            .into_iter()
            .collect();

        self.editor = Some(OpenEditor {
            project_id,
            project_name: proj.name.clone(),
            path: rel_path.clone(),
            state,
            last_text: text,
            saved_hash,
            dirty: false,
            revision: 0,
            applying_remote: false,
            known_peers,
            _sub: sub,
        });
        self.screen = Screen::Board;
        self.panes.detail = Some(panes::Detail::File);
        self.panes.active = panes::Pane::L2;
        self.error = None;
        self.broadcast_activity(cx);
        cx.notify();
    }

    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        let had = self.editor.take().is_some();
        if self.panes.detail == Some(panes::Detail::File) {
            self.panes.detail = None;
            self.panes.active = if self.sync.selected.is_some() {
                panes::Pane::L1
            } else {
                panes::Pane::L0
            };
        }
        if had {
            self.broadcast_activity(cx);
            cx.notify();
        }
    }

    fn on_editor_changed(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.applying_remote {
            return;
        }
        let new_text = editor.state.read(cx).value().to_string();
        if new_text == editor.last_text {
            return;
        }
        let base_hash = *hash_bytes(editor.last_text.as_bytes()).as_bytes();
        let payload = compute_edit(&editor.last_text, &new_text);
        editor.revision += 1;
        editor.last_text = new_text;
        editor.dirty = hash_bytes(editor.last_text.as_bytes()) != editor.saved_hash;
        let edit = LiveEdit {
            project: editor.project_name.clone(),
            path: editor.path.clone(),
            revision: editor.revision,
            base_hash,
            payload,
        };
        let changes = self.changes.clone();
        // Live-sync ONLY to peers who currently have this exact file open.
        cx.background_executor()
            .spawn(async move {
                let _ = changes.send_live_edit(&edit).await;
            })
            .detach();
        cx.notify();
    }

    pub fn drain_live_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edits = self.changes.drain_live_edits();
        if edits.is_empty() {
            return;
        }
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let mut updated = false;
        for incoming in edits {
            if !incoming
                .edit
                .project
                .eq_ignore_ascii_case(&editor.project_name)
                || incoming.edit.path != editor.path
            {
                continue;
            }
            if let Some(next_text) = apply_edit(&editor.last_text, &incoming.edit) {
                if next_text != editor.last_text {
                    editor.dirty = hash_bytes(next_text.as_bytes()) != editor.saved_hash;
                    editor.replace_text(next_text, window, cx);
                    updated = true;
                }
            }
        }
        if updated {
            cx.notify();
        }
    }

    /// When a remote peer newly opens the same file while we have unsaved live edits,
    /// immediately bring them up to date with our live buffer.
    pub fn sync_new_editor_peers(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let current: HashSet<PeerId> = self
            .changes
            .file_peers(&editor.project_name, &editor.path)
            .into_iter()
            .collect();
        let joined: Vec<PeerId> = current.difference(&editor.known_peers).copied().collect();
        editor.known_peers = current;
        if joined.is_empty() || !editor.dirty {
            return;
        }
        let edit = LiveEdit {
            project: editor.project_name.clone(),
            path: editor.path.clone(),
            revision: editor.revision,
            base_hash: *hash_bytes(editor.last_text.as_bytes()).as_bytes(),
            payload: EditPayload::Snapshot(editor.last_text.clone()),
        };
        let changes = self.changes.clone();
        cx.background_executor()
            .spawn(async move {
                for peer in joined {
                    changes.send_live_edit_to(peer, &edit).await;
                }
            })
            .detach();
    }

    pub fn save_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let opened = editor.state.entity_id();
        let project_id = editor.project_id;
        let rel_path = editor.path.clone();
        let text = editor.state.read(cx).value().to_string();
        let bytes = text.into_bytes();
        let hash = hash_bytes(&bytes);
        let size = bytes.len() as u64;
        let root_dir = self.sync.project(project_id).and_then(|p| p.root_dir.clone());
        let suppressed = self.sync.suppressed(project_id);
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                db.files.import_reader(bytes.as_slice())?;
                if let Some(root) = root_dir.as_deref() {
                    if let Some(sup) = suppressed {
                        sup.suppress_write(&rel_path, hash);
                    }
                    apply_atomic_bytes(Path::new(root), &rel_path, &bytes, hash, None, true)?;
                }
                let modified = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                db.record_local_file(project_id, &rel_path, hash, size, modified, false)?;
                changes.wake();
                Ok(())
            },
            move |this, saved, window, cx| {
                match saved {
                    Ok(()) => {
                        // Typing goes on while a file is saved, and so does opening others.
                        if let Some(editor) = this.editor.as_mut()
                            && editor.state.entity_id() == opened
                        {
                            editor.saved_hash = hash;
                            editor.dirty = hash_bytes(editor.last_text.as_bytes()) != hash;
                        }
                    }
                    Err(e) => this.error = Some(format!("Save failed: {e}")),
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Keeps up with what peers and other programs do to the open file: its name, and its
    /// content unless there are unsaved changes.
    pub fn follow_open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let project = editor.project_id;
        let renamed = self.sync.renamed(project, &editor.path).map(str::to_owned);
        let has_new_name = renamed.is_some();
        if let Some(path) = renamed {
            editor.path = path;
        }
        let file = self.sync.file(project, &editor.path);
        let replaced = !editor.dirty
            && file.is_some_and(|f| f.cached && !f.deleted && f.hash != editor.saved_hash);
        let opened = editor.state.entity_id();
        if replaced
            && let Some(root) = self.sync.project(project).and_then(|p| p.root_dir.as_ref())
            && let Ok(full) = safe_join(Path::new(root), &editor.path)
        {
            let read = cx.background_executor().spawn(async move {
                let size = fs::metadata(&full).ok()?.len();
                (size <= MAX_EDITOR_BYTES).then(|| fs::read_to_string(full).ok())?
            });
            cx.spawn_in(window, async move |weak, cx| {
                let Some(text) = read.await else { return };
                weak.update_in(cx, |this, window, cx| {
                    let editor = this.editor.as_mut();
                    let Some(editor) =
                        editor.filter(|e| e.state.entity_id() == opened && !e.dirty)
                    else {
                        return;
                    };
                    editor.saved_hash = hash_bytes(text.as_bytes());
                    editor.replace_text(text, window, cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        if has_new_name {
            self.broadcast_activity(cx);
        }
    }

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
                        .text_color(text::MUTED)
                        .child("Select a file to open"),
                );
        };
        let bg = if active {
            surface::PANE_L2_ACTIVE
        } else {
            surface::PANE_L2_INACTIVE
        };
        let live = self.changes.file_peers(&ed.project_name, &ed.path);
        let state = if !live.is_empty() {
            let count = live.len() + 1;
            let members = live
                .into_iter()
                .map(|peer| Member { peer, active: true })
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
                .child(status(Status::Live, format!("{count} live"), 1.))
        } else if ed.dirty {
            status(Status::Pending, "Unsaved", 1.)
        } else {
            status(Status::Synced, "Synced", 1.)
        };
        let (folder, name) = match ed.path.rsplit_once('/') {
            Some((folder, name)) => (Some(folder.to_owned()), name.to_owned()),
            None => (None, ed.path.clone()),
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                self.l2_toolbar(active, cx)
                    .child(icon(categorize_file(&ed.path).icon()).color(text::SECONDARY))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .type_style(Type::Nav)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if active {
                                        text::PRIMARY
                                    } else {
                                        text::SECONDARY
                                    })
                                    .child(name),
                            )
                            .children(folder.map(|folder| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .type_style(Type::Meta)
                                    .text_color(text::MUTED)
                                    .child(folder)
                            })),
                    )
                    .child(state.mr_1())
                    .child(
                        button(
                            "save-editor",
                            if ed.dirty { Paint::TONAL } else { Paint::GHOST },
                        )
                        .tip("Save  Ctrl+S")
                        .on_click(cx.listener(|v, _, w, cx| v.save_editor(w, cx)))
                        .child("Save"),
                    )
                    .child(self.l2_mode_switcher(cx))
                    .child(
                        icon_button("close-editor", ICON_CLOSE, "Close file")
                            .on_click(cx.listener(|v, _, _, cx| v.close_editor(cx))),
                    ),
            )
            .child(
                div().flex_1().min_h_0().px_2().py_1().child(
                    Editor::new(&ed.state)
                        .h(relative(1.))
                        .appearance(false)
                        .bordered(false),
                ),
            )
    }
}
