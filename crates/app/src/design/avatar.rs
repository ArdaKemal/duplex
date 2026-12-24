use super::{
    bot::{BotFrame, bot_sprite, identity_color},
    controls::Tip,
    palette::active_palette,
    tokens::*,
};
use duplex_core::PeerId;
use duplex_creature::Pose;
use gpui::{prelude::*, *};

/// Someone who belongs to a project or workspace, and whether they are working in it now.
/// `peer` is the device; `identity` is the account their bot comes from (the device itself
/// when governance does not know it). `name` is their display name when governance knows
/// them; tooltips without one fall back to the legacy peer-id label.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Member {
    pub peer: PeerId,
    pub identity: PeerId,
    pub active: bool,
    pub name: Option<SharedString>,
}

impl Member {
    pub fn new(peer: PeerId, identity: PeerId, active: bool, name: Option<String>) -> Self {
        Self {
            peer,
            identity,
            active,
            name: name.map(SharedString::from),
        }
    }
}

pub fn peer_name(peer: PeerId, local: PeerId) -> String {
    if peer == local {
        "You".to_owned()
    } else {
        format!("Peer {:.8}", peer.0.to_string())
    }
}

/// A person as their bot's head on a tile tinted with their color. Away people sit on a
/// gray tile with a muted bot.
pub fn bot_avatar(identity: PeerId, active: bool, size: f32) -> Div {
    let fill = if active {
        let tint = if active_palette().is_dark { 0.16 } else { 0.14 };
        mix(surface::node(), identity_color(identity), tint)
    } else {
        surface::pressed()
    };
    tile(size).bg(fill).child(bot_sprite(
        identity,
        Pose::Idle,
        BotFrame::Portrait,
        size,
        !active,
    ))
}

pub fn avatar(member: &Member, size: f32) -> Div {
    bot_avatar(member.identity, member.active, size)
}

fn tile(size: f32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(size))
        .rounded(px((size * 0.3).round()))
        .overflow_hidden()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px((size * 0.42).max(size.min(8.))))
        .line_height(px(size))
}

/// Overlapping avatars, with anyone past `max` folded into a `+N` tile. `ring` is the
/// surface behind them, which separates each avatar from the one it lies over.
pub fn avatar_stack(
    id: impl Into<ElementId>,
    members: Vec<Member>,
    local: PeerId,
    max: usize,
    size: f32,
    ring: Rgba,
) -> Stateful<Div> {
    let stacked = move |tile: Div, i: usize| {
        tile.when(i > 0, |tile| {
            // The ring grows outward, so the visible tile keeps its size.
            tile.size(px(size + 4.))
                .my(px(-2.))
                .mr(px(-2.))
                .ml(px(-2. - size * 0.1))
                .border_2()
                .border_color(ring)
        })
    };
    let extra = members.len().saturating_sub(max);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .children(
            members
                .iter()
                .take(max)
                .enumerate()
                .map(|(i, m)| stacked(avatar(m, size), i)),
        )
        .when(extra > 0, |row| {
            row.child(
                stacked(tile(size), max)
                    .bg(surface::pressed())
                    .text_color(text::secondary())
                    .child(format!("+{extra}")),
            )
        })
        .tip_with(move || {
            let mut names = String::new();
            for m in &members {
                if !names.is_empty() {
                    names.push_str(", ");
                }
                match &m.name {
                    Some(name) => names.push_str(name),
                    None => names.push_str(&peer_name(m.peer, local)),
                }
                if !m.active {
                    names.push_str(" (away)");
                }
            }
            names.into()
        })
}
