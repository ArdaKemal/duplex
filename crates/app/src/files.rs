use super::*;
use crate::design::*;
use duplex_chat::Attachment;
use duplex_files::{Hash, Store};
use duplex_sync::Progress;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub struct Files {
    store: Store,
    pub pending: Vec<PathBuf>,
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
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn prepare(store: &Store, paths: &[PathBuf]) -> anyhow::Result<Vec<Attachment>> {
    paths
        .iter()
        .map(|path| {
            let (hash, size) = store.import(path)?;
            Ok(Attachment {
                name: name(path),
                hash,
                size,
            })
        })
        .collect()
}

impl View {
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.db.is_none() {
            return;
        }
        let channel = self.active;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(result) = picker.await else { return };
            weak.update_in(cx, |v, w, cx| {
                if channel != v.active || !matches!(v.mode, Mode::Send | Mode::Reply(_)) {
                    return;
                }
                match result {
                    Ok(Some(paths)) => v.files.pending.extend(paths),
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

    pub fn pending_files(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(self.files.pending.iter().enumerate().map(|(i, p)| {
                line()
                    .id(("remove", i))
                    .max_w_full()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .mb_2()
                    .child(icon("\u{e723}"))
                    .child(div().truncate().child(name(p)))
                    .child(icon("\u{e711}"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.db.is_some() && i < view.files.pending.len() {
                            view.files.pending.remove(i);
                            cx.notify();
                        }
                    }))
            }))
    }

    pub fn file_row(
        &self,
        m: &Message,
        index: usize,
        a: &Attachment,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let peer = m.author;
        let hash = a.hash;
        let size = a.size;
        let filename = a.name.clone();
        let local = m.cached.contains(&hash);
        let active = self.files.transfers.get(&hash);
        let available = local || self.changes.online(peer);
        let label = if let Some((status, _)) = active {
            format!("{status} · Pause")
        } else if local {
            String::new()
        } else if let Some(n) = m.partial.get(&hash) {
            format!(
                "{} {}%",
                if available { "Resume" } else { "Offline" },
                n.saturating_mul(100) / size.max(1)
            )
        } else if available {
            String::new()
        } else {
            "Offline".into()
        };
        let bytes = if size < 1024 {
            format!("{size} B")
        } else if size < 1048576 {
            format!("{:.1} KB", size as f64 / 1024.)
        } else {
            format!("{:.1} MB", size as f64 / 1048576.)
        };
        line()
            .id(("file", index))
            .text_sm()
            .max_w(px(380.))
            .my_1()
            .px_3()
            .py_2()
            .border_1()
            .border_color(rgb(LINE))
            .rounded_md()
            .text_color(rgb(MUTED))
            .child(icon("\u{e723}"))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .child(filename.clone()),
            )
            .child(div().text_xs().child(bytes))
            .when(label.is_empty(), |row| {
                row.aria_label(format!("Download {filename}"))
                    .tooltip(|w, cx| gpui_component::tooltip::Tooltip::new("Download").build(w, cx))
                    .child(symbol(DOWNLOAD).text_color(rgb(ACCENT)))
            })
            .when(!label.is_empty(), |row| {
                row.child(
                    div()
                        .text_xs()
                        .when(available || active.is_some(), |s| s.text_color(rgb(ACCENT)))
                        .child(label),
                )
            })
            .when(available || active.is_some(), |row| {
                row.cursor_pointer()
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.files.transfers.remove(&hash).is_none() {
                            view.save_file(peer, hash, size, &filename, window, cx);
                        } else {
                            view.run(Command::Refresh, window, cx);
                        }
                        cx.notify();
                    }))
            })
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
        let home = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let safe = if filename.is_empty()
            || filename.contains(['/', '\\', ':'])
            || matches!(filename, "." | "..")
        {
            "attachment.bin"
        } else {
            filename
        };
        let picker = cx.prompt_for_new_path(&home, Some(safe));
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
                    job.await
                }
                Ok(Err(e)) => Err(e),
                _ => Ok(()),
            };
            weak.update_in(cx, |v, w, cx| {
                v.files.transfers.remove(&hash);
                if let Err(e) = result {
                    v.error = Some(e.to_string());
                }
                v.run(Command::Refresh, w, cx);
                cx.notify();
            })
            .ok();
        });
        self.files.transfers.insert(hash, ("Saving".into(), task));
    }
}
