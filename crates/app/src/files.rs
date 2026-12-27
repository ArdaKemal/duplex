use super::*;
use crate::{board::categorize_file, design::*};
use duplex_chat::{Attachment, ChatImage, MAX_ATTACHMENTS, MAX_IMAGES};
use std::sync::Arc;
#[derive(Clone)]
pub enum Draft {
    Path(PathBuf),
    Pasted(Arc<Image>),
}

impl Draft {
    fn is_image(&self) -> bool {
        match self {
            Self::Path(path) => images::format(path).is_some(),
            Self::Pasted(_) => true,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Path(path) => name(path),
            Self::Pasted(_) => "Pasted image".to_owned(),
        }
    }
}
use duplex_files::{Hash, Store};
use duplex_sync::Progress;
use gpui_component::{
    Sizable,
    menu::{ContextMenu, ContextMenuExt},
    progress::Progress as ProgressBar,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

/// Three rows of pending files. More of them scroll, so the conversation stays in view.
const PENDING_HEIGHT: f32 = 136.;

pub struct Files {
    pub store: Store,
    pub pending: Vec<Draft>,
    transfers: HashMap<Hash, (String, Task<()>)>,
}
impl Files {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            pending: vec![],
            transfers: HashMap::new(),
        }
    }

    /// How far a download is, while there is one.
    pub fn transfer(&self, hash: Hash) -> Option<&str> {
        self.transfers.get(&hash).map(|(status, _)| status.as_str())
    }
}

pub fn format_bytes(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1048576 {
        format!("{:.1} KB", size as f64 / 1024.)
    } else {
        format!("{:.1} MB", size as f64 / 1048576.)
    }
}

pub fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn prepare(
    store: &Store,
    images: &Store,
    paths: &[Draft],
) -> anyhow::Result<(Vec<Attachment>, Vec<ChatImage>)> {
    let mut attachments = vec![];
    let mut inline = vec![];
    for item in paths {
        let (format, (hash, size)) = match item {
            Draft::Path(path) => {
                if let Some(format) = images::format(path) {
                    (format, images.import(path)?)
                } else {
                    let (hash, size) = store.import(path)?;
                    attachments.push(Attachment {
                        name: name(path),
                        size,
                        hash,
                    });
                    continue;
                }
            }
            Draft::Pasted(image) => (
                image.format.extension().to_owned(),
                images.import_reader(image.bytes.as_slice())?,
            ),
        };
        anyhow::ensure!(
            size > 0 && size <= 128 * 1024 * 1024,
            "Image must be between 1 byte and 128 MiB"
        );
        inline.push(ChatImage {
            format,
            size,
            hash: *hash.as_bytes(),
        });
    }
    Ok((attachments, inline))
}

impl View {
    /// Attaches what was dropped on the conversation.
    pub fn drop_files(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.mode, Mode::Send | Mode::Reply(_)) {
            return;
        }
        let paths = self.only_files(paths.paths(), cx);
        if !paths.is_empty() {
            self.add_drafts(paths.into_iter().map(Draft::Path), cx);
            window.focus(&self.input.focus_handle(cx), cx);
        }
    }

    /// The files among what was dropped. Says so if there were folders.
    pub fn only_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) -> Vec<PathBuf> {
        let files: Vec<_> = paths.iter().filter(|path| path.is_file()).cloned().collect();
        if files.len() < paths.len() {
            self.error = Some("Only files can be dropped, not folders".into());
            cx.notify();
        }
        files
    }

    /// Attaches what is not attached yet, as far as it fits in one message.
    fn add_drafts(&mut self, drafts: impl IntoIterator<Item = Draft>, cx: &mut Context<Self>) {
        let pending = &mut self.files.pending;
        let mut paths: HashSet<PathBuf> = pending
            .iter()
            .filter_map(|draft| match draft {
                Draft::Path(path) => Some(path.clone()),
                Draft::Pasted(_) => None,
            })
            .collect();
        let mut images = pending.iter().filter(|draft| draft.is_image()).count();
        let mut files = pending.len() - images;
        let mut left_out = 0;
        for draft in drafts {
            if let Draft::Path(path) = &draft
                && !paths.insert(path.clone())
            {
                continue;
            }
            let (count, limit) = if draft.is_image() {
                (&mut images, MAX_IMAGES)
            } else {
                (&mut files, MAX_ATTACHMENTS)
            };
            if *count < limit {
                *count += 1;
                pending.push(draft);
            } else {
                left_out += 1;
            }
        }
        if left_out > 0 {
            self.error = Some(format!(
                "{left_out} left out: a message holds {MAX_IMAGES} images and {MAX_ATTACHMENTS} files"
            ));
        }
        cx.notify();
    }

    pub fn paste_image(
        &mut self,
        _: &gpui_base::input::Paste,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.mode, Mode::Send | Mode::Reply(_))
            && let Some(item) = cx.read_from_clipboard()
            && let Some(image) = item.into_entries().find_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image),
                _ => None,
            })
        {
            self.add_drafts([Draft::Pasted(Arc::new(image))], cx);
            cx.stop_propagation();
        } else {
            cx.propagate();
        }
    }
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let channel = self.target();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(result) = picker.await else { return };
            weak.update_in(cx, |v, w, cx| {
                if channel != v.target() || !matches!(v.mode, Mode::Send | Mode::Reply(_)) {
                    return;
                }
                match result {
                    Ok(Some(paths)) => v.add_drafts(paths.into_iter().map(Draft::Path), cx),
                    Err(e) => v.error = Some(e.to_string()),
                    _ => {}
                }
                w.focus(&v.input.focus_handle(cx), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn pending_files(&self, cx: &Context<Self>) -> Stateful<Div> {
        let chips = self.files.pending.iter().enumerate().map(|(i, draft)| {
            let label = draft.label();
            let preview = match draft {
                Draft::Path(path) if images::format(path).is_some() => img(path.clone())
                    .size(px(32.))
                    .rounded(radius::CONTROL)
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(|| icon(CAT_MEDIA).into_any_element())
                    .into_any_element(),
                Draft::Pasted(image) => img(image.clone())
                    .size(px(32.))
                    .rounded(radius::CONTROL)
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                Draft::Path(_) => icon(categorize_file(&label).icon()).into_any_element(),
            };
            line()
                .max_w(px(260.))
                .h(px(40.))
                .pl(px(4.))
                .pr_1()
                .rounded(radius::NAV)
                .bg(surface::elevated())
                .type_style(Type::Meta)
                .text_color(text::secondary())
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .size(px(32.))
                        .items_center()
                        .justify_center()
                        .child(preview),
                )
                .child(div().min_w_0().truncate().child(label))
                .child(
                    icon_button_small(("remove", i), ICON_CLOSE, "Remove", Paint::quiet())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if i < view.files.pending.len() {
                                view.files.pending.remove(i);
                                cx.notify();
                            }
                        })),
                )
        });
        div()
            .id("pending-files")
            .debug_selector(|| "pending-files".into())
            .max_h(px(PENDING_HEIGHT))
            .overflow_y_scroll()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(!self.files.pending.is_empty(), |d| d.mb_2())
            .children(chips)
    }

    pub fn file_row(
        &self,
        m: &Message,
        index: usize,
        a: &Attachment,
        cx: &Context<Self>,
    ) -> ContextMenu<Control> {
        let peer = m.author;
        let hash = a.hash;
        let size = a.size;
        let filename = a.name.clone();
        // Message sequence keeps identities apart between messages.
        let key = (m.seq as usize) << 8 | index;
        let local = m.cached.contains(&hash);
        let transfer = self.files.transfers.get(&hash).map(|(status, _)| status);
        let available = local || self.changes.available(peer, hash);
        let usable = available || transfer.is_some();
        let state = if let Some(progress) = transfer {
            Some((Status::Transferring, progress.clone()))
        } else if let Some(n) = m.partial.get(&hash).filter(|_| !local) {
            let percent = n.saturating_mul(100) / size.max(1);
            Some(if available {
                (Status::Pending, format!("{percent}%"))
            } else {
                (Status::Offline, format!("Offline {percent}%"))
            })
        } else {
            (!available).then(|| (Status::Offline, "Offline".to_owned()))
        };
        let transfer_bar = if let Some(progress) = transfer {
            let bar = ProgressBar::new(("attachment-progress", key))
                .xsmall()
                .color(semantic::info());
            Some(
                match progress
                    .strip_suffix('%')
                    .and_then(|n| n.parse::<f32>().ok())
                {
                    Some(pct) => bar.value(pct),
                    None => bar.loading(true),
                },
            )
        } else if let Some(n) = m.partial.get(&hash).filter(|_| !local) {
            let pct = (n.saturating_mul(100) / size.max(1)) as f32;
            Some(
                ProgressBar::new(("attachment-progress", key))
                    .xsmall()
                    .color(if available {
                        semantic::warning()
                    } else {
                        text::disabled()
                    })
                    .value(pct),
            )
        } else {
            None
        };
        let (glyph, action) = if transfer.is_some() {
            (ICON_PAUSE, "Pause")
        } else {
            (ICON_DOWNLOAD, "Download")
        };
        let category = categorize_file(&filename);
        let structured = inspector::is_structured(&filename);
        let transferring = transfer.is_some();
        let download_name = filename.clone();
        let menu_name = filename.clone();
        let copy_name = filename.clone();
        let label = filename.clone();
        let view = cx.weak_entity();
        control(("attachment", key), Paint::attachment())
            .disabled(!usable)
            .max_w(px(400.))
            .my_1()
            .h(px(46.))
            .pl_2()
            .pr(px(7.))
            .gap_2()
            .rounded(radius::NAV)
            .type_style(Type::Body)
            .aria_label(filename.clone())
            .when(usable, |row| {
                row.on_click(cx.listener(move |view, _, window, cx| {
                    if structured && !view.files.transfers.contains_key(&hash) {
                        view.inspect_file(peer, hash, size, filename.clone(), cx);
                    } else {
                        view.toggle_download(peer, hash, size, &filename, window, cx);
                    }
                    cx.notify();
                }))
            })
            .child(symbol_tile(category.icon(), category.color(), 28.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().min_w_0().truncate().child(label))
                    .when_some(transfer_bar, |col, bar| col.child(bar)),
            )
            .child(
                div()
                    .flex_none()
                    .ml_2()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(format_bytes(size)),
            )
            .children(state.map(|(state, label)| status(state, label, 1.)))
            .when(usable, |row| {
                row.child(
                    icon_button_small(("download", key), glyph, action, Paint::ghost()).on_click(
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.toggle_download(peer, hash, size, &download_name, window, cx);
                            cx.notify();
                        }),
                    ),
                )
            })
            .context_menu(move |menu, _, _| {
                let mut menu = menu_frame(menu);
                if structured {
                    let preview_name = menu_name.clone();
                    menu = menu.item(
                        menu_item(ICON_FILE_CODE, "Preview", &view, move |v, _, cx| {
                            v.inspect_file(peer, hash, size, preview_name.clone(), cx);
                        })
                        .disabled(!usable || transferring),
                    );
                }
                let dl_name = menu_name.clone();
                let copy = copy_name.clone();
                let dl_label = if transferring {
                    "Pause transfer"
                } else {
                    "Download"
                };
                menu.item(
                    menu_item(glyph, dl_label, &view, move |v, w, cx| {
                        v.toggle_download(peer, hash, size, &dl_name, w, cx);
                        cx.notify();
                    })
                    .disabled(!usable),
                )
                .separator()
                .item(menu_item(ICON_COPY, "Copy name", &view, move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                }))
            })
    }

    /// Saves the attachment, or pauses it when it is already on its way.
    pub fn toggle_download(
        &mut self,
        peer: PeerId,
        hash: Hash,
        size: u64,
        filename: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.transfers.remove(&hash).is_none() {
            self.save_file(peer, hash, size, filename, window, cx);
        } else {
            self.run(Command::Refresh, window, cx);
        }
    }

    fn save_file(
        &mut self,
        peer: PeerId,
        hash: Hash,
        size: u64,
        filename: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = crate::settings::home_dir();
        let safe = if filename.is_empty()
            || filename.contains(['/', '\\', ':'])
            || matches!(filename, "." | "..")
        {
            "attachment.bin"
        } else {
            filename
        };
        let picker = cx.prompt_for_new_path(&home, Some(safe));
        let display_name = safe.to_owned();
        let changes = self.changes.clone();
        let store = self.files.store.clone();
        let executor = cx.background_executor().clone();
        self.error = None;
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = match picker.await {
                Ok(Ok(Some(path))) => {
                    let (tx, rx) = async_channel::unbounded();
                    let job = executor.spawn(async move {
                        anyhow::ensure!(
                            !path.try_exists()?,
                            "Choose a new filename to avoid overwriting an existing file"
                        );
                        let mut last = None;
                        changes
                            .fetch_with_progress(&store, peer, hash, size, |event| {
                                let percent = match event {
                                    Progress::Waiting => None,
                                    Progress::Started(n) | Progress::Bytes(n) => {
                                        Some(n.saturating_mul(100) / size.max(1))
                                    }
                                };
                                if last != Some(percent) {
                                    last = Some(percent);
                                    let _ = tx.try_send(percent);
                                }
                            })
                            .await?;
                        store.save(hash, size, &path)
                    });
                    while let Ok(value) = rx.recv().await {
                        if weak
                            .update_in(cx, |v, _, cx| {
                                if let Some((status, _)) = v.files.transfers.get_mut(&hash) {
                                    *status = value
                                        .map(|n| format!("{n}%"))
                                        .unwrap_or_else(|| "Reconnecting".into());
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(job.await)
                }
                Ok(Err(e)) => Some(Err(e)),
                _ => None,
            };
            weak.update_in(cx, |v, w, cx| {
                v.files.transfers.remove(&hash);
                match result {
                    Some(Ok(())) => {
                        v.notify_transfer_result(&display_name, true, None, w, cx);
                    }
                    Some(Err(e)) => {
                        let msg = e.to_string();
                        v.error = Some(msg.clone());
                        v.notify_transfer_result(&display_name, false, Some(&msg), w, cx);
                    }
                    None => {}
                }
                v.run(Command::Refresh, w, cx);
                cx.notify();
            })
            .ok();
        });
        self.files.transfers.insert(hash, ("Saving".into(), task));
    }
}
