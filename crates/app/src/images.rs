use super::*;
use crate::design::*;
use duplex_chat::ChatImage;
use duplex_files::{Hash, Store};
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
    Loading { _job: Task<()> },
    Ready(PathBuf),
    Offline,
    Failed,
}

pub struct Images {
    channel: ChannelId,
    previews: HashMap<Hash, Preview>,
    slots: Arc<async_lock::Semaphore>,
    pub lightbox: Option<PathBuf>,
}

impl Images {
    pub fn new(channel: ChannelId) -> Self {
        Self {
            channel,
            previews: HashMap::new(),
            slots: Arc::new(async_lock::Semaphore::new(3)),
            lightbox: None,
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

impl View {
    pub fn load_images(&mut self, cx: &mut Context<Self>) {
        let Some(db) = self.db.as_ref() else { return };
        if self.images.channel != self.active {
            self.images = Images::new(self.active);
        }
        let store = db.images(self.active);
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
                    Some(Preview::Offline) if self.changes.online(author) => {}
                    Some(_) => continue,
                    None => {}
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
                        if !changes.online(author) {
                            return Preview::Offline;
                        }
                        if changes
                            .fetch(&store, author, hash, image.size)
                            .await
                            .is_err()
                        {
                            return Preview::Failed;
                        }
                    }
                    display_path(&store, &image)
                        .map(Preview::Ready)
                        .unwrap_or(Preview::Failed)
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
        let status_box = |label: &'static str| {
            div()
                .id(("image", index))
                .mt_1()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(FIELD))
                .text_xs()
                .text_color(rgb(MUTED))
                .child(label)
        };
        match self.images.previews.get(&hash) {
            Some(Preview::Ready(path)) => {
                let popup_path = path.clone();
                div()
                    .id(("image", index))
                    .mt_1()
                    .flex()
                    .items_start()
                    .child(
                        div()
                            .id(("photo-frame", index))
                            .cursor_pointer()
                            .rounded_lg()
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgb(LINE))
                            .bg(rgb(FIELD))
                            .hover(|s| s.border_color(rgb(MUTED)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.images.lightbox = Some(popup_path.clone());
                                cx.notify();
                            }))
                            .child(
                                img(path.clone())
                                    .id(("photo", index))
                                    .max_w(px(448.))
                                    .max_h(px(320.))
                                    .object_fit(ObjectFit::Contain)
                                    .with_fallback(|| {
                                        div()
                                            .px_3()
                                            .py_2()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child("Image unavailable")
                                            .into_any_element()
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            Some(Preview::Loading { .. }) => status_box("Loading image…").into_any_element(),
            Some(Preview::Offline) => status_box("Image · sender offline").into_any_element(),
            Some(Preview::Failed) => status_box("Retry image")
                .cursor_pointer()
                .text_color(rgb(ACCENT))
                .hover(|s| s.border_color(rgb(ACCENT)))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.images.previews.remove(&hash);
                    v.load_images(cx);
                    cx.notify();
                }))
                .into_any_element(),
            None => status_box("Unsupported image").into_any_element(),
        }
    }

    pub fn image_lightbox(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let path = self.images.lightbox.clone()?;
        Some(
            div()
                .id("image-lightbox")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x000000cc))
                .p_8()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|v, _, _, cx| {
                    v.images.lightbox = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("lightbox-close")
                        .absolute()
                        .top_4()
                        .right_4()
                        .size_8()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .bg(rgb(FIELD))
                        .border_1()
                        .border_color(rgb(LINE))
                        .text_color(rgb(MUTED))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(TEXT)).border_color(rgb(MUTED)))
                        .child(icon("\u{e711}"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.images.lightbox = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("lightbox-content")
                        .max_w_full()
                        .max_h_full()
                        .rounded_lg()
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(PANEL))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            img(path)
                                .id("lightbox-photo")
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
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
