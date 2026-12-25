//! The screen you watch, in place of the room or filling the window.

use super::*;

/// How long the controls stay over a full-size screen after the pointer moved.
const CONTROLS_STAY: Duration = Duration::from_secs(2);

/// The newest picture of the screen you watch. A view of its own, so a new picture changes
/// nothing else.
#[derive(Default)]
pub struct ScreenPicture {
    image: Option<Arc<RenderImage>>,
}

impl ScreenPicture {
    /// Wraps a decoded picture for the window without copying it.
    pub fn image(picture: duplex_screen::Picture) -> Option<Arc<RenderImage>> {
        // Blue comes first in both.
        let pixels =
            raster::RgbaImage::from_raw(picture.width, picture.height, picture.pixels)?;
        Some(Arc::new(RenderImage::new(vec![raster::Frame::new(pixels)])))
    }

    /// Replaces the picture. The old one leaves the windows' memory too, which would
    /// otherwise fill up with every picture there was.
    pub fn show(&mut self, image: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if let Some(old) = std::mem::replace(&mut self.image, image) {
            cx.drop_image(old, None);
        }
        cx.notify();
    }
}

impl Render for ScreenPicture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let image = self.image.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let Some(image) = image else { return };
                let size = image.size(0);
                let size = (size.width.0 as f32, size.height.0 as f32);
                let at = letterbox(bounds, size, window.scale_factor());
                let _ = window.paint_image(at, at, Corners::default(), image, 0, false);
            },
        )
        .size_full()
    }
}

/// The largest box of the picture's shape inside `bounds`, on whole device pixels. One that
/// fits exactly is shown pixel by pixel.
fn letterbox(bounds: Bounds<Pixels>, (w, h): (f32, f32), scale: f32) -> Bounds<Pixels> {
    let device = |v: Pixels| f32::from(v) * scale;
    let (left, top) = (device(bounds.left()).ceil(), device(bounds.top()).ceil());
    let width = (device(bounds.right()).floor() - left).max(0.);
    let height = (device(bounds.bottom()).floor() - top).max(0.);
    let fit = (width / w).min(height / h);
    let (w, h) = ((w * fit).round(), (h * fit).round());
    Bounds::new(
        point(
            px((left + ((width - w) / 2.).floor()) / scale),
            px((top + ((height - h) / 2.).floor()) / scale),
        ),
        size(px(w / scale), px(h / scale)),
    )
}

impl View {
    /// Whether the room you are in is on screen.
    pub(super) fn shows_the_call(&self, cx: &App) -> bool {
        let shown = self.voice_room.shown.filter(|_| self.screen == Screen::Voice);
        shown.is_some_and(|room| self.voice.read(cx).is_in_call(call_of(room)))
    }

    /// Whose screen fills the room's place.
    fn watched(&self, cx: &App) -> Option<PeerId> {
        let peer = self.voice.read(cx).watching()?;
        self.shows_the_call(cx).then_some(peer)
    }

    /// Goes back from the full window to the room's place, then to the room. Says whether
    /// there was anything to go back from.
    pub(in crate) fn close_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.watched(cx).is_none() {
            return false;
        }
        if self.voice_room.full.is_some() {
            self.leave_full(window);
            cx.notify();
        } else {
            self.voice.update(cx, |voice, cx| voice.stop_watching(cx));
        }
        true
    }

    /// A screen that went out of sight is not watched anymore, and gives the window back.
    pub(in crate) fn sync_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watched(cx).is_some() {
            return;
        }
        if self.voice_room.full.is_some() {
            self.leave_full(window);
        }
        if self.voice.read(cx).watching().is_some() {
            let voice = self.voice.downgrade();
            cx.defer(move |cx| {
                let _ = voice.update(cx, |voice, cx| voice.stop_watching(cx));
            });
        }
    }

    pub(super) fn take_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = self.voice_room.keys.get_or_insert_with(|| cx.focus_handle());
        window.focus(keys, cx);
    }

    /// Where keys go while nothing else in the window has them.
    pub(in crate) fn key_target(&self) -> Option<Div> {
        let keys = self.voice_room.keys.as_ref()?;
        Some(div().absolute().size_0().track_focus(keys))
    }

    fn toggle_full(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_room.full.is_some() {
            self.leave_full(window);
        } else {
            let entered = !window.is_fullscreen();
            if entered {
                window.toggle_fullscreen();
            }
            self.voice_room.full = Some(Full {
                entered,
                controls: None,
            });
            self.show_controls(cx);
        }
        cx.notify();
    }

    fn leave_full(&mut self, window: &mut Window) {
        let full = self.voice_room.full.take();
        // Someone who had the window that large before keeps it.
        if full.is_some_and(|f| f.entered) && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }

    /// Shows the controls over a full-size screen until the pointer rests.
    fn show_controls(&mut self, cx: &mut Context<Self>) {
        let Some(full) = self.voice_room.full.as_mut() else {
            return;
        };
        if full.controls.is_none() {
            cx.notify();
        }
        let timer = cx.background_executor().timer(CONTROLS_STAY);
        full.controls = Some(cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(full) = v.voice_room.full.as_mut() {
                    full.controls = None;
                    cx.notify();
                }
            });
        }));
    }

    /// The screen in place of the room, with the way back above it.
    pub(super) fn watch_view(&self, cx: &Context<Self>) -> Option<Div> {
        let peer = self.watched(cx)?;
        let view = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col();
        if self.voice_room.full.is_some() {
            return Some(view);
        }
        Some(
            view.child(toolbar(surface::workspace()).children(self.watch_controls(peer, cx)))
                .children(self.error_bar(cx))
                .child(
                    div()
                        .debug_selector(|| "watched-screen".into())
                        .flex_1()
                        .min_h_0()
                        .p(px(1.))
                        .child(self.watched_screen(peer, cx)),
                ),
        )
    }

    /// The screen over the whole window.
    pub(in crate) fn full_screen(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let full = self.voice_room.full.as_ref()?;
        let peer = self.watched(cx)?;
        let controls = full.controls.is_some() || self.voice_room.float.is_some();
        Some(
            div()
                .id("full-screen")
                .debug_selector(|| "full-screen".into())
                .absolute()
                .inset_0()
                .occlude()
                .bg(surface::app())
                .on_mouse_move(cx.listener(|v, _, _, cx| v.show_controls(cx)))
                .child(self.watched_screen(peer, cx))
                .when(controls, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(px(16.))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .occlude()
                                    .on_mouse_move(cx.listener(|v, _, _, cx| v.show_controls(cx)))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .w(px(480.))
                                    .p_1()
                                    .rounded(radius::POPOVER)
                                    .bg(surface::popover())
                                    .border_1()
                                    .border_color(border::default())
                                    .children(self.watch_controls(peer, cx)),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    /// The picture, or whose it will be while it is on its way.
    fn watched_screen(&self, peer: PeerId, cx: &Context<Self>) -> Div {
        let picture = self.voice.read(cx).watched_picture();
        div().size_full().map(|d| match picture {
            Some((picture, true)) => d.child(picture),
            _ => d.flex().items_center().justify_center().child(
                div()
                    .opacity(0.5)
                    .child(bot_avatar(self.member_identity(peer), true, 64.)),
            ),
        })
    }

    /// Back, whose screen it is, the call, and the full window.
    fn watch_controls(&self, peer: PeerId, cx: &Context<Self>) -> Vec<AnyElement> {
        let several = self.others_presenting(cx).len() > 1;
        let full = self.voice_room.full.is_some();
        let name = div()
            .min_w_0()
            .truncate()
            .type_style(Type::Section)
            .text_color(text::primary())
            .child(self.member_display_name(peer));
        let who = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(bot_avatar(self.member_identity(peer), true, 22.))
            .child(name);
        let who = if several {
            control("watch-other", Paint::ghost())
                .role(Role::Button)
                .aria_label("Choose a screen")
                .debug_selector(|| "watch-other".into())
                .min_w_0()
                .h(px(metric::CONTROL))
                .px(px(6.))
                .gap_1()
                .rounded(radius::BUTTON)
                .child(who)
                .child(icon(ICON_CHEVRON_DOWN).small())
                .on_click(cx.listener(|v, ev: &ClickEvent, window, cx| {
                    v.open_shares(ev.position(), window, cx);
                }))
                .into_any_element()
        } else {
            who.px(px(6.)).into_any_element()
        };
        let back = icon_button("watch-back", ICON_CHEVRON_LEFT, "Back to the room")
            .debug_selector(|| "watch-back".into())
            .on_click(cx.listener(|v, _, window, cx| {
                v.leave_full(window);
                v.close_screen(window, cx);
            }));
        let size = icon_button(
            "watch-full",
            if full { ICON_MINIMIZE } else { ICON_FIT },
            if full { "Exit full screen" } else { "Full screen" },
        )
        .debug_selector(|| "watch-full".into())
        .on_click(cx.listener(|v, _, window, cx| v.toggle_full(window, cx)));
        let mut controls = vec![
            back.into_any_element(),
            who,
            div().flex_1().into_any_element(),
        ];
        let call = self.voice_call_controls(cx);
        controls.extend(call.map(IntoElement::into_any_element));
        controls.push(size.into_any_element());
        controls
    }
}

/// The screen you watch fills the window.
pub(super) struct Full {
    /// The window was not full-screen before.
    entered: bool,
    /// Runs while the controls show.
    controls: Option<Task<()>>,
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` attribute.
    use super::{Bounds, ScreenPicture, letterbox, point, px, size};

    #[test]
    fn pictures_keep_their_shape_on_whole_pixels() {
        for scale in [1., 1.25, 1.5, 2.] {
            let pane = Bounds::new(point(px(253.3), px(88.7)), size(px(1187.), px(803.)));
            for (w, h) in [(1920., 1080.), (1080., 1920.), (3440., 1440.), (640., 480.)] {
                let at = letterbox(pane, (w, h), scale);
                for edge in [at.left(), at.top(), at.right(), at.bottom()] {
                    let device = f32::from(edge) * scale;
                    assert!((device - device.round()).abs() < 1e-2, "{device} at {scale}");
                }
                assert!(at.left() >= pane.left() && at.right() <= pane.right());
                assert!(at.top() >= pane.top() && at.bottom() <= pane.bottom());
                let shape = f32::from(at.size.width) / f32::from(at.size.height);
                assert!((shape / (w / h) - 1.).abs() < 0.01);
                let gap = (pane.size.width - at.size.width).min(pane.size.height - at.size.height);
                assert!(gap <= px(2.), "smaller than it could be: {gap}");
            }
        }
        // Pixel by pixel when it fits exactly.
        let screen = Bounds::new(point(px(0.), px(0.)), size(px(1280.), px(720.)));
        assert_eq!(letterbox(screen, (1920., 1080.), 1.5), screen);
    }

    #[test]
    fn a_broken_picture_is_not_shown() {
        let picture = |bytes: usize| duplex_screen::Picture {
            width: 2,
            height: 2,
            pixels: vec![0; bytes],
        };
        assert!(ScreenPicture::image(picture(16)).is_some());
        assert!(ScreenPicture::image(picture(15)).is_none());
    }
}
