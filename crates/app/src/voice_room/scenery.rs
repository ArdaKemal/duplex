//! The room itself: its still picture, the furniture and people row by row, and whatever
//! moves.
//!
//! Effects (fire, light, fireflies) are one-color SVGs that the window animates on its own,
//! so a crackling fire never re-renders the app. Sprites do, but only when one of them
//! changes its picture.

use super::*;
use duplex_rooms::{Anim, Image, Pose as ShapePose, Scene};
use gpui::{Easing, Task, TimedTransformation, Transformation, radians, size};
use std::{ops::Range, sync::OnceLock, time::Instant};

/// Pixel art needs few frames; this keeps a lit fire cheap.
const ANIMATION_FPS: f32 = 12.;
/// Sprites changing at different moments share a render when they are closer than this.
const SPRITE_STEP: Duration = Duration::from_millis(1000 / 12);

/// A room's pictures at one size.
pub(super) struct Pictures {
    kind: Kind,
    art: u32,
    view: duplex_rooms::View,
    back: Arc<RenderImage>,
    /// In the order of the scene's fronts.
    fronts: Vec<Arc<RenderImage>>,
    /// In the order of the scene's sprites, each with all its frames.
    sprites: Vec<Arc<RenderImage>>,
}

impl Pictures {
    fn new(kind: Kind, art: u32, view: duplex_rooms::View) -> Self {
        let scene = duplex_rooms::scene(kind);
        let front = |f: &duplex_rooms::Front| upscale(std::slice::from_ref(&f.image), art);
        Self {
            kind,
            art,
            view,
            back: upscale(&[duplex_rooms::picture(kind, view)], art),
            fronts: scene.fronts.iter().map(front).collect(),
            sprites: scene
                .sprites
                .iter()
                .map(|s| upscale(&s.frames, art))
                .collect(),
        }
    }
}

/// Runs while a room with sprites is on screen.
#[derive(Default)]
pub(super) struct SpriteClock {
    started: Option<Instant>,
    /// Renders the app again when the next picture is due.
    next: Option<Task<()>>,
}

impl SpriteClock {
    /// Milliseconds into the sprites' loops; under reduced motion they hold their first
    /// picture.
    pub fn now(&mut self, cx: &App) -> u64 {
        if cx.reduce_motion() {
            return 0;
        }
        self.started
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_millis() as u64
    }
}

/// What one canvas of the stage paints: steps from the back, where each floor row is two,
/// its furniture and then its people.
type Steps = Range<u8>;

/// The stage from the back: canvases, and after each the effects of a floor row, or of no
/// row for those over everyone.
fn layers(scene: &Scene) -> Vec<(Steps, Option<u8>)> {
    let mut rows: Vec<u8> = scene.anims.iter().filter_map(|a| a.row).collect();
    rows.sort_unstable();
    rows.dedup();
    let mut from = 0;
    let mut layers = Vec::with_capacity(rows.len() + 1);
    for row in rows {
        let to = 2 * row + 1;
        layers.push((from..to, Some(row)));
        from = to;
    }
    layers.push((from..2 * scene.plan.rows, None));
    layers
}

impl VoiceRoomUi {
    /// The room and everyone in it, out to the corners of the pane.
    pub(super) fn stage_layers(&self, frame: &Rc<Frame>, cx: &App) -> Vec<AnyElement> {
        let people = frame.people();
        let mut elements = vec![self.back_canvas(frame.kind).into_any_element()];
        for (steps, row) in layers(duplex_rooms::scene(frame.kind)) {
            let canvas = self.steps_canvas(frame.clone(), people.clone(), steps);
            elements.push(canvas.into_any_element());
            if let Some(g) = self.geometry.get() {
                let shapes = moving_shapes(frame.kind, row, frame.now(&people), &g, cx.reduce_motion());
                elements.extend(shapes.map(IntoElement::into_any_element));
            }
        }
        elements
    }

    /// Fits the room into the pane and paints its still picture.
    fn back_canvas(&self, kind: Kind) -> impl IntoElement {
        let geometry = self.geometry.clone();
        let cache = self.pictures.clone();
        let pictures = cache.clone();
        canvas(
            move |bounds, window, _| {
                let scene = duplex_rooms::scene(kind);
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let g = Geometry::fit(
                    (f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
                    size,
                    window.scale_factor(),
                    (scene.width, scene.height),
                    CONTROLS,
                );
                if geometry.replace(Some(g)) != Some(g) {
                    // The moving shapes are placed from the geometry: lay them out again.
                    window.request_animation_frame();
                }
                let (x, y, width, height) = g.view(size);
                let view = duplex_rooms::View {
                    x,
                    y,
                    width,
                    height,
                };
                let mut cache = cache.borrow_mut();
                if cache
                    .as_ref()
                    .is_none_or(|p| (p.kind, p.art, p.view) != (kind, g.art, view))
                {
                    *cache = Some(Pictures::new(kind, g.art, view));
                }
                g
            },
            move |bounds, g, window, _| {
                if let Some(p) = pictures.borrow().as_ref() {
                    let v = p.view;
                    let whole =
                        art_bounds(&g, v.x as f32, v.y as f32, v.width as f32, v.height as f32);
                    let _ =
                        window.paint_image(bounds, whole, pane_corners(), p.back.clone(), 0, false);
                }
            },
        )
        .absolute()
        .size_full()
    }

    /// Paints some of the rows of furniture and people over the still picture.
    fn steps_canvas(
        &self,
        frame: Rc<Frame>,
        people: Vec<(Tile, bool)>,
        steps: Steps,
    ) -> impl IntoElement {
        let geometry = self.geometry.clone();
        let pictures = self.pictures.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let Some(g) = geometry.get() else { return };
                let pictures = pictures.borrow();
                let Some(p) = pictures.as_ref() else { return };
                for step in steps {
                    if step % 2 == 0 {
                        paint_furniture(&g, &frame, p, frame.now(&people), step / 2, window);
                    } else {
                        paint_row(&g, &frame, step / 2, window);
                    }
                }
            },
        )
        .absolute()
        .size_full()
    }
}

impl View {
    /// Renders again when a sprite is due to change. Only a render of the room asks for the
    /// next one, so this ends when the room leaves the screen.
    pub(super) fn schedule_sprites(&mut self, frame: &Frame, cx: &mut Context<Self>) {
        let scene = duplex_rooms::scene(frame.kind);
        if self.voice_room.sprites.next.is_some() || cx.reduce_motion() {
            return;
        }
        let Some(wait) = scene.next_frame(frame.sprite_ms, frame.now(&frame.people())) else {
            return;
        };
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(wait).max(SPRITE_STEP));
        self.voice_room.sprites.next = Some(cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |view, cx| {
                view.voice_room.sprites.next = None;
                if view.screen == Screen::Voice {
                    cx.notify();
                }
            });
        }));
    }
}

/// Pictures of one size scaled up by whole pixels, as the BGRA frames of one image.
pub(super) fn upscale(frames: &[Image], art: u32) -> Arc<RenderImage> {
    let frames: Vec<_> = frames
        .iter()
        .map(|img| {
            let mut buf = raster::RgbaImage::new(img.width * art, img.height * art);
            for (x, y, out) in buf.enumerate_pixels_mut() {
                let [r, g, b, a] = img.pixels[(y / art * img.width + x / art) as usize];
                out.0 = [b, g, r, a];
            }
            raster::Frame::new(buf)
        })
        .collect();
    Arc::new(RenderImage::new(frames))
}

/// Each room's moving shapes as SVG markup, built once.
fn shape_svgs(kind: Kind) -> &'static [Vec<u8>] {
    static SVGS: OnceLock<[Vec<Vec<u8>>; Kind::ALL.len()]> = OnceLock::new();
    let all = SVGS.get_or_init(|| {
        Kind::ALL.map(|k| {
            duplex_rooms::scene(k)
                .anims
                .iter()
                .map(|a| a.svg().into_bytes())
                .collect()
        })
    });
    &all[Kind::ALL.iter().position(|&k| k == kind).unwrap_or(0)]
}

/// The effects of one floor row, or those over everyone, that show right now: SVGs the
/// window keeps moving without rendering the app.
fn moving_shapes(
    kind: Kind,
    row: Option<u8>,
    now: Now,
    g: &Geometry,
    still: bool,
) -> impl Iterator<Item = Svg> {
    duplex_rooms::scene(kind)
        .anims
        .iter()
        .zip(shape_svgs(kind))
        .filter(move |(a, _)| a.row == row && a.shows(now))
        .map(move |(a, data)| {
            let (x, y) = g.at(a.x as f32, a.y as f32);
            svg()
                .data(data)
                .absolute()
                .left(px(x - g.origin.0))
                .top(px(y - g.origin.1))
                .w(px(g.len(a.width as f32)))
                .h(px(g.len(a.height as f32)))
                .text_color(art_color(a.color))
                .with_timed_transformation(timed(a, g, still))
        })
}

/// `still` is for reduced motion, which shows the start of a motion: what swings hangs
/// straight then.
fn timed(anim: &Anim, g: &Geometry, still: bool) -> TimedTransformation {
    let pose = |p: ShapePose| {
        let turn = if still { 0. } else { p.turn };
        Transformation::translate(point(px(g.len(p.dx)), px(g.len(p.dy))))
            .with_scaling(size(p.scale.0, p.scale.1))
            .with_rotation(radians(turn.to_radians()))
            .with_alpha(p.alpha)
    };
    let (from, to, back) = anim.motion.ends();
    let period = Duration::from_millis(u64::from(anim.motion.period_ms()));
    let mut timed = TimedTransformation::new(period)
        .from(pose(from))
        .to(pose(to));
    if back {
        timed = timed.alternate().with_easing(Easing::EaseInOut);
    }
    timed.with_max_fps(ANIMATION_FPS)
}

/// What stands in a row, over whoever is behind it: whoever stands behind a couch is partly
/// hidden by it, and whoever sits on it is not.
fn paint_furniture(
    g: &Geometry,
    frame: &Frame,
    p: &Pictures,
    now: Now,
    row: u8,
    window: &mut Window,
) {
    let scene = duplex_rooms::scene(frame.kind);
    let mut paint = |i: &Image, picture: &Arc<RenderImage>, index: usize| {
        let b = art_bounds(g, i.x as f32, i.y as f32, i.width as f32, i.height as f32);
        let _ = window.paint_image(b, b, Corners::default(), picture.clone(), index, false);
    };
    for (f, picture) in scene.fronts.iter().zip(&p.fronts) {
        if f.row == row {
            paint(&f.image, picture, 0);
        }
    }
    for (s, picture) in scene.sprites.iter().zip(&p.sprites) {
        if s.row == row && s.shows(now) {
            let index = s.frame(frame.sprite_ms);
            paint(&s.frames[index], picture, index);
        }
    }
}

/// The people of a row, and your bot where a click would take you.
fn paint_row(g: &Geometry, frame: &Frame, row: u8, window: &mut Window) {
    let scene = duplex_rooms::scene(frame.kind);
    if let Some((me, tile)) = frame.hover.filter(|(_, tile)| tile.y == row) {
        let watching = frame.occupants.iter().any(|o| o.local && frame.watches(o));
        paint_bot(
            me,
            facing(scene, tile, watching),
            Pose::Idle,
            BotFrame::Full,
            BotLook::Ghost,
            {
                let (x, y) = standing(&scene.plan, tile);
                art_bounds(g, x, y, TILE as f32, TILE as f32)
            },
            window,
        );
    }
    for o in &frame.occupants {
        if o.tile.y == row {
            paint_person(g, scene, o, frame.watches(o), frame.talk_step, window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;

    #[test]
    fn every_row_is_painted_once_and_effects_come_between_furniture_and_people() {
        let scene = duplex_rooms::scene(Kind::Campfire);
        let rows = scene.plan.rows;
        // The room's own effects, on rows of the test's choosing.
        let with = |chosen: &[u8]| {
            let mut anims = scene.anims.clone();
            for (i, anim) in anims.iter_mut().enumerate() {
                anim.row = chosen.get(i).copied();
            }
            layers(&Scene {
                anims,
                plan: scene.plan.clone(),
                fronts: Vec::new(),
                sprites: Vec::new(),
                ..*scene
            })
        };
        assert_eq!(with(&[]), [(0..2 * rows, None)]);
        assert_eq!(
            with(&[2, 0, 2]),
            [(0..1, Some(0)), (1..5, Some(2)), (5..2 * rows, None)]
        );
    }
}
