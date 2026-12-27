use super::*;
use anyhow::{Context as _, Result, ensure};
use duplex_chat::ProjectFile;
use duplex_files::{ApplyOutcome, Store, apply_atomic_bytes, hash_bytes, safe_join};
use duplex_sync::MAX_DOCUMENT_BYTES;
use std::{fs::File, io::Read};

type Target = (ProjectId, String);

struct Loaded {
    text: String,
    hash: Hash,
    document: LiveDocument,
}

fn read_text(root: Option<String>, path: &str, tracked: Option<&ProjectFile>, store: &Store) -> Result<Option<Loaded>> {
    let full = root.as_deref().map(|r| safe_join(Path::new(r), path)).transpose()?;
    let mut bytes = Vec::new();
    if let Some(full) = full.as_ref().filter(|p| p.is_file()) {
        let file = File::open(full)?;
        ensure!(file.metadata()?.len() <= MAX_DOCUMENT_BYTES as u64, "Live file exceeds 32 MiB");
        file.take(MAX_DOCUMENT_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    } else if let Some(file) = tracked {
        ensure!(file.size <= MAX_DOCUMENT_BYTES as u64, "Live file exceeds 32 MiB");
        if full.is_some() || !store.contains(file.hash, file.size) {
            return Ok(None);
        }
        store.open(file.hash, file.size)?.take(file.size + 1).read_to_end(&mut bytes)?;
        ensure!(hash_bytes(&bytes) == file.hash, "Cached file changed");
    } else {
        anyhow::bail!("File is unavailable");
    }
    let hash = hash_bytes(&bytes);
    if tracked.is_some_and(|f| f.conflict.is_none() && f.base_hash == Some(hash) && f.hash != hash) {
        return Ok(None);
    }
    ensure!(!bytes.contains(&0), "Binary file");
    let text = String::from_utf8(bytes).context("Binary file")?;
    let document = LiveDocument::new(&text)?;
    Ok(Some(Loaded { text, hash, document }))
}

impl View {
    pub fn open_file_in_editor(&mut self, project: ProjectId, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_on_open = false;
        self.resume_opening(project, path, window, cx);
    }

    /// Opens a file rendered rather than as code.
    pub fn preview_file_in_editor(&mut self, project: ProjectId, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_on_open = true;
        self.resume_opening(project, path, window, cx);
    }

    /// Opens a file the way it was last asked for, also once a fetch or the
    /// unsaved-changes dialog that held it up is done.
    pub(crate) fn resume_opening(&mut self, project: ProjectId, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            if editor.project_id == project && editor.path == path {
                self.opening_file = None;
                if self.preview_on_open {
                    self.show_preview(cx);
                }
                self.show_editor(window, cx);
                return;
            }
            if editor.dirty {
                self.confirm_leave(Some((project, path)), window, cx);
                return;
            }
        }
        let Some(proj) = self.sync.project(project).cloned() else { return };
        let file = self.sync.file(project, &path).filter(|f| !f.deleted).cloned();
        let store = self.files.store.clone();
        let target = (project, path.clone());
        self.opening_file = Some(target.clone());
        let job = cx.background_executor().spawn(async move {
            let loaded = read_text(proj.root_dir, &path, file.as_ref(), &store);
            (loaded, file)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (loaded, tracked) = job.await;
            weak.update_in(cx, |this, window, cx| {
                if this.opening_file.as_ref() != Some(&target) { return; }
                let (project, path) = target;
                if let Ok(None) = loaded && let Some(file) = tracked {
                    if !this.sync.transfers.contains_key(&(project, path)) {
                        this.fetch_project_file(project, file, true, window, cx);
                    }
                    return;
                }
                this.opening_file = None;
                match loaded {
                    Ok(Some(loaded)) => {
                        if this.editor.as_ref().is_some_and(|ed| ed.dirty) {
                            this.confirm_leave(Some((project, path)), window, cx);
                            return;
                        }
                        this.install_editor(project, proj.name, path, loaded, window, cx);
                    }
                    Ok(None) => this.error = Some(format!("{path} is unavailable")),
                    Err(e) => this.error = Some(format!("{path}: {e}")),
                }
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    fn install_editor(&mut self, project_id: ProjectId, project_name: String, path: String,
                      loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        // Structured files open as their table/tree; code view is one toggle away.
        // Markdown is written by hand, so it opens as code unless asked otherwise.
        let preview = (crate::inspector::is_structured(&path)
            && (self.preview_on_open || !crate::inspector::is_markdown(&path)))
            .then(|| structured_state(&path, &loaded.text));
        self.structured_scroll = ScrollHandle::new();
        let scroll = self.structured_scroll.clone();
        self.structured_scrollbar
            .update(cx, |s, _| s.set_scroll(scroll));
        let language = language_for_path(&path);
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx);
            if !language.is_empty() {
                state = state.language(language);
            }
            state.set_value(loaded.text, window, cx);
            state
        });
        let decorations = state.update(cx, |s, cx| s.create_range_decorations_collection(Vec::new(), cx));
        let input = cx.subscribe_in(&state, window, |v, state, event: &InputEditsEvent, window, cx| {
            if v.editor.as_ref().is_some_and(|ed| ed.state == *state) {
                v.editor_input(event, window, cx);
            }
        });
        let movement = cx.observe_in(&state, window, |v, state, _, cx| {
            if v.editor.as_ref().is_some_and(|ed| ed.state == state) {
                v.editor_selection_changed(cx);
            }
        });
        let (outgoing, writer) = Self::live_writer(self.changes.clone(), cx);
        self.editor = Some(OpenEditor {
            project_id, project_name, path, state, preview, decorations, outgoing,
            saved_hash: loaded.hash, dirty: false, saving: false, revision: 0,
            document: loaded.document, peers: HashSet::new(), cursors: HashMap::new(),
            echoes: VecDeque::new(), cursor_tick: None, sent_selection: None,
            digest_task: None, clear_highlights: None, sync_tick: None,
            _writer: writer, _subscriptions: [input, movement],
        });
        self.show_editor(window, cx);
        self.sync_new_editor_peers(cx);
    }

    /// Opens `text` without a file behind it, whose watcher would run on its own thread.
    #[cfg(test)]
    pub(crate) fn open_text(&mut self, project: ProjectId, path: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.sync.project(project).unwrap().name.clone();
        let loaded = Loaded {
            text: text.to_owned(),
            hash: hash_bytes(text.as_bytes()),
            document: LiveDocument::new(text).unwrap(),
        };
        self.install_editor(project, name, path.to_owned(), loaded, window, cx);
    }

    fn show_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Board;
        self.panes.detail = Some(panes::Detail::File);
        self.panes.active = panes::Pane::L2;
        self.error = None;
        if let Some(editor) = &self.editor {
            window.focus(&editor.state.focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_leave(None, window, cx);
    }

    fn confirm_leave(&mut self, next: Option<Target>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_ref().filter(|ed| ed.dirty) else {
            return self.leave_editor(next, window, cx);
        };
        let (opened, revision, path) = (ed.state.entity_id(), ed.revision, ed.path.clone());
        let view = cx.weak_entity();
        let done = std::rc::Rc::new(std::cell::Cell::new(false));
        let save = {
            let view = view.clone();
            let done = done.clone();
            let next = next.clone();
            move |w: &mut Window, cx: &mut App| {
                if done.replace(true) {
                    return;
                }
                let next = next.clone();
                let _ = view.update(cx, |v, cx| {
                    if v.editor.as_ref().is_some_and(|e| e.state.entity_id() == opened) {
                        v.save_and_continue(Some(next), w, cx);
                    }
                });
            }
        };
        let discard = {
            let view = view.clone();
            let done = done.clone();
            let next = next.clone();
            move |w: &mut Window, cx: &mut App| {
                if done.replace(true) {
                    return;
                }
                let next = next.clone();
                let _ = view.update(cx, |v, cx| {
                    if !v.editor.as_ref().is_some_and(|e| e.state.entity_id() == opened) {
                        return;
                    }
                    if v.editor.as_ref().is_some_and(|e| e.revision == revision) {
                        v.leave_editor(next, w, cx);
                    } else {
                        v.confirm_leave(next, w, cx);
                    }
                });
            }
        };
        let on_ok = save.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let on_save = save.clone();
            let on_discard = discard.clone();
            let on_enter = on_ok.clone();
            alert
                .entrance(gpui_component::dialog::DialogEntrance::None)
                .width(px(416.))
                .centered()
                .min_h_0()
                .p_5()
                .gap_4()
                .title(alert_header(
                    semantic::warning(),
                    format!("Save changes to {path}?"),
                    None,
                ))
                .on_ok(move |_, w, cx| {
                    on_enter(w, cx);
                    true
                })
                .footer(
                    line()
                        .w_full()
                        .child(
                            button("alert-discard", Paint::ghost_danger())
                                .ml(px(-11.))
                                .on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    on_discard(w, cx);
                                })
                                .child("Discard"),
                        )
                        .child(div().flex_1())
                        .child(
                            button("alert-cancel", Paint::ghost())
                                .on_click(|_, w, cx| w.close_dialog(cx))
                                .child("Cancel"),
                        )
                        .child(
                            button("alert-save", Paint::primary())
                                .on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    on_save(w, cx);
                                })
                                .child("Save"),
                        ),
                )
        });
    }

    fn leave_editor(&mut self, next: Option<Target>, window: &mut Window, cx: &mut Context<Self>) {
        self.opening_file = None;
        self.editor = None;
        self.close_detail(cx);
        if let Some((project, path)) = next {
            self.resume_opening(project, path, window, cx);
        }
    }

    pub fn save_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_and_continue(None, window, cx);
    }

    fn save_and_continue(&mut self, next: Option<Option<Target>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut().filter(|ed| !ed.saving) else { return };
        let (project, path, base) = (ed.project_id, ed.path.clone(), ed.saved_hash);
        let (opened, revision) = (ed.state.entity_id(), ed.revision);
        // A rope clone shares the buffer. Flattening, hashing and disk I/O all run off the UI thread.
        let rope = ed.state.read(cx).text().clone();
        ed.saving = true;
        let root = self.sync.project(project).and_then(|p| p.root_dir.clone());
        let deleted = self.sync.file(project, &path).is_some_and(|f| f.deleted);
        let suppressed = self.suppressed(project, cx);
        let changes = self.changes.clone();
        self.with_db(window, cx, move |db| -> Result<Hash> {
            let text = rope.to_string();
            let (hash, size) = db.files.import_reader(text.as_bytes())?;
            let mut modified = 0;
            if let Some(root) = root {
                let root = Path::new(&root);
                if let Some(sup) = suppressed { sup.suppress_write(&path, hash); }
                // Saving a file that someone deleted meanwhile brings it back.
                let removed = deleted && !safe_join(root, &path)?.try_exists()?;
                let base = (!removed).then_some(base);
                let outcome = apply_atomic_bytes(root, &path, text.as_bytes(), hash, base, false)?;
                ensure!(!matches!(outcome, ApplyOutcome::Conflict { .. }), "File changed on disk. Your edits are still open.");
                let (found, _, time) = duplex_files::hash_file(&safe_join(root, &path)?)?;
                ensure!(found == hash, "File changed during save");
                modified = time;
            }
            if db.record_local_file(project, &path, hash, size, modified, false)? {
                changes.wake();
            }
            Ok(hash)
        }, move |view, result, window, cx| {
            if let Some(editor) = view.editor.as_mut().filter(|ed| ed.state.entity_id() == opened) {
                editor.saving = false;
                match result {
                    Ok(hash) => {
                        editor.saved_hash = hash;
                        editor.document.saved(*hash.as_bytes());
                        editor.dirty = editor.revision != revision;
                        if !editor.dirty {
                            editor.digest_task = None;
                            if let Some(next) = next { view.leave_editor(next, window, cx); }
                        } else {
                            view.check_editor_hash(window, cx);
                        }
                    }
                    Err(e) => view.error = Some(format!("Save failed: {e}")),
                }
            }
            view.run(Command::Refresh, window, cx);
        });
        cx.notify();
    }

    pub fn follow_open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else { return };
        let project = editor.project_id;
        if let Some(current) = self.sync.project(project) && current.name != editor.project_name {
            editor.project_name = current.name.clone();
        }
        if let Some(path) = self.sync.renamed(project, &editor.path) {
            editor.path = path.to_owned();
            editor.peers.clear();
            editor.cursors.clear();
            editor.decorations.clear(cx);
        }
        let editor = self.editor.as_ref().unwrap();
        let Some(file) = self.sync.file(project, &editor.path).filter(|f| !f.deleted).cloned() else { return };
        if file.hash == editor.saved_hash || editor.saving || file.conflict.is_some() { return; }
        if editor.dirty {
            // A live collaborator may have saved our shared buffer. Compare it
            // in the background and reuse those bytes instead of downloading them.
            if file.base_hash == Some(editor.saved_hash) {
                self.check_editor_hash(window, cx);
            }
            return;
        }
        if !file.cached {
            if self.is_available(&file) && !self.sync.transfers.contains_key(&(project, file.path.clone())) {
                self.fetch_project_file(project, file, false, window, cx);
            }
            return;
        }
        let opened = editor.state.entity_id();
        let root = self.sync.project(project).and_then(|p| p.root_dir.clone());
        let store = self.files.store.clone();
        let name = editor.project_name.clone();
        let path = editor.path.clone();
        let expected = file.hash;
        let job = cx.background_executor().spawn(async move { read_text(root, &file.path, Some(&file), &store) });
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Some(loaded)) = job.await else { return };
            weak.update_in(cx, |v, window, cx| {
                if v.editor.as_ref().is_some_and(|ed| ed.state.entity_id() == opened && !ed.dirty && ed.path == path)
                    && v.sync.file(project, &path).is_some_and(|f| f.hash == expected && f.hash == loaded.hash)
                {
                    let selection = v.editor.as_ref().unwrap().state.read(cx).selections();
                    let scroll = v.editor.as_ref().unwrap().state.read(cx).scroll_offset();
                    let detail = v.panes.detail;
                    let screen = v.screen;
                    v.install_editor(project, name, path, loaded, window, cx);
                    v.panes.detail = detail;
                    v.screen = screen;
                    v.editor.as_ref().unwrap().state.update(cx, |s, cx| {
                        s.set_selections(selection, cx);
                        s.set_scroll_offset(scroll, cx);
                    });
                }
            }).ok();
        }).detach();
    }
}
