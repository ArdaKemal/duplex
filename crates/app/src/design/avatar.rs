use super::{controls::Tip, palette::active_palette, tokens::*};
use duplex_core::PeerId;
use gpui::{prelude::*, *};

/// Someone who belongs to a project or workspace, and whether they are working in it now.
/// `name` is their display name when governance knows them; avatars without
/// one fall back to the legacy peer-id label.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Member {
    pub peer: PeerId,
    pub active: bool,
    pub name: Option<SharedString>,
}

impl Member {
    pub fn new(peer: PeerId, active: bool, name: Option<String>) -> Self {
        Self {
            peer,
            active,
            name: name.map(SharedString::from),
        }
    }
}

/// The presence hues. Dark themes paint them on tinted dark discs; on light paper the label
/// is pulled further toward the dark text so small initials stay readable.
fn hues() -> [Rgba; 6] {
    [
        semantic::success(),
        semantic::info(),
        semantic::collaboration(),
        semantic::warning(),
        Rgba {
            r: 1.,
            g: 0.62,
            b: 0.56,
            a: 1.,
        },
        Rgba {
            r: 0.839,
            g: 0.549,
            b: 0.376,
            a: 1.,
        },
    ]
}

pub fn peer_name(peer: PeerId, local: PeerId) -> String {
    if peer == local {
        "You".to_owned()
    } else {
        format!("Peer {:.8}", peer.0.to_string())
    }
}

pub fn peer_color(peer: PeerId) -> Rgba {
    let bytes = peer.0.as_bytes();
    hues()[(bytes[0] ^ bytes[1]) as usize % hues().len()]
}

/// The disc fill and label color for an active avatar. Both stay opaque tints of the node
/// surface; light paper needs a deeper pull toward the text so the initials keep contrast.
fn active_look(hue: Rgba) -> (Rgba, Rgba) {
    if active_palette().is_dark {
        (mix(surface::node(), hue, 0.26), mix(hue, text::primary(), 0.25))
    } else {
        (mix(surface::node(), hue, 0.20), mix(hue, text::primary(), 0.45))
    }
}

fn avatar_label(member: &Member, local: PeerId) -> String {
    if let Some(name) = &member.name {
        return initials(name);
    }
    if member.peer == local {
        return "Y".to_owned();
    }
    member.peer.0.simple().to_string().to_ascii_uppercase()[..2].to_owned()
}

/// A tinted disc rather than a solid one: presence is frequent, so it stays quiet.
pub fn avatar(member: Member, local: PeerId, size: f32) -> Div {
    let hue = if member.peer == local {
        accent::base()
    } else {
        peer_color(member.peer)
    };
    let label = avatar_label(&member, local);
    let (fill, label_color) = if member.active {
        active_look(hue)
    } else {
        (surface::pressed(), text::secondary())
    };
    disc(size).bg(fill).text_color(label_color).child(label)
}

fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else {
        return "?".into();
    };
    [Some(first), words.next_back()]
        .into_iter()
        .flatten()
        .filter_map(|word| word.chars().next())
        .filter_map(|c| c.to_uppercase().next())
        .collect()
}

/// Keep the same name and identity color in the account switcher and directory.
pub fn profile_avatar(name: &str, peer: PeerId, active: bool, size: f32) -> Div {
    let hue = if active {
        peer_color(peer)
    } else {
        text::muted()
    };
    let (fill, label_color) = if active_palette().is_dark {
        (mix(surface::node(), hue, 0.15), mix(hue, text::primary(), 0.22))
    } else {
        (mix(surface::node(), hue, 0.12), mix(hue, text::primary(), 0.45))
    };
    disc(size)
        .bg(fill)
        .text_color(label_color)
        .text_size(px(size * 0.39))
        .child(initials(name))
}

fn disc(size: f32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px((size * 0.42).max(size.min(8.))))
        .line_height(px(size))
}

/// Overlapping avatars, with anyone past `max` folded into a `+N` disc. `ring` is the
/// surface behind them, which separates each avatar from the one it lies over.
pub fn avatar_stack(
    id: impl Into<ElementId>,
    members: Vec<Member>,
    local: PeerId,
    max: usize,
    size: f32,
    ring: Rgba,
) -> Stateful<Div> {
    let stacked = move |disc: Div, i: usize| {
        disc.when(i > 0, |disc| {
            // The ring grows outward, so the visible disc keeps its size.
            disc.size(px(size + 4.))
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
                .map(|(i, m)| stacked(avatar(m.clone(), local, size), i)),
        )
        .when(extra > 0, |row| {
            row.child(
                stacked(disc(size), max)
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

#[cfg(test)]
mod tests {
    #[test]
    fn profile_uses_first_and_last_initials() {
        assert_eq!(super::initials("Kemal"), "K");
        assert_eq!(super::initials("  özge   deniz  çalışkan "), "ÖÇ");
        assert_eq!(super::initials("  "), "?");
    }

    #[test]
    fn avatar_label_uses_display_name_then_legacy_fallbacks() {
        use super::{Member, avatar_label};
        use duplex_core::PeerId;
        let local = PeerId::generate();
        let named = Member::new(local, true, Some("Kemal Yilmaz".into()));
        assert_eq!(avatar_label(&named, local), "KY");
        let unnamed_local = Member::new(local, true, None);
        assert_eq!(avatar_label(&unnamed_local, local), "Y");
        let other = PeerId::generate();
        let unnamed_other = Member::new(other, true, None);
        let expected = other.0.simple().to_string().to_ascii_uppercase()[..2].to_owned();
        assert_eq!(avatar_label(&unnamed_other, local), expected);
    }
}
