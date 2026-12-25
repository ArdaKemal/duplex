//! Voice rooms: pixel-art scenes where everyone in the call stands as their bot.
//!
//! Before you join, the room sits behind a veil and your bot waits on the doormat next to
//! the Join button; nothing ever joins on its own. Once in, click a free tile to walk there,
//! or a couch, a log or a cushion to sit; click someone else to change how loud they are.
//!
//! The still picture fills the pane and is painted once per size as a crisp upscaled image;
//! see [`scenery`] for it and for everything that moves.

mod layout;
mod manage;
mod person;
mod saved;
mod scenery;
mod shared;

use super::*;
use crate::design::*;
use duplex_chat::VoiceRoom;
use duplex_creature::{Facing, Pose, talking};
use duplex_rooms::{Kind, Plan, TILE, Tile};
use gpui::RenderImage;
use layout::Geometry;
use person::{PersonCard, Volumes};
use saved::SavedFile;
use scenery::{Pictures, upscale};
pub use shared::Choice;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// How long one step of the talking loop lasts.
const TALK_STEP: Duration = Duration::from_millis(120);

/// Room kept free under the doormat for the Join button or the call controls.
const CONTROLS: f32 = 56.;

/// What peers call a room by in a call. Everyone knows it by the same id.
pub fn call_of(room: VoiceRoomId) -> [u8; 16] {
    room.0.into_bytes()
}

/// What the room shows in one frame.
struct Frame {
    kind: Kind,
    occupants: Vec<Occupant>,
    joined: bool,
    /// You, and the free tile under the pointer, while you can go there.
    hover: Option<(PeerId, Tile)>,
    /// Whoever is under the pointer and has a card to open.
    pointed: Option<PeerId>,
    talk_step: Option<usize>,
    /// How far the room's sprites are into their loops, in milliseconds.
    sprite_ms: u64,
}

impl Frame {
    /// Where everyone in the call is and whether they talk, for the parts of the room that
    /// come and go with people.
    fn people(&self) -> Vec<(Tile, bool)> {
        self.occupants
            .iter()
            .filter(|o| self.joined || !o.local)
            .map(|o| (o.tile, o.speaking))
            .collect()
    }
}

/// Someone standing in the room.
#[derive(Clone)]
struct Occupant {
    /// Their device; `identity` is the account behind it.
    peer: PeerId,
    identity: PeerId,
    name: SharedString,
    tile: Tile,
    speaking: bool,
    muted: bool,
    deafened: bool,
    /// You turned them all the way down.
    silenced: bool,
    local: bool,
}

#[derive(Default)]
pub struct VoiceRoomUi {
    /// The room on screen, or the one that was last.
    pub shown: Option<VoiceRoomId>,
    shared: shared::Shared,
    /// Whether the background picker is open.
    pub picking: bool,
    thumbnails: Vec<(Kind, Arc<RenderImage>)>,
    /// Where the room was last painted, for turning the pointer into tiles and placing
    /// the moving shapes.
    geometry: Rc<Cell<Option<Geometry>>>,
    pub hover: Option<Tile>,
    /// Whose card is open.
    card: Option<PersonCard>,
    volumes: Volumes,
    /// Counts up while someone talks, which moves them.
    talk_step: Option<usize>,
    ticker: Option<Task<()>>,
    pictures: Rc<RefCell<Option<Pictures>>>,
    sprites: scenery::SpriteClock,
}

impl VoiceRoomUi {
    /// Starts with the shared picks and the volumes saved for a workspace in `dir`.
    pub fn load(dir: &std::path::Path, workspace: impl std::fmt::Display) -> Self {
        let shared = dir.join(format!("voice-room-{workspace}.json"));
        let volumes = dir.join(format!("voice-volumes-{workspace}.json"));
        Self {
            shared: shared::Shared::load(shared),
            volumes: Volumes::load(volumes),
            ..Self::default()
        }
    }

    /// Closes whatever floats over the room, and says whether anything did.
    pub fn close_panels(&mut self) -> bool {
        let picking = std::mem::take(&mut self.picking);
        self.card.take().is_some() || picking
    }
}

impl View {
    /// The room on screen, unless it was deleted.
    pub(super) fn shown_voice_room(&self) -> Option<&VoiceRoom> {
        let shown = self.voice_room.shown?;
        self.voice_rooms.iter().find(|room| room.id == shown)
    }

    /// Where people can stand and sit in a room as it looks now.
    pub(super) fn room_plan(&self, call: [u8; 16]) -> &'static Plan {
        &duplex_rooms::scene(self.voice_room.shared.background(call)).plan
    }

    /// The tile of everyone on the floor of a room, you included once you joined.
    fn room_tiles(&self, call: [u8; 16]) -> Vec<(PeerId, Tile)> {
        let mut people = self.voice_room_peers(call);
        if self.voice.is_in_call(call) {
            people.push((self.peer, self.voice.local_tile()));
            people.sort_by_key(|(peer, _)| peer.0);
        }
        self.room_plan(call).place(&people)
    }

    /// Everyone in a room on their tile, you included: on the floor once joined, on the
    /// doormat before.
    fn occupants(&self, call: [u8; 16]) -> Vec<Occupant> {
        let plan = self.room_plan(call);
        let joined = self.voice.is_in_call(call);
        let remote = self.voice.rooms.get(&call);
        let mut occupants: Vec<Occupant> = self
            .room_tiles(call)
            .into_iter()
            .map(|(peer, tile)| {
                let local = peer == self.peer;
                let state = remote
                    .and_then(|r| r.get(&peer))
                    .copied()
                    .unwrap_or_default();
                let identity = self.member_identity(peer);
                Occupant {
                    peer,
                    identity,
                    name: self.member_display_name(peer).into(),
                    tile,
                    speaking: if local {
                        self.voice.local_speaking
                    } else {
                        state.speaking
                    },
                    muted: if local { self.voice.muted } else { state.muted },
                    deafened: if local {
                        self.voice.deafened
                    } else {
                        state.deafened
                    },
                    silenced: !local && self.voice_room.volumes.get(identity).silent(),
                    local,
                }
            })
            .collect();
        if !joined {
            occupants.push(Occupant {
                peer: self.peer,
                identity: self.member_identity(self.peer),
                name: self.member_display_name(self.peer).into(),
                tile: plan.door,
                speaking: false,
                muted: false,
                deafened: false,
                silenced: false,
                local: true,
            });
        }
        occupants
    }

    fn voice_room_talking(&self) -> bool {
        let Some(call) = self.voice_room.shown.map(call_of) else {
            return false;
        };
        (self.voice.is_in_call(call) && self.voice.local_speaking)
            || self
                .voice
                .rooms
                .get(&call)
                .is_some_and(|r| r.values().any(|p| p.speaking))
    }

    /// Moves talking bots while the room is on screen and someone talks, and stops as soon
    /// as nobody does. Under reduced motion they only hold their mouths open.
    pub(super) fn sync_voice_room_ticker(&mut self, cx: &mut Context<Self>) {
        if !self.voice_room_animates(cx) {
            self.voice_room.ticker = None;
            self.voice_room.talk_step = None;
            return;
        }
        if self.voice_room.ticker.is_some() {
            return;
        }
        self.voice_room.talk_step = Some(0);
        let executor = cx.background_executor().clone();
        self.voice_room.ticker = Some(cx.spawn(async move |weak, cx| {
            loop {
                executor.timer(TALK_STEP).await;
                let keep = weak.update(cx, |view, cx| {
                    let keep = view.voice_room_animates(cx);
                    view.voice_room.talk_step = view
                        .voice_room
                        .talk_step
                        .filter(|_| keep)
                        .map(|step| step.wrapping_add(1));
                    if !keep {
                        view.voice_room.ticker = None;
                    }
                    cx.notify();
                    keep
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn voice_room_animates(&self, cx: &App) -> bool {
        self.screen == Screen::Voice && !cx.reduce_motion() && self.voice_room_talking()
    }

    /// Mute, deafen and leave, shared by the room and the sidebar's call bar.
    pub(super) fn voice_call_controls(&self, cx: &Context<Self>) -> [Control; 3] {
        let muted = self.voice.muted;
        let deafened = self.voice.deafened;
        let mute = icon_button_with(
            "voice-mute",
            if muted { ICON_MIC_OFF } else { ICON_MIC },
            if muted { "Unmute" } else { "Mute" },
            if muted {
                Paint::tonal_danger()
            } else {
                Paint::quiet()
            },
        )
        .on_click(cx.listener(|v, _, _, cx| v.toggle_voice_mute(cx)));
        let deafen = icon_button_with(
            "voice-deafen",
            if deafened {
                ICON_HEADPHONE_OFF
            } else {
                ICON_HEADPHONES
            },
            if deafened { "Undeafen" } else { "Deafen" },
            if deafened {
                Paint::tonal_danger()
            } else {
                Paint::quiet()
            },
        )
        .on_click(cx.listener(|v, _, _, cx| v.toggle_voice_deafen(cx)));
        let leave = icon_button_with(
            "voice-leave",
            ICON_PHONE_OFF,
            "Leave voice",
            Paint::danger(),
        )
        .on_click(cx.listener(|v, _, _, cx| v.leave_voice(cx)));
        [mute, deafen, leave]
    }

    pub(super) fn voice_room_view(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(VoiceRoom { id, name }) = self.shown_voice_room().cloned() else {
            return div();
        };
        let call = call_of(id);
        let kind = self.voice_room.shared.background(call);
        let plan = self.room_plan(call);
        let joined = self.voice.is_in_call(call);
        let occupants = self.occupants(call);
        let count = occupants.iter().filter(|o| o.tile != plan.door).count();
        let hover = self
            .voice_room
            .hover
            .filter(|&tile| {
                joined && plan.walkable(tile) && occupants.iter().all(|o| o.tile != tile)
            })
            .map(|tile| (self.member_identity(self.peer), tile));
        let pointed = self
            .voice_room
            .hover
            .filter(|_| joined)
            .and_then(|tile| occupants.iter().find(|o| o.tile == tile && !o.local))
            .map(|o| o.peer);
        // The card goes when the person does, or when you leave.
        let carded = self
            .voice_room
            .card
            .as_ref()
            .filter(|_| joined)
            .and_then(|card| occupants.iter().find(|o| o.peer == card.peer))
            .cloned();
        if carded.is_none() {
            self.voice_room.card = None;
        }
        let frame = Rc::new(Frame {
            kind,
            occupants,
            joined,
            hover,
            pointed,
            talk_step: self.voice_room.talk_step,
            sprite_ms: self.voice_room.sprites.now(cx),
        });
        self.schedule_sprites(&frame, cx);

        let picking = self.voice_room.picking;
        let positional = self.voice_room.shared.positional(call);
        let header = toolbar(surface::workspace())
            .child(icon(ICON_HEADPHONES).color(text::muted()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Section)
                    .text_color(text::primary())
                    .child(name),
            )
            .when(count > 0, |bar| {
                bar.child(
                    div()
                        .type_style(Type::Meta)
                        .text_color(text::muted())
                        .child(count.to_string()),
                )
            })
            .child(div().flex_1())
            .child(
                icon_button("room-positional", ICON_EAR, "Positional audio")
                    .debug_selector(|| "room-positional".into())
                    .selected(positional, Paint::selected())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.toggle_room_positional(call, cx);
                    })),
            )
            .child(
                icon_button("room-background", ICON_IMAGE, "Change background")
                    .selected(picking, Paint::selected())
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.voice_room.card = None;
                        v.voice_room.picking = !v.voice_room.picking;
                        v.load_thumbnails(window.scale_factor());
                        cx.notify();
                    })),
            );

        let controls = div()
            .absolute()
            .bottom(px(8.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .map(|row| {
                if joined {
                    row.child(
                        div()
                            .occlude()
                            .flex()
                            .gap_1()
                            .p_1()
                            .rounded(radius::POPOVER)
                            .bg(surface::popover())
                            .border_1()
                            .border_color(border::default())
                            .children(self.voice_call_controls(cx)),
                    )
                } else {
                    row.child(
                        button("voice-join", Paint::primary())
                            .child(icon(ICON_HEADPHONES))
                            .child("Join")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.join_voice(call, cx);
                                v.sync_voice_room_ticker(cx);
                            })),
                    )
                }
            });

        let card = self
            .voice_room
            .card
            .as_ref()
            .zip(carded)
            .zip(self.voice_room.geometry.get())
            .map(|((card, o), g)| self.person_card(card, &o, plan, &g, cx));
        let stage = div()
            .id("voice-room")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when(hover.is_some() || pointed.is_some(), |d| d.cursor_pointer())
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                let tile = v.voice_room_tile_at(ev.position);
                if v.voice_room.hover != tile {
                    v.voice_room.hover = tile;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, ev: &MouseDownEvent, _, cx| {
                    let tile = v.voice_room_tile_at(ev.position);
                    let was_open = v.voice_room.card.as_ref().map(|c| c.peer);
                    let closed = v.voice_room.close_panels();
                    let person = tile.and_then(|tile| v.voice_room_person_at(tile));
                    if let Some(peer) = person.filter(|&p| Some(p) != was_open) {
                        v.open_person_card(peer, cx);
                    } else if closed {
                        cx.notify();
                    } else if let Some(tile) = tile {
                        v.move_in_voice_room(tile, cx);
                    }
                }),
            )
            .children(self.voice_room.stage_layers(&frame, cx))
            .child(self.overlay_canvas(frame))
            .child(controls)
            .children(card)
            .when(picking, |d| d.child(self.background_picker(call, kind, cx)));

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(self.error_bar(cx))
            .child(stage)
    }

    /// Names, and the veil before you join, over the moving shapes.
    fn overlay_canvas(&self, frame: Rc<Frame>) -> impl IntoElement {
        let geometry = self.voice_room.geometry.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if let Some(g) = geometry.get() {
                    paint_overlay(&g, &frame, bounds, window, cx);
                }
            },
        )
        .absolute()
        .size_full()
    }

    fn load_thumbnails(&mut self, scale: f32) {
        if self.voice_room.thumbnails.is_empty() {
            self.voice_room.thumbnails = Kind::ALL
                .map(|k| (k, upscale(&[k.thumbnail()], scale.ceil() as u32)))
                .into();
        }
    }

    /// The scenes to choose from. The choice is the whole room's, not just yours.
    fn background_picker(
        &self,
        call: [u8; 16],
        current: Kind,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .top_2()
            .right_2()
            .occlude()
            .flex()
            .gap_2()
            .p_2()
            .rounded(radius::POPOVER)
            .bg(surface::popover())
            .border_1()
            .border_color(border::default())
            .children(self.voice_room.thumbnails.iter().enumerate().map(
                |(i, &(kind, ref picture))| {
                    let paint = if kind == current {
                        Paint::current_workspace()
                    } else {
                        Paint::workspace_card()
                    };
                    control(("room-scene", i), paint)
                        .role(Role::Button)
                        .aria_label(kind.name())
                        .flex_col()
                        .items_start()
                        .gap_1()
                        .p_1()
                        .rounded(radius::BUTTON)
                        .child(
                            img(picture.clone())
                                .w(px(160.))
                                .h(px(100.))
                                .rounded(radius::CONTROL),
                        )
                        .child(
                            div()
                                .type_style(Type::Nav)
                                .text_color(text::primary())
                                .child(kind.name()),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.voice_room.picking = false;
                            v.set_room_background(call, kind, cx);
                            cx.notify();
                        }))
                },
            ))
    }

    fn voice_room_tile_at(&self, position: Point<Pixels>) -> Option<Tile> {
        let g = self.voice_room.geometry.get()?;
        let (x, y) = g.to_art(f32::from(position.x), f32::from(position.y));
        self.room_plan(call_of(self.voice_room.shown?)).pick(x, y)
    }

    /// Someone else standing on a tile, once you are in the room with them.
    fn voice_room_person_at(&self, tile: Tile) -> Option<PeerId> {
        let call = call_of(self.voice_room.shown?);
        if !self.voice.is_in_call(call) {
            return None;
        }
        self.occupants(call)
            .into_iter()
            .find(|o| o.tile == tile && !o.local)
            .map(|o| o.peer)
    }
}

fn art_color([r, g, b, a]: duplex_rooms::Rgba) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: f32::from(a) / 255.,
    }
}

/// Bounds of an art-pixel box in logical pixels.
fn art_bounds(g: &Geometry, x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    let (left, top) = g.at(x, y);
    Bounds::new(point(px(left), px(top)), size(px(g.len(w)), px(g.len(h))))
}

/// The pane's lower corners are round, and a clip is not.
fn pane_corners() -> Corners<Pixels> {
    Corners {
        bottom_left: radius::PANE_INNER,
        bottom_right: radius::PANE_INNER,
        ..Corners::default()
    }
}

/// Where the bot on a tile is drawn: on the floor, or up on its seat.
fn bot_bounds(g: &Geometry, plan: &Plan, tile: Tile) -> Bounds<Pixels> {
    let (x, y) = plan.origin(tile);
    let y = y as f32 - f32::from(plan.lift(tile));
    art_bounds(g, x as f32, y, TILE as f32, TILE as f32)
}

/// Seats can face sideways; everyone else looks at you.
fn facing(plan: &Plan, tile: Tile) -> Facing {
    match plan.facing(tile) {
        duplex_rooms::Facing::Front => Facing::Front,
        duplex_rooms::Facing::Left => Facing::Left,
        duplex_rooms::Facing::Right => Facing::Right,
    }
}

fn paint_person(
    g: &Geometry,
    scene: &duplex_rooms::Scene,
    o: &Occupant,
    talk_step: Option<usize>,
    window: &mut Window,
) {
    let (x, y) = scene.plan.origin(o.tile);
    let y = y as f32 - f32::from(scene.plan.lift(o.tile));
    let (pose, hop) = match (o.speaking, talk_step) {
        // Everyone starts somewhere else in the loop.
        (true, Some(step)) => talking(step.wrapping_add(o.identity.0.as_bytes()[0].into())),
        (true, None) => (Pose::Talk, 0),
        (false, _) => (Pose::Idle, 0),
    };
    let hop = f32::from(hop);
    // The shadow stays on the ground and shrinks under a hop.
    let (inset, tile) = (3. + hop, TILE as f32);
    let oval = art_bounds(g, x as f32 + inset, y + tile - 3., tile - 2. * inset, 3.);
    window.paint_quad(fill(oval, art_color(scene.shadow)).corner_radii(px(g.len(1.5))));
    let mut bot = bot_bounds(g, &scene.plan, o.tile);
    bot.origin.y -= px(g.len(hop));
    paint_bot(
        o.identity,
        facing(&scene.plan, o.tile),
        pose,
        BotFrame::Full,
        BotLook::Normal,
        bot,
        window,
    );
}

/// Names over everything; before you join, the veil and your bot waiting at the door.
fn paint_overlay(
    g: &Geometry,
    frame: &Frame,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let scene = duplex_rooms::scene(frame.kind);
    let (waiting, inside): (Vec<_>, Vec<_>) = frame
        .occupants
        .iter()
        .partition(|o| o.local && !frame.joined);
    for o in inside {
        paint_label(g, &scene.plan, o, frame.pointed == Some(o.peer), window, cx);
    }
    if !frame.joined {
        let veil = fill(bounds, fade(surface::workspace(), 0.5));
        window.paint_quad(veil.corner_radii(pane_corners()));
    }
    for o in waiting {
        paint_person(g, scene, o, None, window);
        paint_label(g, &scene.plan, o, false, window, cx);
    }
}

/// The name by a bot, brighter while they talk, with a mic or speaker mark when they
/// have turned either off, and a speaker mark when you have turned them down to nothing.
fn paint_label(
    g: &Geometry,
    plan: &Plan,
    o: &Occupant,
    pointed: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let color = if o.speaking || pointed {
        text::primary()
    } else {
        text::secondary()
    };
    let font = window.text_style().font();
    let shape = |name: SharedString| {
        let run = TextRun {
            len: name.len(),
            font: font.clone(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(name, px(11.), &[run], None)
    };
    // Names stay within about a tile and a half, so neighbors stay readable.
    let widest = px(g.len(TILE as f32 * 1.5).max(48.));
    let mut line = shape(o.name.clone());
    if line.width > widest {
        let end = line.index_for_x(widest - px(8.)).unwrap_or(o.name.len());
        line = shape(format!("{}…", o.name[..end].trim_end()).into());
    }
    let theirs = if o.deafened {
        Some(ICON_HEADPHONE_OFF)
    } else if o.muted {
        Some(ICON_MIC_OFF)
    } else {
        None
    };
    let marks = [
        theirs.map(|glyph| (glyph, semantic::error())),
        o.silenced.then_some((ICON_VOLUME_OFF, text::secondary())),
    ];
    let icon_size = px(11.);
    let gap = px(3.);
    let width = line.width + (icon_size + gap) * marks.iter().flatten().count() as f32 + px(10.);
    let height = px(16.);
    // Under the feet or the seat. On a log running away from you, behind the back instead,
    // so it never covers whoever sits next along.
    let (x, y) = plan.origin(o.tile);
    let (x, y, tile) = (x as f32, y as f32, TILE as f32);
    let beside = y + tile / 2. - f32::from(plan.lift(o.tile));
    let in_line = [o.tile.y.wrapping_sub(1), o.tile.y + 1]
        .into_iter()
        .any(|y| plan.lift(Tile { y, ..o.tile }) > 0);
    let ((x, y), left, up) = match facing(plan, o.tile) {
        Facing::Right if in_line => (g.at(x, beside), width, height / 2.),
        Facing::Left if in_line => (g.at(x + tile, beside), px(0.), height / 2.),
        _ => (g.at(x + tile / 2., y + tile), width / 2., px(1.)),
    };
    let label = Bounds::new(point(px(x) - left, px(y) - up), size(width, height));
    window.paint_quad(fill(label, fade(surface::app(), 0.72)).corner_radii(px(4.)));
    let mut x = label.left() + px(5.);
    for (glyph, color) in marks.into_iter().flatten() {
        let at = Bounds::new(
            point(x, label.top() + (height - icon_size) / 2.),
            size(icon_size, icon_size),
        );
        let _ = window.paint_svg(
            at,
            glyph.into(),
            None,
            TransformationMatrix::unit(),
            color.into(),
            cx,
        );
        x += icon_size + gap;
    }
    let _ = line.paint(
        point(x, label.top()),
        height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}
