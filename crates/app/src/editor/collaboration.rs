use super::*;
use duplex_sync::Changes;

type Outgoing = (Option<PeerId>, LiveEdit);

impl OpenEditor {
    fn selection(&self, cx: &App) -> Selection {
        let state = self.state.read(cx);
        let range = state.selected_range();
        if state.is_selection_reversed() {
            Selection { anchor: range.end, head: range.start }
        } else {
            Selection { anchor: range.start, head: range.end }
        }
    }

    fn send(&mut self, peer: Option<PeerId>, op: Operation, cx: &App) {
        if self.peers.is_empty() { return; }
        let selection = self.selection(cx);
        let frame = self.document.frame(&self.project_name, &self.path, op, selection);
        // State-vector exchanges repair a full queue without retaining an
        // unbounded amount of text for a slow or disconnected peer.
        if self.outgoing.try_send((peer, frame)).is_ok() && peer.is_none() {
            self.sent_selection = Some(selection);
        }
    }

    fn apply_edits(&mut self, edits: Vec<Replacement>, window: &mut Window, cx: &mut Context<View>) {
        if edits.is_empty() { return; }
        self.state.update(cx, |state, cx| {
            let mut selections = state.selections();
            let scroll = state.scroll_offset();
            for edit in edits {
                for (range, _) in &mut selections {
                    range.start = remap(range.start, &edit);
                    range.end = remap(range.end, &edit);
                }
                state.set_selected_range(edit.range.clone(), cx);
                state.replace(edit.insert.clone(), window, cx);
                // GPUI delivers the immutable edit event after this update returns.
                self.echoes.push_back(edit);
            }
            state.set_selections(selections, cx);
            state.set_scroll_offset(scroll, cx);
        });
    }
}

fn remap(index: usize, edit: &Replacement) -> usize {
    if index <= edit.range.start {
        index
    } else if index < edit.range.end {
        edit.range.start + edit.insert.len()
    } else {
        index - edit.range.len() + edit.insert.len()
    }
}

impl View {
    pub(super) fn live_writer(changes: Changes, cx: &Context<Self>) -> (async_channel::Sender<Outgoing>, Task<()>) {
        let (tx, rx) = async_channel::bounded::<Outgoing>(128);
        let task = cx.background_executor().spawn(async move {
            while let Ok((peer, edit)) = rx.recv().await {
                match peer {
                    Some(peer) => { changes.send_live_edit_to(peer, &edit).await; }
                    None => { changes.send_live_edit(&edit).await; }
                }
            }
        });
        (tx, task)
    }

    pub(super) fn editor_input(&mut self, event: &InputEditsEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        let mut operations = Vec::new();
        for (edit, after) in event.edits() {
            let change = Replacement {
                range: edit.start_byte..edit.old_end_byte,
                insert: after.slice(edit.start_byte..edit.new_end_byte).to_string(),
            };
            if ed.echoes.front() == Some(&change) {
                ed.echoes.pop_front();
            } else {
                operations.push(change);
            }
        }
        if operations.is_empty() { return; }
        match ed.document.edit(&operations) {
            Ok(op) => ed.send(None, op, cx),
            Err(err) => self.error = Some(err.to_string()),
        }
        self.editor_modified(window, cx);
    }

    pub(super) fn editor_selection_changed(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        if ed.peers.is_empty() || ed.cursor_tick.is_some() || ed.sent_selection == Some(ed.selection(cx)) { return; }
        // Coalesce mouse-drag events without delaying a keystroke.
        ed.cursor_tick = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_millis(24)).await;
            weak.update(cx, |view, cx| {
                let Some(ed) = view.editor.as_mut() else { return };
                ed.cursor_tick = None;
                if ed.sent_selection != Some(ed.selection(cx)) {
                    ed.send(None, Operation::Cursor, cx);
                }
            }).ok();
        }));
    }

    pub(super) fn editor_history(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        if let Some((edits, op)) = ed.document.history(redo) {
            ed.apply_edits(edits, window, cx);
            ed.send(None, op, cx);
            self.editor_modified(window, cx);
        }
    }

    fn editor_modified(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        ed.revision += 1;
        // The toolbar only changes on the clean -> unsaved transition, so
        // later keystrokes must not force a full window re-render.
        let became_dirty = !ed.dirty;
        ed.dirty = true;
        ed.decorate(cx);
        self.check_editor_hash(window, cx);
        if became_dirty {
            cx.notify();
        }
    }

    pub(super) fn check_editor_hash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        let snapshot = ed.state.read(cx).text().clone();
        let (opened, revision) = (ed.state.entity_id(), ed.revision);
        ed.digest_task = Some(cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor().timer(Duration::from_millis(140)).await;
            let hash = cx.background_executor().spawn(async move {
                duplex_files::hash_chunks(snapshot.chunks())
            }).await;
            weak.update_in(cx, |view, window, cx| {
                let Some(ed) = view.editor.as_mut().filter(|ed| {
                    ed.state.entity_id() == opened && ed.revision == revision && !ed.saving
                }) else { return };
                let was_dirty = ed.dirty;
                let mut dirty = hash != ed.saved_hash;
                ed.dirty = dirty;
                if dirty && let Some(file) = view.sync.file(ed.project_id, &ed.path)
                    && file.hash == hash && !file.deleted && file.conflict.is_none()
                {
                    if file.cached {
                        ed.saved_hash = hash;
                        ed.document.saved(*hash.as_bytes());
                        ed.dirty = false;
                        dirty = false;
                    } else if file.base_hash == Some(ed.saved_hash) {
                        view.save_editor(window, cx);
                    }
                }
                // save_editor notifies on its own; only the dirty flip
                // itself needs a render here.
                if dirty != was_dirty {
                    cx.notify();
                }
            }).ok();
        }));
    }

    pub fn drain_live_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edits = self.changes.drain_live_edits();
        let Some(ed) = self.editor.as_mut() else { return };
        let mut modified = false;
        let mut updated = false;
        for incoming in edits {
            let (peer, edit) = (incoming.peer, incoming.edit);
            if !ed.peers.contains(&peer) || !edit.project.eq_ignore_ascii_case(&ed.project_name)
                || edit.path != ed.path { continue; }
            let received = match ed.document.receive(&edit) {
                Ok(received) => received,
                Err(err) => {
                    self.error = Some(err.to_string());
                    updated = true;
                    continue;
                }
            };
            if received.joined { ed.cursors.clear(); }
            let changed = !received.edits.is_empty();
            let highlight = received.edits.iter().rev().find(|edit| !edit.insert.is_empty())
                .map(|edit| Selection { anchor: edit.range.start, head: edit.range.start + edit.insert.len() });
            ed.apply_edits(received.edits, window, cx);
            modified |= changed;
            let cursor = ed.cursors.entry(peer).or_insert_with(|| {
                let identity = self.changes.member_summary(peer).map_or(peer, |(uid, _)| uid.peer_id());
                presence::PeerCursor::new(identity)
            });
            if cursor.session != received.session || edit.revision > cursor.revision {
                cursor.session = received.session;
                cursor.revision = edit.revision;
                cursor.selection = received.cursor;
                updated = true;
            }
            if let Some(range) = highlight {
                cursor.mark(&ed.document, range);
            }
            if let Some(reply) = received.reply {
                ed.send(Some(peer), reply, cx);
            }
        }
        if modified {
            ed.expire_highlights(cx);
            self.editor_modified(window, cx);
            // Local keystrokes skip full redraws once dirty, but remote edits
            // move peer carets/labels (snapshotted in View::render) and may set errors.
            cx.notify();
        } else if updated {
            ed.decorate(cx);
            cx.notify();
        }
    }

    pub fn sync_new_editor_peers(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        let peers = self.changes.file_peers(&ed.project_name, &ed.path).into_iter().collect::<HashSet<_>>();
        if peers == ed.peers { return; }
        let joined = peers.difference(&ed.peers).copied().collect::<Vec<_>>();
        ed.peers = peers;
        ed.cursors.retain(|peer, _| ed.peers.contains(peer));
        ed.decorate(cx);
        for peer in joined {
            ed.send(Some(peer), ed.document.sync(), cx);
        }
        if ed.peers.is_empty() {
            ed.sent_selection = None;
            ed.sync_tick = None;
        } else if ed.sync_tick.is_none() {
            ed.sync_tick = Some(cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(5)).await;
                    let live = weak.update(cx, |view, cx| {
                        if let Some(ed) = view.editor.as_mut().filter(|ed| !ed.peers.is_empty()) {
                            ed.send(None, ed.document.sync(), cx);
                            true
                        } else { false }
                    });
                    if !matches!(live, Ok(true)) { break; }
                }
            }));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn local_caret_does_not_follow_a_remote_typist() {
        let edit = Replacement { range: 2..2, insert: "😀".into() };
        assert_eq!(remap(2, &edit), 2);
        assert_eq!(remap(3, &edit), 7);
        let deletion = Replacement { range: 3..7, insert: String::new() };
        assert_eq!(remap(6, &deletion), 3);
        assert_eq!(remap(7, &deletion), 3);
        assert_eq!(remap(10, &deletion), 6);
    }
}
