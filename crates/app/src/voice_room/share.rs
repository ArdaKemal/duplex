//! Sharing your screen and opening someone else's: the button by the other call controls,
//! the panel it opens, the television in the room and the marks on those who present.

use super::*;
use crate::voice::{Failed, Sharing};
use duplex_screen::{FrameRate, Quality, Resolution, Source, SourceKind};

const PANEL_WIDTH: f32 = 320.;

/// What a click opened about shared screens, and where.
pub(super) struct Float {
    at: Point<Pixels>,
    what: What,
}

enum What {
    /// What to share and how good, or how to stop.
    Share {
        /// Missing until the system has listed them.
        sources: Option<Vec<Source>>,
        _listing: Option<Task<()>>,
    },
    /// Whose screen to open.
    Watch,
}

impl View {
    /// Everyone else who shares their screen in your call.
    pub(super) fn others_presenting(&self, cx: &App) -> Vec<PeerId> {
        let voice = self.voice.read(cx);
        let Some(active) = voice.active_call else {
            return Vec::new();
        };
        let mut presenters = voice.presenters(active.call);
        presenters.retain(|&peer| peer != self.peer);
        presenters
    }

    pub(super) fn share_button(&self, cx: &Context<Self>) -> Control {
        let sharing = self.voice.read(cx).sharing() != Sharing::No;
        icon_button_with(
            "voice-share",
            ICON_SCREEN_SHARE,
            if sharing {
                "Sharing your screen"
            } else {
                "Share your screen"
            },
            if sharing {
                Paint::tonal()
            } else {
                Paint::quiet()
            },
        )
        .debug_selector(|| "voice-share".into())
        .on_click(cx.listener(|v, ev: &ClickEvent, window, cx| {
            v.open_share_panel(ev.position(), window, cx);
        }))
    }

    /// Offers the screens someone shares, for the sidebar's call bar.
    pub(in crate) fn watch_button(&self, cx: &Context<Self>) -> Option<Control> {
        let others = self.others_presenting(cx);
        let tip = self.screen_tip(&others)?;
        Some(
            icon_button_with("voice-watch", ICON_MONITOR, "Open screen", Paint::tonal())
                .tip_with(move || tip.clone())
                .debug_selector(|| "voice-watch".into())
                .on_click(cx.listener(|v, ev: &ClickEvent, window, cx| {
                    v.open_shares(ev.position(), window, cx);
                })),
        )
    }

    fn screen_tip(&self, presenters: &[PeerId]) -> Option<SharedString> {
        let names: Vec<_> = presenters
            .iter()
            .map(|&peer| self.member_display_name(peer))
            .collect();
        (!names.is_empty()).then(|| names.join(", ").into())
    }

    fn open_share_panel(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sharing = self.voice.read(cx).sharing() != Sharing::No;
        if !sharing && duplex_screen::system_picks() {
            self.start_share(None, cx);
            return;
        }
        let listing = (!sharing).then(|| {
            cx.spawn(async move |weak, cx| {
                let sources = cx
                    .background_spawn(async { duplex_screen::sources() })
                    .await;
                let _ = weak.update(cx, |v, cx| {
                    let Some(Float {
                        what: What::Share { sources: listed, .. },
                        ..
                    }) = &mut v.voice_room.float
                    else {
                        return;
                    };
                    match sources {
                        Ok(sources) => *listed = Some(sources),
                        Err(error) => {
                            v.voice_room.float = None;
                            let error = format!("Could not list the screens: {error:#}");
                            v.voice.update(cx, |_, cx| cx.emit(Failed(error)));
                        }
                    }
                    cx.notify();
                });
            })
        });
        let what = What::Share {
            sources: None,
            _listing: listing,
        };
        self.open_float(Float { at, what }, window, cx);
    }

    fn open_float(&mut self, float: Float, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_room.float = Some(float);
        // Elsewhere, whoever is writing goes on afterwards.
        if self.screen == Screen::Voice || window.focused(cx).is_none() {
            self.take_keys(window, cx);
        }
        cx.notify();
    }

    /// Opens the screen that is shared, asks which if there are several, and lets you stop
    /// if it is only yours.
    pub(super) fn open_shares(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.others_presenting(cx)[..] {
            [] => {
                if self.voice.read(cx).sharing() != Sharing::No {
                    self.open_share_panel(at, window, cx);
                }
            }
            [peer] => self.open_screen(peer, window, cx),
            _ => {
                let what = What::Watch;
                self.open_float(Float { at, what }, window, cx);
            }
        }
    }

    /// Shows someone's screen in place of the room you are in.
    pub(super) fn open_screen(
        &mut self,
        peer: PeerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.voice_room.float = None;
        let Some(active) = self.voice.read(cx).active_call else {
            return;
        };
        let room = self.voice_rooms.iter().find(|r| call_of(r.id) == active.call);
        if let Some(id) = room.map(|room| room.id) {
            if !self.shows_the_call(cx) {
                self.run(Command::ShowVoice(id), window, cx);
            }
            self.voice.update(cx, |voice, cx| voice.watch(peer, cx));
            self.take_keys(window, cx);
        }
        cx.notify();
    }

    fn start_share(&mut self, source: Option<duplex_screen::SourceId>, cx: &mut Context<Self>) {
        self.voice_room.float = None;
        let quality = self.app_settings.share_quality;
        self.voice
            .update(cx, |voice, cx| voice.start_share(source, quality, cx));
        cx.notify();
    }

    fn set_share_quality(&mut self, quality: Quality, cx: &mut Context<Self>) {
        self.app_settings.share_quality = quality;
        self.voice
            .update(cx, |voice, _| voice.set_share_quality(quality));
        self.save_switches(cx);
    }

    /// The television and the marks on those who present, once you are in the room.
    pub(super) fn screen_marks(
        &self,
        frame: &Frame,
        g: &Geometry,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        if !frame.joined || !frame.presenting {
            return Vec::new();
        }
        let scene = duplex_rooms::scene(frame.kind);
        let place = |b: Bounds<Pixels>| b.origin - point(px(g.origin.0), px(g.origin.1));
        // The tile behind is not where a click goes.
        let view = cx.weak_entity();
        let unhover = Rc::new(move |_: &MouseMoveEvent, _: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |v, cx| {
                if v.voice_room.hover.take().is_some() {
                    cx.notify();
                }
            });
        });
        let mut marks = Vec::new();
        if let Some(screen) = scene.screen {
            let bounds = art_bounds(
                g,
                screen.x as f32,
                screen.y as f32,
                screen.width as f32,
                screen.height as f32,
            );
            let at = place(bounds);
            let others = self.others_presenting(cx);
            let tip = self
                .screen_tip(&others)
                .unwrap_or_else(|| self.member_display_name(self.peer).into());
            let glow = art_color([255, 255, 255, 38]);
            marks.push(
                div()
                    .id("room-screen")
                    .debug_selector(|| "room-screen".into())
                    .role(Role::Button)
                    .aria_label("Open screen")
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .occlude()
                    .on_mouse_move({
                        let unhover = unhover.clone();
                        move |ev, window, cx| unhover(ev, window, cx)
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(glow))
                    .tip_with(move || tip.clone())
                    .on_click(cx.listener(|v, ev: &ClickEvent, window, cx| {
                        v.voice_room.close_panels();
                        v.open_shares(ev.position(), window, cx);
                    }))
                    .into_any_element(),
            );
        }
        const MARK: f32 = metric::CONTROL_SMALL;
        for (i, o) in frame.occupants.iter().enumerate().filter(|(_, o)| o.presenting) {
            let bot = o.bounds(g, &scene.plan);
            let at = place(bot);
            let (peer, local, name) = (o.peer, o.local, o.name.clone());
            marks.push(
                icon_button_small(
                    ("room-presenter", i),
                    ICON_MONITOR,
                    "Open screen",
                    Paint::quiet(),
                )
                .tip_with(move || name.clone())
                .debug_selector(move || format!("presenter {}", peer.0))
                .absolute()
                .left(at.x + (bot.size.width - px(MARK)) / 2.)
                .top((at.y - px(MARK + 2.)).max(px(2.)))
                .occlude()
                .on_mouse_move({
                        let unhover = unhover.clone();
                        move |ev, window, cx| unhover(ev, window, cx)
                    })
                .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                    v.voice_room.close_panels();
                    if local {
                        v.open_share_panel(ev.position(), window, cx);
                    } else {
                        v.open_screen(peer, window, cx);
                    }
                }))
                .into_any_element(),
            );
        }
        marks
    }

    /// Whatever is open about shared screens, over everything else in the window.
    pub(in crate) fn screen_float(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let float = self.voice_room.float.as_ref()?;
        self.voice.read(cx).active_call?;
        let panel = match &float.what {
            What::Share { sources, .. } => self.share_panel(sources.as_deref(), cx),
            What::Watch => self.watch_list(cx)?,
        };
        // Away from the edge the click was near.
        let low = float.at.y > window.viewport_size().height / 2.;
        let gap = point(px(0.), px(if low { -20. } else { 20. }));
        let panel = panel
            .occlude()
            .rounded(radius::POPOVER)
            .bg(surface::popover())
            .border_1()
            .border_color(border::default())
            .shadow(floating_shadow());
        let backdrop = div()
            .id("screen-float")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.voice_room.float = None;
                    cx.notify();
                }),
            )
            .child(
                anchored()
                    .position(float.at + gap)
                    .anchor(if low { Anchor::BottomLeft } else { Anchor::TopLeft })
                    .snap_to_window_with_margin(px(8.))
                    .child(panel.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())),
            );
        Some(deferred(backdrop).with_priority(1).into_any_element())
    }

    fn share_panel(&self, sources: Option<&[Source]>, cx: &Context<Self>) -> Div {
        let quality = self.app_settings.share_quality;
        let sharing = self.voice.read(cx).sharing() != Sharing::No;
        let choice = |id: ElementId, label: String, chosen: bool, to: Quality| {
            let name = label.clone();
            small_button(id, Paint::quiet())
                .selected(chosen, Paint::selected())
                .debug_selector(move || name.clone())
                .child(label)
                .on_click(cx.listener(move |v, _, _, cx| v.set_share_quality(to, cx)))
        };
        let quality_row = div()
            .flex()
            .items_center()
            .justify_between()
            .p_2()
            .child(
                div().flex().children(Resolution::ALL.into_iter().enumerate().map(
                    |(i, resolution)| {
                        choice(
                            ("share-resolution", i).into(),
                            format!("{}p", resolution.height()),
                            quality.resolution == resolution,
                            Quality { resolution, ..quality },
                        )
                    },
                )),
            )
            .child(
                div().flex().children(FrameRate::ALL.into_iter().enumerate().map(
                    |(i, frame_rate)| {
                        choice(
                            ("share-rate", i).into(),
                            frame_rate.fps().to_string(),
                            quality.frame_rate == frame_rate,
                            Quality { frame_rate, ..quality },
                        )
                        .tip_with(move || format!("{} fps", frame_rate.fps()).into())
                    },
                )),
            );
        let panel = div().w(px(PANEL_WIDTH)).flex().flex_col();
        if sharing {
            return panel.child(quality_row).child(
                div().p_2().pt_0().flex().flex_col().child(
                    button("share-stop", Paint::danger())
                        .debug_selector(|| "share-stop".into())
                        .child("Stop sharing")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.voice_room.float = None;
                            v.voice.update(cx, |voice, cx| voice.stop_share(cx));
                            cx.notify();
                        })),
                ),
            );
        }
        let rows = sources.unwrap_or_default().iter().enumerate().map(|(i, source)| {
            let (glyph, screen) = match source.kind {
                SourceKind::Screen => (ICON_MONITOR, true),
                SourceKind::Window => (ICON_APP_WINDOW, false),
            };
            let id = source.id.clone();
            nav_item(("share-source", i), false)
                .role(Role::Button)
                .child(icon(glyph))
                .child(div().flex_1().min_w_0().truncate().child(source.name.clone()))
                // Tells screens apart that are named alike.
                .when(screen, |row| {
                    row.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(text::muted())
                            .child(format!("{} × {}", source.width, source.height)),
                    )
                })
                .on_click(cx.listener(move |v, _, _, cx| v.start_share(Some(id.clone()), cx)))
        });
        panel
            .child(quality_row)
            .child(div().h(px(1.)).bg(border::subtle()))
            .child(
                div()
                    .id("share-sources")
                    .min_h(px(metric::ROW + 16.))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
    }

    fn watch_list(&self, cx: &Context<Self>) -> Option<Div> {
        let others = self.others_presenting(cx);
        if others.is_empty() {
            return None;
        }
        let rows = others.into_iter().enumerate().map(|(i, peer)| {
            nav_item(("watch-peer", i), false)
                .role(Role::Button)
                .debug_selector(move || format!("watch {}", peer.0))
                .child(bot_avatar(self.member_identity(peer), true, 20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(self.member_display_name(peer)),
                )
                .on_click(cx.listener(move |v, _, window, cx| v.open_screen(peer, window, cx)))
        });
        Some(div().w(px(220.)).p_2().flex().flex_col().children(rows))
    }
}

#[cfg(test)]
mod tests {
    use duplex_rooms::{Kind, MAX_COLS, MAX_ROWS, TILE, Tile};

    #[test]
    fn a_screen_never_takes_clicks_meant_for_someone() {
        for kind in Kind::ALL {
            let scene = duplex_rooms::scene(kind);
            let Some(screen) = scene.screen else { continue };
            assert!(scene.plan.walkable(screen.presenter));
            for tile in (0..MAX_ROWS).flat_map(|y| (0..MAX_COLS).map(move |x| Tile { x, y })) {
                if !scene.plan.walkable(tile) {
                    continue;
                }
                let (x, y) = scene.plan.origin(tile);
                let (x, y) = (x as i32, y as i32 - i32::from(scene.plan.lift(tile)));
                let apart = x >= screen.x + screen.width as i32
                    || x + TILE as i32 <= screen.x
                    || y >= screen.y + screen.height as i32;
                assert!(apart, "{} {tile:?} at {y}, screen ends {}", kind.name(), screen.y + screen.height as i32);
            }
        }
    }
}
