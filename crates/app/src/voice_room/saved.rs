//! A small file of voice room choices, written in the background.

use super::*;
use std::path::PathBuf;

#[derive(Default)]
pub struct SavedFile {
    path: Option<PathBuf>,
    /// The last write, so writes land in the order they were made.
    saving: Option<Task<()>>,
}

impl SavedFile {
    /// The file at `path`, and what it holds if it is there.
    pub fn open(path: PathBuf) -> (Self, Option<String>) {
        let raw = std::fs::read_to_string(&path).ok();
        let file = Self {
            path: Some(path),
            saving: None,
        };
        (file, raw)
    }

    pub fn write(&mut self, raw: String, cx: &App) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let before = self.saving.take();
        self.saving = Some(cx.background_spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            let tmp = path.with_extension("json.tmp");
            // A lost write only costs a preference that is quick to set again.
            if std::fs::write(&tmp, raw).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }));
    }
}
