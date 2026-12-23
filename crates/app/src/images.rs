use super::*;
use crate::design::*;
use duplex_chat::ChatImage;
use duplex_files::{Hash, Store};
use gpui_component::menu::ContextMenuExt;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn supported(ext: &str) -> bool {
    Img::extensions()
        .iter()
        .any(|x| x.eq_ignore_ascii_case(ext))
        || ext.eq_ignore_ascii_case("pnm")
}

pub fn format(path: &Path) -> Option<String> {
    path.extension()?
        .to_str()
        .filter(|s| supported(s))
        .map(str::to_ascii_lowercase)
}

enum Preview {
    Loading {
        _job: Task<()>,
    },
    /// The file to show, and the size it takes in a message when its header gives one.
    Ready(PathBuf, Option<Size<Pixels>>),
    OnDemand(PeerId),
    Failed,
}

pub struct Images {
    channel: ChannelId,
    previews: HashMap<Hash, Preview>,
    slots: Arc<async_lock::Semaphore>,
    pub lightbox: Option<PathBuf>,
    peers: HashSet<PeerId>,
    /// Attachment hashes covered by the last source probe.
    probed: HashSet<Hash>,
    sources: Option<Task<()>>,
}

impl Images {
    pub fn new(channel: ChannelId) -> Self {
        Self {
            channel,
            previews: HashMap::new(),
            slots: Arc::new(async_lock::Semaphore::new(3)),
            lightbox: None,
            peers: HashSet::new(),
            probed: HashSet::new(),
            sources: None,
        }
    }
}

fn decode_avif(path: &Path) -> anyhow::Result<raster::DynamicImage> {
    let mut file = std::fs::File::open(path)?;
    let decoded = avif_decode::Decoder::from_reader(&mut file)?.to_image()?;
    let image = match decoded {
        avif_decode::Image::Rgb8(img) => {
            let (buf, w, h) = img.into_contiguous_buf();
            raster::RgbImage::from_raw(w as u32, h as u32, bytemuck::cast_slice(&buf).to_vec())
                .map(raster::DynamicImage::ImageRgb8)
        }
        avif_decode::Image::Rgba8(img) => {
            let (buf, w, h) = img.into_contiguous_buf();
            raster::RgbaImage::from_raw(w as u32, h as u32, bytemuck::cast_slice(&buf).to_vec())
                .map(raster::DynamicImage::ImageRgba8)
        }
        avif_decode::Image::Gray8(img) => {
            let (buf, w, h) = img.into_contiguous_buf();
            raster::GrayImage::from_raw(w as u32, h as u32, bytemuck::cast_slice(&buf).to_vec())
                .map(raster::DynamicImage::ImageLuma8)
        }
        avif_decode::Image::Rgb16(img) => {
            let (buf, w, h) = img.into_contiguous_buf();
            raster::ImageBuffer::<raster::Rgb<u16>, _>::from_raw(
                w as u32,
                h as u32,
                bytemuck::cast_slice(&buf).to_vec(),
            )
            .map(raster::DynamicImage::ImageRgb16)
        }
        avif_decode::Image::Rgba16(img) => {
            let (buf, w, h) = img.into_contiguous_buf();
            raster::ImageBuffer::<raster::Rgba<u16>, _>::from_raw(
                w as u32,
                h as u32,
                bytemuck::cast_slice(&buf).to_vec(),
            )
            .map(raster::DynamicImage::ImageRgba16)
        }
        avif_decode::Image::Gray16(img) => {
            let (buf, w, h) = img.into_contiguous_buf();
            raster::ImageBuffer::<raster::Luma<u16>, _>::from_raw(
                w as u32,
                h as u32,
                bytemuck::cast_slice(&buf).to_vec(),
            )
            .map(raster::DynamicImage::ImageLuma16)
        }
    };
    image.ok_or_else(|| anyhow::anyhow!("Invalid AVIF image dimensions"))
}

// GPUI guesses raster formats by magic bytes (no TGA) and does not enable AVIF decoding.
const INLINE_WIDTH: Pixels = px(448.);
const INLINE_HEIGHT: Pixels = px(320.);

/// Fits a picture into a message without enlarging it or padding its frame.
fn inline_size(width: u32, height: u32) -> Size<Pixels> {
    let (width, height) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (f32::from(INLINE_WIDTH) / width)
        .min(f32::from(INLINE_HEIGHT) / height)
        .min(1.);
    // Whole pixels, so the frame stays sharp.
    size(
        px((width * scale).round().max(1.)),
        px((height * scale).round().max(1.)),
    )
}

fn display_path(store: &Store, image: &ChatImage) -> anyhow::Result<PathBuf> {
    let path = store.path(image.digest());
    let bitmap = match image.format.as_str() {
        "tga" => {
            let mut reader = raster::ImageReader::open(path)?;
            reader.set_format(raster::ImageFormat::Tga);
            reader.decode()?
        }
        "avif" => decode_avif(&path)?,
        _ => return Ok(path),
    };
    let mut png = std::io::Cursor::new(Vec::new());
    bitmap.write_to(&mut png, raster::ImageFormat::Png)?;
    let (hash, _) = store.import_reader(png.into_inner().as_slice())?;
    Ok(store.path(hash))
}

/// The format guessed from an image's own bytes, with the extension to save
/// it under. Cached images live under their hash with no extension (and
/// tga/avif are the PNG conversions `display_path` made), so the bytes are
/// the only place the format still is. SVG has no raster magic to guess.
fn sniff_format(bytes: &[u8]) -> Option<(ImageFormat, &'static str)> {
    if let Ok(reader) = raster::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
        && let Some(format) = reader.format()
    {
        let extension = format.extensions_str().first()?;
        let format = match format {
            raster::ImageFormat::Png => ImageFormat::Png,
            raster::ImageFormat::Jpeg => ImageFormat::Jpeg,
            raster::ImageFormat::WebP => ImageFormat::Webp,
            raster::ImageFormat::Gif => ImageFormat::Gif,
            raster::ImageFormat::Bmp => ImageFormat::Bmp,
            raster::ImageFormat::Tiff => ImageFormat::Tiff,
            raster::ImageFormat::Ico => ImageFormat::Ico,
            raster::ImageFormat::Pnm => ImageFormat::Pnm,
            _ => return None,
        };
        return Some((format, extension));
    }
    let head = &bytes[..bytes.len().min(1024)];
    if head.windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg")) {
        return Some((ImageFormat::Svg, "svg"));
    }
    None
}

/// Suggested save name for a maximized image: its content hash shortened to
/// the 8 hex digits the file list shows, plus the sniffed extension.
fn lightbox_filename(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let short = stem.get(..8).unwrap_or(stem);
    let extension = (|| -> Option<&'static str> {
        use std::io::Read as _;
        let mut file = std::fs::File::open(path).ok()?;
        let mut head = [0u8; 1024];
        let n = file.read(&mut head).ok()?;
        sniff_format(&head[..n]).map(|(_, ext)| ext)
    })()
    .unwrap_or("png");
    format!("image-{short}.{extension}")
}

impl View {
    pub fn check_attachment_sources(&mut self, cx: &mut Context<Self>) {
        let peers = self.changes.online_peers().into_iter().collect();
        if self.images.peers == peers {
            return;
        }
        self.images.peers = peers;
        self.probe_attachments(cx);
    }

    fn probe_attachments(&mut self, cx: &mut Context<Self>) {
        let mut wanted = HashSet::new();
        for message in &self.messages {
            wanted.extend(message.attachments.iter().map(|a| a.hash));
            wanted.extend(message.images.iter().map(ChatImage::digest));
        }
        let peers: HashSet<PeerId> = self.changes.online_peers().into_iter().collect();
        // Refreshes re-probe on every load; skip when the same peers were
        // already asked about exactly these hashes.
        if peers == self.images.peers && wanted == self.images.probed {
            return;
        }
        let hashes: Vec<_> = wanted.clone().into_iter().collect();
        let changes = self.changes.clone();
        self.images.peers = peers;
        self.images.probed = wanted;
        if hashes.is_empty() || self.images.peers.is_empty() {
            self.images.sources = None;
            return;
        }
        let task = cx.background_executor().spawn(async move { changes.probe_sources(&hashes).await });
        self.images.sources = Some(cx.spawn(async move |weak, cx| {
            task.await;
            // Sources may have appeared for images that were waiting on them.
            weak.update(cx, |v, cx| {
                v.retry_images(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn load_images(&mut self, cx: &mut Context<Self>) {
        self.prepare_images(true, cx);
    }

    /// Fetch again without re-probing: availability changed, or the user asked.
    pub fn retry_images(&mut self, cx: &mut Context<Self>) {
        self.prepare_images(false, cx);
    }

    fn prepare_images(&mut self, probe: bool, cx: &mut Context<Self>) {
        let Some(db) = self.db.as_ref() else { return };
        if self.images.channel != self.active {
            self.images = Images::new(self.active);
        }
        let store = db.images(self.active);
        if probe {
            self.probe_attachments(cx);
        }
        let mut visible = HashSet::new();
        for m in &self.messages {
            for image in &m.images {
                if !supported(&image.format) {
                    continue;
                }
                let hash = image.digest();
                if !visible.insert(hash) {
                    continue;
                }
                let author = m.author;
                match self.images.previews.get(&hash) {
                    // Waiting on availability (or a failed fetch) retries whenever
                    // the chat is looked at again; in-flight and ready stay put.
                    Some(Preview::OnDemand(_) | Preview::Failed) | None => {}
                    Some(Preview::Loading { .. } | Preview::Ready(..)) => continue,
                }
                let store = store.clone();
                let changes = self.changes.clone();
                let image = image.clone();
                let slots = self.images.slots.clone();
                let local = author == self.peer;
                let work = cx.background_executor().spawn(async move {
                    let _permit = slots.acquire().await;
                    if !store.contains(hash, image.size) {
                        if local {
                            return Preview::Failed;
                        }
                        // Looking at the chat is the demand: fetch without a
                        // click, but only once some peer actually has the bytes.
                        if !changes.available(author, hash) {
                            return Preview::OnDemand(author);
                        }
                        if changes
                            .fetch_available(&store, author, hash, image.size)
                            .await
                            .is_err()
                        {
                            return Preview::Failed;
                        }
                    }
                    match display_path(&store, &image) {
                        Ok(path) => {
                            let size = raster::ImageReader::open(&path)
                                .and_then(|reader| reader.with_guessed_format())
                                .ok()
                                .and_then(|reader| reader.into_dimensions().ok())
                                .map(|(width, height)| inline_size(width, height));
                            Preview::Ready(path, size)
                        }
                        Err(_) => Preview::Failed,
                    }
                });
                let channel = self.active;
                let job = cx.spawn(async move |weak, cx| {
                    let preview = work.await;
                    weak.update(cx, |v, cx| {
                        if v.active == channel && v.images.previews.contains_key(&hash) {
                            v.images.previews.insert(hash, preview);
                            cx.notify();
                        }
                    })
                    .ok();
                });
                self.images
                    .previews
                    .insert(hash, Preview::Loading { _job: job });
            }
        }
        // Dropping the task cancels its stream and leaves the verified prefix on disk.
        self.images
            .previews
            .retain(|hash, _| visible.contains(hash));
    }

    pub fn inline_image(&self, index: usize, image: &ChatImage, cx: &Context<Self>) -> AnyElement {
        let hash = image.digest();
        let notice = |glyph, label: &'static str| {
            control(("image", index), Paint::attachment())
                .mt_1()
                .max_w(px(220.))
                .h(px(40.))
                .px_3()
                .gap_2()
                .rounded(radius::NAV)
                .type_style(Type::Meta)
                .child(icon(glyph))
                .child(label)
        };
        match self.images.previews.get(&hash) {
            Some(Preview::Ready(path, fitted)) => {
                let popup_path = path.clone();
                let open_path = path.clone();
                let copy_path = path.clone();
                let download_path = path.clone();
                let view = cx.weak_entity();
                div()
                    .id(("image", index))
                    .mt_1()
                    .flex()
                    .items_start()
                    .child(
                        control(("photo-frame", index), Paint::photo())
                            .rounded(radius::NODE)
                            .overflow_hidden()
                            .role(Role::Button)
                            .aria_label("Open image")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.images.lightbox = Some(popup_path.clone());
                                cx.notify();
                            }))
                            .context_menu(move |menu, _, _| {
                                let open = open_path.clone();
                                let copy = copy_path.clone();
                                let download = download_path.clone();
                                menu_frame(menu)
                                    .item(menu_item(ICON_FIT, "Open", &view, move |v, _, cx| {
                                        v.images.lightbox = Some(open.clone());
                                        cx.notify();
                                    }))
                                    .separator()
                                    .item(menu_item(
                                        ICON_COPY,
                                        "Copy image",
                                        &view,
                                        move |v, w, cx| {
                                            v.copy_lightbox_image(copy.clone(), w, cx);
                                        },
                                    ))
                                    .item(menu_item(
                                        ICON_DOWNLOAD,
                                        "Download image",
                                        &view,
                                        move |v, w, cx| {
                                            v.download_lightbox_image(download.clone(), w, cx);
                                        },
                                    ))
                            })
                            .child(
                                img(path.clone())
                                    .id(("photo", index))
                                    .map(|d| match fitted {
                                        Some(size) => d.w(size.width).h(size.height),
                                        None => d.max_w(INLINE_WIDTH).max_h(INLINE_HEIGHT),
                                    })
                                    .object_fit(ObjectFit::Contain)
                                    .with_fallback(|| {
                                        div()
                                            .px_3()
                                            .py_2()
                                            .type_style(Type::Meta)
                                            .text_color(text::muted())
                                            .child("Image unavailable")
                                            .into_any_element()
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            Some(Preview::Loading { .. }) => notice(CAT_MEDIA, "Loading image…")
                .disabled(true)
                .into_any_element(),
            Some(Preview::OnDemand(peer)) if !self.changes.available(*peer, hash) => notice(STATUS_OFFLINE, "Image offline")
                .disabled(true)
                .into_any_element(),
            Some(Preview::OnDemand(_)) => notice(ICON_DOWNLOAD, "Load image")
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.retry_images(cx);
                    cx.notify();
                }))
                .into_any_element(),
            Some(Preview::Failed) => notice(ICON_REFRESH, "Retry image")
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.retry_images(cx);
                    cx.notify();
                }))
                .into_any_element(),
            None => notice(CAT_MEDIA, "Unsupported image")
                .disabled(true)
                .into_any_element(),
        }
    }

    /// Saves the maximized image, starting the dialog in ~/Downloads and
    /// refusing to overwrite whatever name is picked there.
    fn download_lightbox_image(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let downloads = crate::settings::downloads_dir();
        let filename = lightbox_filename(&path);
        let picker = cx.prompt_for_new_path(&downloads, Some(filename.as_str()));
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = match picker.await {
                Ok(Ok(Some(dest))) => {
                    let job = executor.spawn(async move {
                        let mut source = std::fs::File::open(&path)?;
                        let mut saved = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&dest)?;
                        std::io::copy(&mut source, &mut saved)?;
                        anyhow::Ok(())
                    });
                    job.await
                }
                Ok(Err(e)) => Err(e),
                _ => Ok(()),
            };
            weak.update_in(cx, |v, _, cx| {
                if let Err(e) = result {
                    v.error = Some(e.to_string());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Copies the maximized image to the clipboard.
    fn copy_lightbox_image(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let job = cx.background_executor().spawn(async move {
            let bytes = std::fs::read(&path)?;
            let (format, _) =
                sniff_format(&bytes).ok_or_else(|| anyhow::anyhow!("Unsupported image format"))?;
            anyhow::Ok(Image::from_bytes(format, bytes))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = job.await;
            weak.update_in(cx, |v, _, cx| match result {
                Ok(image) => cx.write_to_clipboard(ClipboardItem::new_image(&image)),
                Err(e) => {
                    v.error = Some(e.to_string());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn image_lightbox(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let path = self.images.lightbox.clone()?;
        let close = |v: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
            v.images.lightbox = None;
            cx.notify();
        };
        Some(
            div()
                .id("image-lightbox")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(surface::lightbox())
                .p_8()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(close))
                .child(
                    div()
                        .id("lightbox-content")
                        .max_w_full()
                        .max_h_full()
                        .rounded(radius::NODE)
                        .overflow_hidden()
                        .bg(surface::canvas())
                        .shadow(floating_shadow())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .context_menu({
                            let view = cx.weak_entity();
                            let copy = path.clone();
                            let download = path.clone();
                            move |menu, _, _| {
                                let copy = copy.clone();
                                let download = download.clone();
                                menu_frame(menu)
                                    .item(menu_item(
                                        ICON_COPY,
                                        "Copy image",
                                        &view,
                                        move |v, w, cx| {
                                            v.copy_lightbox_image(copy.clone(), w, cx);
                                        },
                                    ))
                                    .item(menu_item(
                                        ICON_DOWNLOAD,
                                        "Download image",
                                        &view,
                                        move |v, w, cx| {
                                            v.download_lightbox_image(download.clone(), w, cx);
                                        },
                                    ))
                            }
                        })
                        .child(
                            img(path)
                                .id("lightbox-photo")
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top_4()
                        .right_4()
                        .flex()
                        .gap_2()
                        .child(
                            icon_button_with(
                                "lightbox-copy",
                                ICON_COPY,
                                "Copy image",
                                Paint::secondary(),
                            )
                            .on_click(cx.listener(|v, _, w, cx| {
                                cx.stop_propagation();
                                if let Some(path) = v.images.lightbox.clone() {
                                    v.copy_lightbox_image(path, w, cx);
                                }
                            })),
                        )
                        .child(
                            icon_button_with(
                                "lightbox-download",
                                ICON_DOWNLOAD,
                                "Download image",
                                Paint::secondary(),
                            )
                            .on_click(cx.listener(|v, _, w, cx| {
                                cx.stop_propagation();
                                if let Some(path) = v.images.lightbox.clone() {
                                    v.download_lightbox_image(path, w, cx);
                                }
                            })),
                        )
                        .child(
                            icon_button_with(
                                "lightbox-close",
                                ICON_CLOSE,
                                "Close",
                                Paint::secondary(),
                            )
                            .on_click(cx.listener(close)),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn saved_names_carry_the_real_extension() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("duplex-lightbox-{}", Uuid::new_v4()));
        let store = Store::new(dir.clone());
        let mut png = std::io::Cursor::new(Vec::new());
        raster::DynamicImage::ImageRgb8(raster::RgbImage::new(2, 2))
            .write_to(&mut png, raster::ImageFormat::Png)?;
        let (hash, _) = store.import_reader(png.into_inner().as_slice())?;
        let path = store.path(hash);
        assert_eq!(
            lightbox_filename(&path),
            format!("image-{}.png", &hash.to_hex()[..8])
        );
        assert_eq!(
            sniff_format(&std::fs::read(&path)?),
            Some((ImageFormat::Png, "png"))
        );
        assert_eq!(
            sniff_format(b"<svg xmlns='x'/>").map(|(_, ext)| ext),
            Some("svg")
        );
        assert_eq!(
            crate::settings::downloads_dir(),
            crate::settings::home_dir().join("Downloads")
        );
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn inline_pictures_keep_their_shape_and_are_never_enlarged() {
        assert_eq!(inline_size(1280, 720), size(px(448.), px(252.)));
        assert_eq!(inline_size(600, 1200), size(px(160.), px(320.)));
        assert_eq!(inline_size(64, 48), size(px(64.), px(48.)));
    }

    #[::core::prelude::v1::test]
    fn supports_all_gpui_extensions_and_converts_tga() -> anyhow::Result<()> {
        for ext in Img::extensions() {
            assert!(supported(ext), "missing extension {ext}");
            assert!(supported(&ext.to_ascii_uppercase()));
        }
        assert!(supported("pnm"));
        assert!(!supported("txt"));
        assert_eq!(format(Path::new("photo.AVIF")).as_deref(), Some("avif"));

        let dir = std::env::temp_dir().join(format!("duplex-tga-{}", Uuid::new_v4()));
        let store = Store::new(dir.clone());
        let mut tga = std::io::Cursor::new(Vec::new());
        raster::DynamicImage::ImageRgb8(raster::RgbImage::new(2, 2))
            .write_to(&mut tga, raster::ImageFormat::Tga)?;
        let (hash, size) = store.import_reader(tga.into_inner().as_slice())?;
        let img_meta = ChatImage {
            format: "tga".into(),
            size,
            hash: *hash.as_bytes(),
        };
        let converted = display_path(&store, &img_meta)?;
        assert_ne!(converted, store.path(hash));
        assert!(std::fs::read(&converted)?.starts_with(b"\x89PNG\r\n\x1a\n"));

        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }
}
