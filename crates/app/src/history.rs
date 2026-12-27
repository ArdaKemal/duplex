//! Renaming and deleting project files, and going back on it.

use super::*;
use crate::design::confirm_alert;
use duplex_chat::{Chat, ProjectFile};
use duplex_core::ProjectId;
use duplex_sync::Changes;
use duplex_files::{
    DeleteOutcome, Observed, RenameOutcome, TRASH, Trashed, delete_atomic, hash_file,
    rename_atomic, restore_atomic, safe_join,
};
use std::path::{Path, PathBuf};

struct Rename {
    project: ProjectId,
    from: String,
    to: String,
}

impl Rename {
    fn reversed(self) -> Self {
        Self {
            project: self.project,
            from: self.to,
            to: self.from,
        }
    }
}

struct Deletion {
    project: ProjectId,
    path: String,
    /// The deleted version, if this computer has it in the recycle bin.
    trashed: Option<Trashed>,
}

enum Action {
    Rename(Rename),
    Delete(Deletion),
}

/// What was renamed and deleted here since Duplex started, oldest first.
#[derive(Default)]
pub struct History {
    done: Vec<Action>,
    undone: Vec<Action>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    New,
    Undo,
    Redo,
}

impl History {
    fn record(&mut self, action: Action, step: Step) {
        match step {
            Step::New => {
                self.undone.clear();
                self.done.push(action);
            }
            Step::Redo => self.done.push(action),
            Step::Undo => self.undone.push(action),
        }
    }
}

enum Deleted {
    Done(Option<Trashed>),
    /// Only deleting it for good would work.
    NoTrash,
}

/// Deletes a file here and for everyone. One that changed on disk since it was last synced is
/// left alone, so its edits can sync first.
fn delete(
    db: &mut Chat,
    root: Option<&Path>,
    file: &ProjectFile,
    permanent: bool,
    changes: &Changes,
) -> anyhow::Result<Deleted> {
    let mut trashed = None;
    if let Some(root) = root {
        match delete_atomic(root, &file.path, file.base_hash, permanent)? {
            DeleteOutcome::Deleted(place) => trashed = place,
            DeleteOutcome::Missing => {}
            DeleteOutcome::Edited => {
                anyhow::bail!("it changed on disk; let it sync, then delete again")
            }
            DeleteOutcome::NoTrash => return Ok(Deleted::NoTrash),
        }
    }
    if db.delete_project_file(file.project, &file.path, file.hash)? {
        changes.wake();
    }
    // Bringing back an outdated copy would undo more than the deletion.
    Ok(Deleted::Done(trashed.filter(|_| file.base_hash == Some(file.hash))))
}

/// Why a file cannot get another name right now.
fn obstacle(files: &[ProjectFile], from: &str, to: &str) -> Option<String> {
    let current = |path: &str| files.iter().find(|f| f.path == path && !f.deleted);
    match current(from) {
        None => Some("it was renamed or deleted since".into()),
        Some(file) if file.conflict.is_some() => Some("it has a conflict".into()),
        Some(file) if !file.cached => Some("its latest version is not downloaded".into()),
        Some(_) => current(to).map(|_| format!("{to} already exists")),
    }
}

impl View {
    /// Renames a file within its folder, on this disk and for everyone.
    pub fn rename_project_file(
        &mut self,
        project: ProjectId,
        from: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have changed while the name was being typed.
        let renamable = self
            .sync
            .file(project, &from)
            .is_some_and(|f| !f.deleted && f.cached && f.conflict.is_none());
        if !renamable || self.sync.settling.contains(&(project, from.clone())) {
            return;
        }
        let raw = match from.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name.to_owned(),
        };
        let Ok(to) = duplex_files::normalize_rel_path(Path::new(&raw)) else {
            self.error = Some("Enter a valid file name".into());
            return;
        };
        if to != from {
            self.move_project_file(Rename { project, from, to }, Step::New, window, cx);
        }
    }

    /// Takes back the last rename or deletion made here, or the last time that was done.
    pub fn undo_file_action(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (action, step) = if redo {
            (self.history.undone.pop(), Step::Redo)
        } else {
            (self.history.done.pop(), Step::Undo)
        };
        match action {
            None => {}
            Some(Action::Rename(rename)) => {
                let rename = if redo { rename } else { rename.reversed() };
                self.move_project_file(rename, step, window, cx);
            }
            Some(Action::Delete(deletion)) if redo => self.delete_again(deletion, window, cx),
            Some(Action::Delete(deletion)) => self.bring_back(deletion, window, cx),
        }
    }

    fn move_project_file(
        &mut self,
        rename: Rename,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Rename { project, from, to } = &rename;
        let project = *project;
        let folder = self.sync.project(project).and_then(watching::folder);
        let Some((root, rules)) = folder else {
            return;
        };
        // An ignored name would delete the file for everyone else.
        if rules.is_excluded(to, false) {
            self.error = Some(format!("{to} is ignored in this project"));
            cx.notify();
            return;
        }
        let changes = self.changes.clone();
        let (old, new) = (from.clone(), to.clone());
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                // What is on screen may be older than the last rename. A name can also be taken
                // by a file that was not downloaded yet.
                if let Some(reason) = obstacle(&db.project_files(project)?, &old, &new) {
                    anyhow::bail!(reason);
                }
                match rename_atomic(&root, &old, &new)? {
                    RenameOutcome::Renamed => {}
                    RenameOutcome::Missing => anyhow::bail!("it is no longer on disk"),
                    RenameOutcome::Occupied => anyhow::bail!("{new} already exists"),
                }
                let observed = Observed {
                    renamed: vec![(old, new)],
                    ..Observed::default()
                };
                if db.record_observed(project, &observed)?.published > 0 {
                    changes.wake();
                }
                Ok(())
            },
            move |this, renamed, window, cx| {
                // Edits that were not recorded yet moved along.
                this.look_again(project, rename.to.clone(), cx);
                match renamed {
                    Ok(()) => {
                        let undone = step == Step::Undo;
                        let rename = if undone { rename.reversed() } else { rename };
                        this.history.record(Action::Rename(rename), step);
                    }
                    Err(e) => {
                        this.error = Some(format!("Could not rename {}: {e}", rename.from));
                        this.look_again(project, rename.from, cx);
                    }
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Asks before deleting a file for everyone, then removes the local copy
    /// and publishes the deletion, so peers remove theirs. A copy that changed
    /// on disk since it was last synced is left alone so its edits can sync first.
    pub fn delete_project_file(
        &mut self,
        project: ProjectId,
        file: ProjectFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self
            .editor
            .as_ref()
            .is_some_and(|ed| ed.project_id == project && ed.path == file.path && ed.dirty);
        let message = if dirty {
            format!(
                "Discard unsaved changes and delete {} for everyone?",
                file.path
            )
        } else {
            format!("Delete {} for everyone?", file.path)
        };
        confirm_alert(
            window,
            cx,
            message,
            None,
            "Delete",
            true,
            move |v, w, cx| v.delete_project_file_now(project, file.clone(), false, w, cx),
        );
    }

    /// Unless it is `permanent`, asks again where there is no recycle bin.
    fn delete_project_file_now(
        &mut self,
        project: ProjectId,
        file: ProjectFile,
        permanent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .sync
            .file(project, &file.path)
            .filter(|f| !f.deleted)
            .is_none()
        {
            return;
        }
        self.close_deleted(project, &file.path, cx);
        let root = self.root_for_deleting(project, &file.path, cx);
        let changes = self.changes.clone();
        let target = file.clone();
        self.with_db(
            window,
            cx,
            move |db| delete(db, root.as_deref(), &target, permanent, &changes),
            move |this, deleted, window, cx| {
                let path = file.path.clone();
                match deleted {
                    Ok(Deleted::Done(trashed)) => {
                        let deletion = Deletion { project, path, trashed };
                        this.history.record(Action::Delete(deletion), Step::New);
                        // The dialog that asked had them, and undoing it should just work.
                        if !window.has_focused_input(cx) {
                            this.take_board_keys(window, cx);
                        }
                    }
                    Ok(Deleted::NoTrash) => confirm_alert(
                        window,
                        cx,
                        format!("Delete {path} permanently?"),
                        Some(format!("The {TRASH} cannot take it.").into()),
                        "Delete",
                        true,
                        move |v, w, cx| {
                            v.delete_project_file_now(project, file.clone(), true, w, cx)
                        },
                    ),
                    Err(e) => this.not_deleted(project, path, e, cx),
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    fn not_deleted(
        &mut self,
        project: ProjectId,
        path: String,
        error: anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        self.error = Some(format!("Could not delete {path}: {error}"));
        self.look_again(project, path, cx);
    }

    /// Lets go of a file that is about to be deleted.
    fn close_deleted(&mut self, project: ProjectId, path: &str, cx: &mut Context<Self>) {
        let editor = self.editor.as_ref();
        if editor.is_some_and(|ed| ed.project_id == project && ed.path == path) {
            self.editor = None;
            if self.panes.detail == Some(panes::Detail::File) {
                self.close_detail(cx);
            }
        }
        let opening = self.opening_file.as_ref();
        if opening.is_some_and(|(id, opening)| *id == project && opening == path) {
            self.opening_file = None;
        }
        self.sync.transfers.remove(&(project, path.to_owned()));
    }

    /// The folder to delete from, where the watcher now expects that.
    fn root_for_deleting(&self, project: ProjectId, path: &str, cx: &App) -> Option<PathBuf> {
        if let Some(suppressed) = self.suppressed(project, cx) {
            suppressed.suppress_delete(path);
        }
        let project = self.sync.project(project)?;
        project.root_dir.as_ref().map(PathBuf::from)
    }

    fn delete_again(&mut self, deletion: Deletion, window: &mut Window, cx: &mut Context<Self>) {
        let Deletion { project, path, .. } = deletion;
        self.close_deleted(project, &path, cx);
        let root = self.root_for_deleting(project, &path, cx);
        let changes = self.changes.clone();
        let target = path.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                let files = db.project_files(project)?;
                let file = files.iter().find(|f| f.path == target && !f.deleted);
                let file = file.ok_or_else(|| anyhow::anyhow!("it is gone already"))?;
                anyhow::ensure!(file.conflict.is_none(), "it has a conflict");
                match delete(db, root.as_deref(), file, false, &changes)? {
                    Deleted::Done(trashed) => Ok(trashed),
                    Deleted::NoTrash => anyhow::bail!("the {TRASH} cannot take it"),
                }
            },
            move |this, deleted, window, cx| {
                match deleted {
                    Ok(trashed) => {
                        let deletion = Deletion { project, path, trashed };
                        this.history.record(Action::Delete(deletion), Step::Redo);
                    }
                    Err(e) => this.not_deleted(project, path, e, cx),
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// Takes a file out of the recycle bin and shares it again, as a new file.
    fn bring_back(&mut self, deletion: Deletion, window: &mut Window, cx: &mut Context<Self>) {
        let Deletion { project, path, trashed } = &deletion;
        let project = *project;
        let Some(trashed) = trashed.clone() else {
            self.error = Some(format!("{path} is not in the {TRASH} of this computer"));
            cx.notify();
            return;
        };
        let folder = self.sync.project(project).and_then(watching::folder);
        let Some((root, _)) = folder else {
            return;
        };
        let changes = self.changes.clone();
        let target = path.clone();
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                let files = db.project_files(project)?;
                let taken = files.iter().any(|f| f.path == target && !f.deleted);
                anyhow::ensure!(!taken, "another file has that name");
                restore_atomic(&root, &target, &trashed)?;
                let (hash, size, modified) = hash_file(&safe_join(&root, &target)?)?;
                if db.record_local_file(project, &target, hash, size, modified, false)? {
                    changes.wake();
                }
                Ok(())
            },
            move |this, restored, window, cx| {
                match restored {
                    Ok(()) => this.history.record(Action::Delete(deletion), Step::Undo),
                    Err(e) => {
                        this.error = Some(format!("Could not restore {}: {e}", deletion.path));
                    }
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }
}
