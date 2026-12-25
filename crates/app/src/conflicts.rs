use super::*;
use crate::design::*;
use duplex_chat::{ProjectFile, Resolution};
use duplex_files::{Hash, diff::{Comparison, MAX_DIFF_BYTES, Merge}};
use gpui_component::ActiveTheme;
use std::{collections::HashSet, ops::Range};

pub struct Review {
    pub(super) file: ProjectFile,
    result: Option<Result<Comparison, String>>,
    focus: FocusHandle,
}

#[derive(Default)]
pub struct Conflicts {
    pub review: Option<Review>,
    attempted: HashSet<(ProjectId, String, Hash, Hash)>,
    /// `(snapshot revision, open editor)` the last scan ran against, so
    /// refreshes that changed neither skip rescanning every file.
    scanned: Option<(u64, Option<(ProjectId, String)>)>,
}

#[derive(Clone, Copy)]
enum Action {
    Compare,
    Merge,
    Choose(Resolution),
}

/// Whether both versions are here and small enough to try merging them.
pub fn can_auto_merge(file: &ProjectFile) -> bool {
    file.conflict.as_ref().is_some_and(|other| {
        other.stored && file.cached && file.size.max(other.remote_size) <= MAX_DIFF_BYTES
    })
}

impl View {
    /// Only use already cached bytes here. Reviewing a conflict is the explicit
    /// request to fetch a missing version.
    pub fn merge_cached_conflicts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor_key = self
            .editor
            .as_ref()
            .map(|ed| (ed.project_id, ed.path.clone()));
        let gate = (self.sync.revision, editor_key);
        if self.conflicts.scanned.as_ref() == Some(&gate) {
            return;
        }
        self.conflicts.scanned = Some(gate);
        let files = self.sync.files.values().flatten();
        self.worker
            .update(cx, |worker, _| worker.notifications.keep_conflicts(files));
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        let mut notify = Vec::new();
        for file in self.sync.files.values().flatten() {
            let Some(other) = &file.conflict else { continue };
            let key = (file.project, file.path.clone(), file.hash, other.remote_hash);
            if !can_auto_merge(file) {
                notify.push(file.clone());
                continue;
            }
            if self.conflicts.review.as_ref().is_some_and(|r| r.file == *file)
                || self.editor.as_ref().is_some_and(|ed| ed.project_id == file.project && ed.path == file.path)
                || self.sync.settling.contains(&(file.project, file.path.clone()))
            {
                notify.push(file.clone());
                continue;
            }
            if !self.conflicts.attempted.contains(&key) {
                pending.push(file.clone());
            } else {
                notify.push(file.clone());
            }
            seen.insert(key);
        }
        self.conflicts.attempted = seen;
        let audience = self.audience(window);
        self.worker.update(cx, |worker, cx| {
            for file in &notify {
                worker.notify_conflict(file, &audience, cx);
            }
        });
        for file in pending {
            self.conflict_action(file, Action::Merge, window, cx);
        }
    }

    pub fn review_conflict(&mut self, file: ProjectFile, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.conflicts.review = Some(Review { file: file.clone(), result: None, focus });
        self.conflict_action(file, Action::Compare, window, cx);
        cx.notify();
    }

    pub fn resolve_conflict(&mut self, project: ProjectId, path: String, choice: Resolution, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.sync.file(project, &path).cloned() {
            self.conflict_action(file, Action::Choose(choice), window, cx);
        }
    }

    fn conflict_action(&mut self, file: ProjectFile, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(other) = file.conflict.clone() else { return };
        let key = (file.project, file.path.clone());
        if !self.sync.settling.insert(key) {
            return;
        }
        cx.notify();
        let skip_fetch = matches!(action, Action::Choose(Resolution::Local))
            || (matches!(action, Action::Compare) && file.size.max(other.remote_size) > MAX_DIFF_BYTES);
        if skip_fetch || other.stored || matches!(action, Action::Merge) {
            self.finish_conflict(file, action, window, cx);
            return;
        }
        let store = self.files.store.clone();
        let changes = self.changes.clone();
        let download = cx.background_executor().spawn(async move {
            changes.fetch_available(&store, other.remote_author, other.remote_hash, other.remote_size).await
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = download.await;
            weak.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.finish_conflict(file, action, window, cx),
                Err(e) => this.conflict_error(&file, e.to_string(), cx),
            }).ok();
        }).detach();
    }

    fn conflict_error(&mut self, file: &ProjectFile, error: String, cx: &mut Context<Self>) {
        self.sync.settling.remove(&(file.project, file.path.clone()));
        if let Some(review) = self.conflicts.review.as_mut().filter(|r| r.file == *file) {
            review.result = Some(Err(error));
        } else {
            self.error = Some(format!("{}: {error}", file.path));
        }
        cx.notify();
    }

    fn finish_conflict(&mut self, file: ProjectFile, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(action, Action::Compare) && self.editor.as_ref().is_some_and(|ed| {
            ed.project_id == file.project && ed.path == file.path && ed.dirty
        }) {
            self.conflict_error(&file, "Save your edits before resolving this file.".into(), cx);
            return;
        }
        let changes = self.changes.clone();
        let reviewed = file.clone();
        self.with_db(window, cx, move |db| -> duplex_chat::Result<_> {
            let settled = match action {
                Action::Compare => return db.compare_conflict(&reviewed).map(Some),
                Action::Merge => db.auto_merge(&reviewed)?,
                Action::Choose(choice) => db.resolve_reviewed(&reviewed, choice)?,
            };
            if settled {
                changes.wake();
            }
            Ok(None)
        }, move |this, result, window, cx| {
            this.sync.settling.remove(&(file.project, file.path.clone()));
            let current = this.conflicts.review.as_mut().filter(|r| r.file == file);
            match result {
                Ok(Some(diff)) => {
                    if let Some(review) = current {
                        review.result = Some(Ok(diff));
                    }
                }
                Ok(None) => {
                    if current.is_some() {
                        this.conflicts.review = None;
                    }
                    this.run(Command::Refresh, window, cx);
                }
                Err(e) => this.conflict_error(&file, e.to_string(), cx),
            }
        });
    }

    pub fn conflict_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let review = self.conflicts.review.as_ref()?;
        let file = &review.file;
        let other = file.conflict.as_ref()?;
        let busy = self.sync.settling.contains(&(file.project, file.path.clone()));
        let action = |id: &'static str, label: &'static str, paint, act| {
            let target = file.clone();
            button(id, paint).disabled(busy)
                .on_click(cx.listener(move |v, _, window, cx| v.conflict_action(target.clone(), act, window, cx)))
                .child(label)
        };
        let (message, color, rows, clean) = match review.result.as_ref() {
            None => ("Loading versions…", text::muted(), 0, false),
            Some(Err(err)) => (err.as_str(), semantic::error(), 0, false),
            Some(Ok(diff)) => {
                let (message, color) = match diff.merge {
                    Merge::Clean(_) => ("Ready to merge", semantic::success()),
                    Merge::Overlap => ("Overlapping edits", semantic::warning()),
                    Merge::NoBase => ("No common version available", semantic::warning()),
                    Merge::Binary => ("Binary file", text::secondary()),
                    Merge::TooLarge => ("File too large to compare", text::secondary()),
                };
                (message, color, diff.lines.len(), matches!(diff.merge, Merge::Clean(_)))
            }
        };
        let content = if rows == 0 {
            div().size_full().flex().items_center().justify_center().px_5().text_color(color).child(message.to_owned()).into_any_element()
        } else {
            uniform_list("conflict-lines", rows, cx.processor(|v, range: Range<usize>, _, cx| {
                let Some(Ok(diff)) = v.conflicts.review.as_ref().and_then(|review| review.result.as_ref()) else { return Vec::new() };
                range.filter_map(|index| diff.lines.get(index)).map(|row| {
                    let (prefix, color, background) = match (row.local, row.remote) {
                        (None, None) => ("", semantic::info(), surface::elevated()),
                        (Some(_), None) => ("-", semantic::error(), fade(semantic::error(), 0.10)),
                        (None, Some(_)) => ("+", semantic::success(), fade(semantic::success(), 0.10)),
                        _ => ("", text::secondary(), surface::canvas()),
                    };
                    let number = |value: Option<usize>| div().w(px(54.)).flex_none().text_right()
                        .text_color(text::muted()).child(value.map(|n| n.to_string()).unwrap_or_default());
                    line().h(px(22.)).px_2().bg(background).text_color(color)
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(number(row.local)).child(number(row.remote))
                        .child(div().w(px(14.)).flex_none().child(prefix))
                        .child(div().flex_1().min_w_0().whitespace_nowrap().overflow_hidden().child(row.text.clone()))
                }).collect::<Vec<_>>()
            })).size_full().into_any_element()
        };
        Some(div().id("conflict-backdrop").absolute().inset_0().occlude().bg(surface::lightbox())
            .flex().items_center().justify_center().p_8().track_focus(&review.focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().size_full().max_w(px(1120.)).max_h(px(820.)).flex().flex_col()
                .bg(surface::modal()).rounded(px(16.)).border_1().border_color(border::strong())
                .overflow_hidden().shadow(floating_shadow())
                .child(line().px_5().h(px(50.)).flex_none()
                    .child(icon(STATUS_CONFLICT).color(semantic::warning()))
                    .child(div().flex_1().min_w_0().truncate().type_style(Type::Section).child(file.path.clone()))
                    .child(icon_button("dismiss-review", ICON_CLOSE, "Close diff").on_click(cx.listener(|v, _, _, cx| {
                        v.conflicts.review = None;
                        cx.notify();
                    }))))
                .child(line().px_5().h(px(36.)).flex_none().type_style(Type::Meta)
                    .child(div().text_color(semantic::error()).child(format!("Local   {}", &file.hash.to_hex()[..8])))
                    .child(div().ml_3().text_color(semantic::success()).child(format!("{}   {}", self.member_display_name(other.remote_author), &other.remote_hash.to_hex()[..8])))
                    .child(div().flex_1()).when(rows > 0, |row| row.child(div().text_color(color).child(message.to_owned()))))
                .child(div().relative().flex_1().min_h_0().bg(surface::canvas()).child(content))
                .child(line().px_5().h(px(56.)).flex_none().gap_2()
                    .child(action("review-local", "Keep local", Paint::choice(), Action::Choose(Resolution::Local)))
                    .child(action("review-remote", "Use remote", Paint::choice(), Action::Choose(Resolution::Remote)))
                    .child(action("review-both", "Keep both", Paint::choice(), Action::Choose(Resolution::Both)))
                    .child(div().flex_1())
                    .when(clean, |row| row.child(action("review-merge", "Auto merge", Paint::primary(), Action::Merge)))
                    .when(matches!(review.result, Some(Err(_))), |row| row.child(action("retry-review", "Retry", Paint::tonal(), Action::Compare)))))
            .into_any_element())
    }
}
