//! What people do with pins: opening, adding, moving and removing them. How they look on the
//! board is in `board/pins.rs`.

mod form;

use super::*;
use crate::{
    board::categorize_file,
    design::*,
    files::Draft,
    images::{self, Preview},
};
use duplex_chat::{Pin, PinItem};
use duplex_files::Hash;
pub use form::PinForm;
use form::Subject;
use gpui_component::menu::PopupMenuItem;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// How many pins the graph shows below a project and below the workspace.
const PROJECT_ROWS: usize = 3;
const WORKSPACE_ROWS: usize = 6;
/// How long a message stays marked after jumping to it.
const FOUND: Duration = Duration::from_secs(2);

/// A message to go to once its channel is open.
#[derive(Clone, Copy)]
pub struct Jump {
    pub channel: ChannelId,
    pub message: MessageId,
    pub seq: i64,
}

pub struct PinsUi {
    form: Option<PinForm>,
    previews: HashMap<Hash, Preview>,
    slots: Arc<async_lock::Semaphore>,
    /// Whether the graph shows all pins of the workspace.
    pub expanded: bool,
    /// What the pictures were last looked up for.
    prepared: Option<(u64, Option<ProjectId>, bool)>,
    pub jump: Option<Jump>,
    /// The message that was jumped to, while it is marked.
    pub found: Option<(MessageId, Task<()>)>,
}

impl Default for PinsUi {
    fn default() -> Self {
        Self {
            form: None,
            previews: HashMap::new(),
            slots: Arc::new(async_lock::Semaphore::new(3)),
            expanded: false,
            prepared: None,
            jump: None,
            found: None,
        }
    }
}

impl PinsUi {
    /// Has missing pictures looked up again.
    pub fn look_again(&mut self) {
        self.prepared = None;
    }
}

/// How a pin reads at a glance.
pub struct Face {
    pub glyph: Glyph,
    pub color: Rgba,
    pub title: SharedString,
    /// The reason, or more of the text.
    pub detail: SharedString,
    /// What it refers to is not there anymore.
    pub gone: bool,
}

/// Hash and size of what is stored with the pin itself.
pub fn content(item: &PinItem) -> Option<(Hash, u64)> {
    match item {
        PinItem::Image { image, .. } => Some((image.digest(), image.size)),
        PinItem::File { hash, size, .. } => Some((Hash::from_bytes(*hash), *size)),
        _ => None,
    }
}

/// Pins something or takes it off again, whichever is possible.
pub fn toggle_item(
    pin: Option<PinId>,
    scope: Option<ProjectId>,
    item: PinItem,
    view: &WeakEntity<View>,
) -> PopupMenuItem {
    match pin {
        Some(pin) => menu_item(ICON_PIN_OFF, "Unpin", view, move |v, w, cx| {
            v.unpin(pin, w, cx);
        }),
        None => menu_item(ICON_PIN, "Pin", view, move |v, w, cx| {
            let items = vec![form::Source::Item(item.clone())];
            v.open_pin_form(Subject::New(scope, items), w, cx);
        }),
    }
}

/// The first line of a text, and what follows it.
fn split(text: &str) -> (String, String) {
    let text = text.trim();
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    (first.trim().to_owned(), rest.trim().to_owned())
}

/// How many pins the graph shows in rows of their own, and how many it leaves out. The last
/// row then says so.
fn fold(total: usize, rows: usize) -> (usize, usize) {
    if total <= rows {
        (total, 0)
    } else {
        (rows - 1, total + 1 - rows)
    }
}

impl View {
    /// How many pins of a scope the graph shows, and how many it leaves out.
    pub fn folded_pins(&self, scope: Option<ProjectId>) -> (usize, usize) {
        let total = self.sync.pins(scope).len();
        match scope {
            None if self.pins.expanded => (total, 0),
            None => fold(total, WORKSPACE_ROWS),
            Some(_) => fold(total, PROJECT_ROWS),
        }
    }

    /// Whether the pins of the workspace can be folded away again.
    pub fn pins_unfolded(&self) -> bool {
        self.pins.expanded && self.sync.pins(None).len() > WORKSPACE_ROWS
    }

    /// The path a pinned file goes by now.
    fn pinned_path<'a>(&'a self, project: ProjectId, path: &'a str) -> &'a str {
        self.sync.renamed(project, path).unwrap_or(path)
    }

    /// The pin of a project file, which may have been pinned under an earlier name.
    pub fn file_pin(&self, project: ProjectId, path: &str) -> Option<PinId> {
        let pins = self.sync.pins(Some(project)).iter();
        pins.filter_map(|pin| match &pin.item {
            PinItem::ProjectFile(pinned) => Some((pin.id, pinned)),
            _ => None,
        })
        .find(|(_, pinned)| self.pinned_path(project, pinned) == path)
        .map(|(id, _)| id)
    }

    pub fn message_pin(&self, message: MessageId) -> Option<PinId> {
        let scope = self.current().project;
        let mut pins = self.sync.pins(scope).iter();
        pins.find(|pin| pin.message_id() == Some(message)).map(|pin| pin.id)
    }

    pub fn pin_face(&self, pin: &Pin) -> Face {
        let file = |path: &str| {
            let category = categorize_file(path);
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            (category.icon(), category.color(), name)
        };
        let mut gone = false;
        let mut rest = String::new();
        let (glyph, color, title) = match &pin.item {
            PinItem::Note(text) => {
                let title;
                (title, rest) = split(text);
                (ICON_NOTE, text::secondary(), title)
            }
            PinItem::Image { name, .. } => (CAT_MEDIA, file(name).1, name.clone()),
            PinItem::File { name, .. } => file(name),
            PinItem::ProjectFile(path) => {
                let path = pin.project.map_or(path.as_str(), |p| self.pinned_path(p, path));
                let found = pin.project.and_then(|p| self.sync.file(p, path));
                gone = found.is_none_or(|f| f.deleted);
                file(path)
            }
            PinItem::Message(_) => match &pin.message {
                Some(message) if message.body.trim().is_empty() => {
                    (ICON_CHAT, semantic::info(), "Image or file".to_owned())
                }
                Some(message) => {
                    let title;
                    (title, rest) = split(&message.body);
                    (ICON_CHAT, semantic::info(), title)
                }
                None => {
                    gone = true;
                    (ICON_CHAT, semantic::info(), "Message unavailable".to_owned())
                }
            },
        };
        Face {
            glyph,
            color: if gone { text::disabled() } else { color },
            title: title.into(),
            detail: if pin.why.is_empty() { rest } else { pin.why.clone() }.into(),
            gone,
        }
    }

    /// The picture of a pinned image, once it is here.
    pub fn pin_picture(&self, pin: &Pin) -> Option<PathBuf> {
        let PinItem::Image { image, .. } = &pin.item else {
            return None;
        };
        match self.pins.previews.get(&image.digest())? {
            Preview::Ready(path, _) => Some(path.clone()),
            _ => None,
        }
    }

    /// Whether nobody who has the content is online.
    pub fn pin_offline(&self, pin: &Pin) -> bool {
        !pin.stored
            && self.pin_picture(pin).is_none()
            && content(&pin.item)
                .is_some_and(|(hash, _)| !self.changes.available(pin.author, hash))
    }

    /// Gets the pictures that are on screen.
    pub fn prepare_pins(&mut self, cx: &mut Context<Self>) {
        let key = (self.sync.revision, self.sync.selected, self.pins.expanded);
        if self.pins.prepared.replace(key) == Some(key) {
            return;
        }
        let mut wanted = Vec::new();
        let scopes = self.sync.projects.iter().map(|p| Some(p.id));
        for scope in std::iter::once(None).chain(scopes) {
            let pins = self.sync.pins(scope);
            let shown = if scope.is_some() && scope == self.sync.selected {
                pins.len()
            } else {
                self.folded_pins(scope).0
            };
            wanted.extend(pins[..shown].iter().filter_map(|pin| match &pin.item {
                PinItem::Image { image, .. } if images::supported(&image.format) => {
                    Some((image.clone(), pin.author))
                }
                _ => None,
            }));
        }
        let visible: HashSet<Hash> = wanted.iter().map(|(image, _)| image.digest()).collect();
        self.pins.previews.retain(|hash, _| visible.contains(hash));
        for (image, author) in wanted {
            let hash = image.digest();
            if matches!(
                self.pins.previews.get(&hash),
                Some(Preview::Loading { .. } | Preview::Ready(..))
            ) {
                continue;
            }
            let local = author == self.peer;
            let (store, slots) = (&self.files.store, &self.pins.slots);
            let work = images::load(store, &self.changes, slots, &image, author, local, cx);
            let job = cx.spawn(async move |weak, cx| {
                let preview = work.await;
                weak.update(cx, |v, cx| {
                    if let Some(shown) = v.pins.previews.get_mut(&hash) {
                        *shown = preview;
                        cx.notify();
                    }
                })
                .ok();
            });
            self.pins.previews.insert(hash, Preview::Loading { _job: job });
        }
    }

    pub fn open_pin(&mut self, id: PinId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pin) = self.sync.pin(id).cloned() else {
            return;
        };
        match &pin.item {
            PinItem::Note(_) => self.edit_pin(id, window, cx),
            PinItem::Image { .. } => match self.pin_picture(&pin) {
                Some(path) => self.images.lightbox = Some(path),
                None => self.pins.look_again(),
            },
            PinItem::File { name, size, hash } => {
                self.toggle_download(pin.author, Hash::from_bytes(*hash), *size, name, window, cx);
            }
            PinItem::ProjectFile(path) => {
                let Some(project) = pin.project else { return };
                let path = self.pinned_path(project, path).to_owned();
                self.select_board_project(project, window, cx);
                self.open_file_in_editor(project, path, window, cx);
            }
            PinItem::Message(_) => {
                if let (Some(found), Some(message)) = (&pin.message, pin.message_id()) {
                    self.pins.jump = Some(Jump {
                        channel: found.channel,
                        message,
                        seq: found.seq,
                    });
                    self.run(Command::Select(found.channel), window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Scrolls to a message of the open channel and marks it for a moment, if it was loaded.
    pub fn reveal_message(&mut self, message: MessageId, cx: &mut Context<Self>) -> bool {
        let Some(row) = self.row_of(message) else {
            self.error = Some("That message is too far back to show".into());
            return false;
        };
        self.scroll.scroll_to_top_of_item(row);
        let timer = cx.background_executor().timer(FOUND);
        let unmark = cx.spawn(async move |weak, cx| {
            timer.await;
            weak.update(cx, |v, cx| {
                v.pins.found = None;
                cx.notify();
            })
            .ok();
        });
        self.pins.found = Some((message, unmark));
        true
    }

    pub fn new_note(
        &mut self,
        scope: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pin_form(Subject::Note(scope, String::new()), window, cx);
    }

    pub fn edit_pin(&mut self, id: PinId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pin) = self.sync.pin(id).cloned() {
            self.open_pin_form(Subject::Edit(pin), window, cx);
        }
    }

    /// Pins files from outside. Those that belong to the project stay the live file.
    pub fn pin_files(
        &mut self,
        scope: Option<ProjectId>,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sources: Vec<_> = paths
            .iter()
            .filter(|path| path.is_file())
            .map(|path| {
                let tracked = scope.and_then(|project| self.tracked_path(project, path));
                match tracked {
                    Some(path) => form::Source::Item(PinItem::ProjectFile(path)),
                    None => form::Source::Draft(Draft::Path(path.clone())),
                }
            })
            .collect();
        if !sources.is_empty() {
            self.open_pin_form(Subject::New(scope, sources), window, cx);
        }
    }

    fn tracked_path(&self, project: ProjectId, path: &Path) -> Option<String> {
        let root = self.sync.project(project)?.root_dir.as_deref()?;
        let path = duplex_files::normalize_rel_path(path.strip_prefix(root).ok()?).ok()?;
        self.sync.file(project, &path).filter(|f| !f.deleted)?;
        Some(path)
    }

    /// Pins whatever was copied: a picture, files or text.
    pub fn pin_clipboard(
        &mut self,
        scope: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut text = None;
        for entry in cx.read_from_clipboard().into_iter().flat_map(|c| c.into_entries()) {
            match entry {
                ClipboardEntry::Image(image) => {
                    let draft = form::Source::Draft(Draft::Pasted(Arc::new(image)));
                    self.open_pin_form(Subject::New(scope, vec![draft]), window, cx);
                    return;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.pin_files(scope, paths.paths(), window, cx);
                    return;
                }
                ClipboardEntry::String(copied) => text = Some(copied.text().clone()),
            }
        }
        match text.filter(|text| !text.trim().is_empty()) {
            Some(text) => self.open_pin_form(Subject::Note(scope, text), window, cx),
            None => {
                self.error = Some("There is nothing to paste".into());
                cx.notify();
            }
        }
    }

    pub fn move_pin(
        &mut self,
        id: PinId,
        place: PinId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_pins(window, cx, move |db| db.move_pin(id, place));
    }

    /// Takes a pin down for everyone. Only a note would be lost by that, so it asks first.
    pub fn unpin(&mut self, id: PinId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pin) = self.sync.pin(id) else { return };
        if !matches!(pin.item, PinItem::Note(_)) {
            self.change_pins(window, cx, move |db| db.remove_pin(id));
            return;
        }
        confirm_alert(
            window,
            cx,
            "Delete this note for everyone?",
            None,
            "Delete",
            true,
            move |v, w, cx| v.change_pins(w, cx, move |db| db.remove_pin(id)),
        );
    }

    fn change_pins(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Chat) -> duplex_chat::Result<bool> + Send + 'static,
    ) {
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                let changed = change(db)?;
                if changed {
                    changes.wake();
                }
                duplex_chat::Result::Ok(())
            },
            |this, changed, window, cx| {
                if let Err(e) = changed {
                    this.error = Some(e.to_string());
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn too_many_pins_leave_their_last_row_to_the_rest() {
        assert_eq!(fold(0, 3), (0, 0));
        assert_eq!(fold(3, 3), (3, 0));
        assert_eq!(fold(4, 3), (2, 2));
        assert_eq!(fold(9, 6), (5, 4));
    }

    #[::core::prelude::v1::test]
    fn a_note_is_titled_by_its_first_line() {
        let owned = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(split("\n Goals \n\n- ship\n- rest"), owned("Goals", "- ship\n- rest"));
        assert_eq!(split("one line"), owned("one line", ""));
    }
}
