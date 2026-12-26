//! Voice rooms: pixel-art scenes where everyone in the call stands as their bot.
//!
//! Before you join, the room sits behind a veil and your bot waits on the doormat next to
//! the Join button; nothing ever joins on its own. Once in, click a free tile to walk there,
//! or a couch, a log or a cushion to sit; click someone else to change how loud they are.
//!
//! The still picture fills the pane and is painted once per size as a crisp upscaled image;
//! see [`scenery`] for it and for everything that moves.

mod door;
mod layout;
mod manage;
mod person;
mod saved;
mod scenery;
mod share;
mod shared;
mod walk;
mod watch;

use super::*;
use crate::voice::Voice;
use crate::design::*;
use duplex_chat::VoiceRoom;
use duplex_creature::{Facing, Pose, talking};
use duplex_rooms::{Kind, Now, Plan, TILE, Tile};
use gpui::RenderImage;
use layout::Geometry;
use person::PersonCard;
use saved::SavedFile;
use scenery::{Pictures, upscale};
pub use person::Volumes;
pub use shared::{Choice, Shared};
pub(crate) use walk::Walks;
pub use watch::ScreenPicture;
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
    /// The room of the background you see.
    kind: Kind,
    /// Where its door leads.
    next_door: Option<Kind>,
    /// The accounts of those in the background's other rooms.
    elsewhere: Vec<PeerId>,
    occupants: Vec<Occupant>,
    joined: bool,
    /// You, and the free tile under the pointer, while you can go there.
    hover: Option<(PeerId, Tile)>,
    /// Whoever is under the pointer and has a card to open.
    pointed: Option<PeerId>,
    talk_step: Option<usize>,
    /// How far the room's sprites are into their loops, in milliseconds.
    sprite_ms: u64,
    /// Someone in the room shares their screen.
    presenting: bool,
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

    /// Whether they look at the shared screen; whoever shares looks at the others.
    fn watches(&self, o: &Occupant) -> bool {
        self.presenting && !o.presenting
    }

    fn now<'a>(&self, people: &'a [(Tile, bool)]) -> Now<'a> {
        Now {
            people,
            presenting: self.presenting,
        }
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
    /// Shares their screen.
    presenting: bool,
    local: bool,
    /// On their way somewhere; `tile` is what they walk over.
    walking: Option<walk::Spot>,
}

impl Occupant {
    /// The top-left of their bot in art pixels: on the floor, up on their seat, or between.
    fn at(&self, plan: &Plan) -> (f32, f32) {
        match self.walking {
            Some(spot) => (spot.x, spot.y),
            None => standing(plan, self.tile),
        }
    }

    fn bounds(&self, g: &Geometry, plan: &Plan) -> Bounds<Pixels> {
        let (x, y) = self.at(plan);
        art_bounds(g, x, y, TILE as f32, TILE as f32)
    }
}

/// Where the bot on a tile is drawn: on the floor, or up on its seat.
fn standing(plan: &Plan, tile: Tile) -> (f32, f32) {
    let (x, y) = plan.origin(tile);
    (x as f32, y as f32 - f32::from(plan.lift(tile)))
}

#[derive(Default)]
pub struct VoiceRoomUi {
    /// The room on screen, or the one that was last.
    pub shown: Option<VoiceRoomId>,
    /// Whether the background picker is open.
    pub picking: bool,
    thumbnails: Vec<(Kind, Arc<RenderImage>)>,
    /// Where the room was last painted, for turning the pointer into tiles and placing
    /// the moving shapes.
    geometry: Rc<Cell<Option<Geometry>>>,
    pub hover: Option<Tile>,
    /// Whose card is open.
    card: Option<PersonCard>,
    /// Counts up while someone talks, which moves them.
    talk_step: Option<usize>,
    ticker: Option<Task<()>>,
    pictures: Rc<RefCell<Option<Pictures>>>,
    sprites: scenery::SpriteClock,
    /// What a click opened about shared screens.
    float: Option<share::Float>,
    /// The screen you watch fills the window.
    full: Option<watch::Full>,
    /// Who is on their way in a room you are not in.
    walks: Walks,
    /// Renders the next step of whoever walks.
    next_step: Option<Task<()>>,
    /// Takes the keys while a screen or a panel about one is open, for Escape.
    keys: Option<FocusHandle>,
}

impl VoiceRoomUi {
    /// Closes whatever floats over the room, and says whether anything did.
    pub fn close_panels(&mut self) -> bool {
        let picking = std::mem::take(&mut self.picking);
        let card = self.card.take().is_some();
        self.close_float() || card || picking
    }

    /// Closes what is open about shared screens, which can be anywhere in the window.
    pub fn close_float(&mut self) -> bool {
        self.float.take().is_some()
    }
}

impl Voice {
    /// The tile of everyone on the floor of a room, you included once you joined.
    pub(crate) fn room_tiles(&self, call: [u8; 16]) -> Vec<(PeerId, Tile)> {
        let mut people = self.room_peers(call);
        if self.is_in_call(call) {
            people.push((self.me, self.local_tile()));
            people.sort_by_key(|(peer, _)| peer.0);
        }
        self.shared.background(call).place(&people)
    }
}

impl View {
    /// The room on screen, unless it was deleted.
    pub(super) fn shown_voice_room(&self) -> Option<&VoiceRoom> {
        let shown = self.voice_room.shown?;
        self.voice_rooms.iter().find(|room| room.id == shown)
    }

    /// Everyone in the room you see on their tile there, you included: on the floor once
    /// joined, on the doormat before. Then the accounts of those next door.
    fn occupants(&self, call: [u8; 16], cx: &App) -> (Vec<Occupant>, Vec<PeerId>) {
        let voice = self.voice.read(cx);
        let background = voice.shared.background(call);
        let here = self.room_in_view(call, cx);
        let walks = self.walks(call, cx);
        let now = cx.background_executor().now();
        let joined = voice.is_in_call(call);
        let remote = voice.rooms.get(&call);
        let presenters = voice.presenters(call);
        let mut elsewhere = Vec::new();
        let mut occupants: Vec<Occupant> = voice
            .room_tiles(call)
            .into_iter()
            .filter_map(|(peer, tile)| {
                let walking = walks.spot(peer, now);
                let (room, tile) = match walking {
                    Some(spot) => (spot.room, spot.tile),
                    None => background.locate(tile)?,
                };
                if room != here {
                    elsewhere.push(self.member_identity(peer));
                    return None;
                }
                let local = peer == self.peer;
                let state = remote
                    .and_then(|r| r.get(&peer))
                    .copied()
                    .unwrap_or_default();
                let identity = self.member_identity(peer);
                Some(Occupant {
                    peer,
                    identity,
                    name: self.member_display_name(peer).into(),
                    tile,
                    speaking: if local {
                        voice.local_speaking
                    } else {
                        state.speaking
                    },
                    muted: if local { voice.muted } else { state.muted },
                    deafened: if local {
                        voice.deafened
                    } else {
                        state.deafened
                    },
                    silenced: !local && voice.volumes.get(identity).silent(),
                    presenting: presenters.contains(&peer),
                    local,
                    walking,
                })
            })
            .collect();
        if !joined {
            occupants.push(Occupant {
                peer: self.peer,
                identity: self.member_identity(self.peer),
                name: self.member_display_name(self.peer).into(),
                tile: duplex_rooms::scene(here).plan.door,
                speaking: false,
                muted: false,
                deafened: false,
                silenced: false,
                presenting: false,
                local: true,
                walking: None,
            });
        }
        (occupants, elsewhere)
    }

    fn voice_room_talking(&self, cx: &App) -> bool {
        let Some(call) = self.voice_room.shown.map(call_of) else {
            return false;
        };
        let voice = self.voice.read(cx);
        (voice.is_in_call(call) && voice.local_speaking)
            || voice
                .rooms
                .get(&call)
                .is_some_and(|r| r.values().any(|p| p.speaking))
    }

    /// Moves talking bots while the room is on screen and someone talks, and stops as soon
    /// as nobody does. Under reduced motion they only hold their mouths open.
    pub(super) fn sync_voice_room_ticker(&mut self, cx: &mut Context<Self>) {
        if self.screen != Screen::Voice {
            self.voice_room.walks = Walks::default();
        }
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
        self.screen == Screen::Voice && !cx.reduce_motion() && self.voice_room_talking(cx)
    }

    /// Mute, deafen, share and leave, shared by the room and the sidebar's call bar.
    pub(super) fn voice_call_controls(&self, cx: &Context<Self>) -> [Control; 4] {
        let voice = self.voice.read(cx);
        let (muted, deafened) = (voice.muted, voice.deafened);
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
        .on_click(cx.listener(|v, _, _, cx| v.voice.update(cx, |voice, cx| voice.toggle_mute(cx))));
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
        .on_click(cx.listener(|v, _, _, cx| v.voice.update(cx, |voice, cx| voice.toggle_deafen(cx))));
        let leave = icon_button_with(
            "voice-leave",
            ICON_PHONE_OFF,
            "Leave voice",
            Paint::danger(),
        )
        .on_click(cx.listener(|v, _, _, cx| v.voice.update(cx, |voice, cx| voice.leave(cx))));
        [mute, deafen, self.share_button(cx), leave]
    }

    pub(super) fn voice_room_view(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(VoiceRoom { id, name }) = self.shown_voice_room().cloned() else {
            return div();
        };
        if let Some(watching) = self.watch_view(cx) {
            self.voice_room.walks = Walks::default();
            return watching;
        }
        let call = call_of(id);
        self.sync_walks(call, cx);
        let voice = self.voice.read(cx);
        let background = voice.shared.background(call);
        let kind = self.room_in_view(call, cx);
        let presenting = !voice.presenters(call).is_empty();
        let positional = voice.shared.positional(call);
        let plan = &duplex_rooms::scene(kind).plan;
        let joined = voice.is_in_call(call);
        let count = voice.participant_count(call);
        let (occupants, elsewhere) = self.occupants(call, cx);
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
            next_door: background.next_door(kind),
            elsewhere,
            presenting,
            occupants,
            joined,
            hover,
            pointed,
            talk_step: self.voice_room.talk_step,
            sprite_ms: self.voice_room.sprites.now(cx),
        });
        self.schedule_sprites(&frame, cx);

        let picking = self.voice_room.picking;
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
                        v.voice.update(cx, |voice, cx| voice.toggle_room_positional(call, cx));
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
                                let settings = v.app_settings.clone();
                                v.voice.update(cx, |voice, cx| voice.join(call, &settings, cx));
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
        let marks = self
            .voice_room
            .geometry
            .get()
            .map(|g| self.screen_marks(&frame, &g, cx))
            .unwrap_or_default();
        let door = self
            .voice_room
            .geometry
            .get()
            .and_then(|g| self.door_mark(&frame, &g, cx));
        let stage = div()
            .id("voice-room")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when(hover.is_some() || pointed.is_some(), |d| d.cursor_pointer())
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                let tile = v.voice_room_tile_at(ev.position, cx);
                if v.voice_room.hover != tile {
                    v.voice_room.hover = tile;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, ev: &MouseDownEvent, _, cx| {
                    let tile = v.voice_room_tile_at(ev.position, cx);
                    let was_open = v.voice_room.card.as_ref().map(|c| c.peer);
                    let closed = v.voice_room.close_panels();
                    let person = tile.and_then(|tile| v.voice_room_person_at(tile, cx));
                    if let Some(peer) = person.filter(|&p| Some(p) != was_open) {
                        v.open_person_card(peer, cx);
                    } else if closed {
                        cx.notify();
                    } else if let Some(tile) = tile {
                        v.voice.update(cx, |voice, cx| {
                            let background = voice.shared.background(call);
                            voice.move_to(background.tile_in(kind, tile), cx);
                        });
                    }
                }),
            )
            .children(self.voice_room.stage_layers(&frame, cx))
            .child(self.overlay_canvas(frame))
            .children(door)
            .children(marks)
            .child(controls)
            .children(card)
            .when(picking, |d| d.child(self.background_picker(call, background, cx)));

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
            self.voice_room.thumbnails = Kind::BACKGROUNDS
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
                            v.voice_room.hover = None;
                            v.voice.update(cx, |voice, cx| voice.set_room_background(call, kind, cx));
                            cx.notify();
                        }))
                },
            ))
    }

    /// The tile under the pointer, in the room you see.
    fn voice_room_tile_at(&self, position: Point<Pixels>, cx: &App) -> Option<Tile> {
        let g = self.voice_room.geometry.get()?;
        let (x, y) = g.to_art(f32::from(position.x), f32::from(position.y));
        let room = self.room_in_view(call_of(self.voice_room.shown?), cx);
        duplex_rooms::scene(room).plan.pick(x, y)
    }

    /// Someone else standing on a tile, once you are in the room with them.
    fn voice_room_person_at(&self, tile: Tile, cx: &App) -> Option<PeerId> {
        let call = call_of(self.voice_room.shown?);
        if !self.voice.read(cx).is_in_call(call) {
            return None;
        }
        let (here, _) = self.occupants(call, cx);
        here.into_iter()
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

/// Seats can face sideways and everyone else looks at you, until there is a screen to watch.
fn facing(scene: &duplex_rooms::Scene, tile: Tile, watching: bool) -> Facing {
    look(scene.facing(tile, watching))
}

fn look(facing: duplex_rooms::Facing) -> Facing {
    match facing {
        duplex_rooms::Facing::Front => Facing::Front,
        duplex_rooms::Facing::Left => Facing::Left,
        duplex_rooms::Facing::Right => Facing::Right,
        duplex_rooms::Facing::Back => Facing::Back,
    }
}

fn paint_person(
    g: &Geometry,
    scene: &duplex_rooms::Scene,
    o: &Occupant,
    watching: bool,
    talk_step: Option<usize>,
    window: &mut Window,
) {
    let (x, y) = o.at(&scene.plan);
    let (pose, hop) = match (o.speaking, talk_step) {
        // Everyone starts somewhere else in the loop.
        (true, Some(step)) => talking(step.wrapping_add(o.identity.0.as_bytes()[0].into())),
        (true, None) => (Pose::Talk, 0),
        (false, _) => (Pose::Idle, 0),
    };
    let (hop, facing) = match o.walking {
        Some(spot) => (hop.max(spot.hop), look(spot.facing)),
        None => (hop, facing(scene, o.tile, watching)),
    };
    let hop = f32::from(hop);
    // The shadow stays on the ground and shrinks under a hop.
    let (inset, tile) = (3. + hop, TILE as f32);
    let oval = art_bounds(g, x + inset, y + tile - 3., tile - 2. * inset, 3.);
    window.paint_quad(fill(oval, art_color(scene.shadow)).corner_radii(px(g.len(1.5))));
    let mut bot = o.bounds(g, &scene.plan);
    bot.origin.y -= px(g.len(hop));
    paint_bot(
        o.identity,
        facing,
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
        paint_person(g, scene, o, false, None, window);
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
    let ((x, top), tile) = (o.at(plan), TILE as f32);
    let beside = top + tile / 2.;
    let y = match o.walking {
        Some(_) => top,
        None => plan.origin(o.tile).1 as f32,
    };
    let in_line = o.walking.is_none()
        && [o.tile.y.wrapping_sub(1), o.tile.y + 1]
        .into_iter()
        .any(|y| plan.lift(Tile { y, ..o.tile }) > 0);
    let ((x, y), left, up) = match plan.facing(o.tile) {
        duplex_rooms::Facing::Right if in_line => (g.at(x, beside), width, height / 2.),
        duplex_rooms::Facing::Left if in_line => (g.at(x + tile, beside), px(0.), height / 2.),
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
