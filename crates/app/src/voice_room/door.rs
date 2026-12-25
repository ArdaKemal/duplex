//! The door between two rooms of a background: everyone is in the same call, and you see
//! the room your bot is in.

use super::*;

/// Heads over the door; more are a number.
const HEADS: usize = 3;
const HEAD: f32 = 18.;

impl Voice {
    /// The room of the background you are in, or would come into.
    pub(crate) fn inside(&self, call: [u8; 16]) -> Kind {
        let background = self.shared.background(call);
        self.local_tile()
            .filter(|_| self.is_in_call(call))
            .and_then(|tile| background.locate(tile))
            .map_or(background.rooms()[0], |(room, _)| room)
    }

    /// Sends your bot through the door of a room.
    pub(crate) fn go_next_door(&mut self, from: Kind, cx: &mut Context<Self>) {
        let Some(call) = self.active_call.map(|a| a.call) else {
            return;
        };
        let background = self.shared.background(call);
        let Some(next) = background.next_door(from) else {
            return;
        };
        let taken: Vec<Tile> = background
            .place(&self.room_peers(call))
            .into_iter()
            .map(|(_, tile)| tile)
            .collect();
        if let Some(tile) = background.arrive(next, &taken) {
            self.move_to(tile, cx);
        }
    }
}

impl View {
    /// The door, with the heads of whoever is behind it. Once you joined, it takes you there.
    pub(super) fn door_mark(
        &self,
        frame: &Frame,
        g: &Geometry,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let door = duplex_rooms::scene(frame.kind).door?;
        let next = frame.next_door?;
        let room = frame.kind;
        let bounds = art_bounds(
            g,
            door.x as f32,
            door.y as f32,
            door.width as f32,
            door.height as f32,
        );
        let at = bounds.origin - point(px(g.origin.0), px(g.origin.1));
        let there = &frame.elsewhere;
        // Room for the number instead of the last head.
        let heads = if there.len() > HEADS { HEADS - 1 } else { HEADS };
        let more = there.len().saturating_sub(heads);
        let people = div()
            .debug_selector(|| "next-door".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(4.))
            .bg(fade(surface::app(), 0.72))
            .children(there.iter().take(heads).map(|&who| bot_avatar(who, true, HEAD)))
            .when(more > 0, |d| {
                d.child(
                    div()
                        .px(px(2.))
                        .type_style(Type::Meta)
                        .text_color(text::secondary())
                        .child(format!("+{more}")),
                )
            });
        let glow = art_color([255, 255, 255, 30]);
        Some(
            div()
                .id("room-door")
                .debug_selector(|| "room-door".into())
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .flex()
                .items_center()
                .justify_center()
                .when(!there.is_empty(), |d| d.child(people))
                .when(frame.joined, |d| {
                    d.role(Role::Button)
                        .aria_label(next.name())
                        .occlude()
                        .cursor_pointer()
                        .hover(move |s| s.bg(glow))
                        .tip(next.name())
                        // The tile behind is not where a click goes.
                        .on_mouse_move(cx.listener(|v, _, _, cx| {
                            if v.voice_room.hover.take().is_some() {
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.voice_room.close_panels();
                            v.voice_room.hover = None;
                            v.voice.update(cx, |voice, cx| voice.go_next_door(room, cx));
                            cx.notify();
                        }))
                })
                .into_any_element(),
        )
    }
}
