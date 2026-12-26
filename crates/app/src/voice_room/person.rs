//! How loud each person is for you, and the card that opens on their bot to change it.
//! This stays on your device: nobody is told that you turned them down.

use super::*;
use crate::voice::Voice;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use duplex_rooms::Point;
use duplex_voice::{Ears, ears};
use std::{collections::HashMap, path::PathBuf, time::Instant};

const MAX_PERCENT: u8 = 200;
const CARD_WIDTH: f32 = 224.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    /// 100 plays them as sent.
    pub percent: u8,
    /// Muted for you, keeping the volume to come back to.
    pub muted: bool,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            percent: 100,
            muted: false,
        }
    }
}

impl Volume {
    pub fn gain(self) -> f32 {
        if self.muted {
            0.
        } else {
            f32::from(self.percent) / 100.
        }
    }

    pub fn silent(self) -> bool {
        self.gain() == 0.
    }
}

/// Everyone whose volume you changed, by account, so it holds on all of their devices.
#[derive(Default)]
pub struct Volumes {
    people: HashMap<PeerId, Volume>,
    file: SavedFile,
}

impl Volumes {
    pub fn load(path: PathBuf) -> Self {
        let (file, raw) = SavedFile::open(path);
        Self {
            people: raw.map(|raw| parse(&raw)).unwrap_or_default(),
            file,
        }
    }

    pub fn get(&self, identity: PeerId) -> Volume {
        self.people.get(&identity).copied().unwrap_or_default()
    }

    fn set(&mut self, identity: PeerId, volume: Volume) {
        if volume == Volume::default() {
            self.people.remove(&identity);
        } else {
            self.people.insert(identity, volume);
        }
    }

    fn save(&mut self, cx: &App) {
        self.file.write(format(&self.people), cx);
    }
}

fn format(people: &HashMap<PeerId, Volume>) -> String {
    let people: serde_json::Map<String, serde_json::Value> = people
        .iter()
        .map(|(id, v)| {
            let volume = serde_json::json!({ "percent": v.percent, "muted": v.muted });
            (id.0.to_string(), volume)
        })
        .collect();
    serde_json::Value::Object(people).to_string()
}

fn parse(raw: &str) -> HashMap<PeerId, Volume> {
    let Ok(serde_json::Value::Object(people)) = serde_json::from_str(raw) else {
        return HashMap::new();
    };
    people
        .into_iter()
        .filter_map(|(id, v)| {
            let volume = Volume {
                percent: v.get("percent")?.as_u64()?.min(MAX_PERCENT.into()) as u8,
                muted: v.get("muted")?.as_bool()?,
            };
            Some((PeerId(id.parse().ok()?), volume))
        })
        .collect()
}

impl Voice {
    fn set_person_volume(
        &mut self,
        identity: PeerId,
        volume: Volume,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        if self.volumes.get(identity) != volume {
            self.volumes.set(identity, volume);
            self.apply_person_volumes(cx);
            cx.notify();
        }
        if save {
            self.volumes.save(cx);
        }
    }

    /// Hands the audio engine how loud everyone else in the call is for you.
    pub(crate) fn apply_person_volumes(&mut self, cx: &mut Context<Self>) {
        self.follow(cx);
        self.set_peer_gains(self.person_ears(cx.background_executor().now()));
    }

    /// How loud everyone else in the call is in each of your ears: the volume you gave them,
    /// from where they stand or walk if the room has positional audio.
    pub(crate) fn person_ears(&self, now: Instant) -> Vec<(PeerId, Ears)> {
        let Some(active) = self.active_call else {
            return Vec::new();
        };
        let places: HashMap<PeerId, Point> = if self.shared.positional(active.call) {
            let background = self.shared.background(active.call);
            let place = |(peer, tile): (PeerId, Tile)| {
                let walking = self.walks.spot(peer, now).map(|spot| spot.point());
                Some((peer, walking.or_else(|| background.point(tile))?))
            };
            self.room_tiles(active.call).into_iter().filter_map(place).collect()
        } else {
            HashMap::new()
        };
        let you = places.get(&self.me);
        self.peers_in_call()
            .map(|peer| {
                let volume = self.volumes.get(users::identity(&self.changes, self.me, peer));
                let ears = match you.zip(places.get(&peer)).and_then(|(you, them)| you.hear(*them)) {
                    Some(heard) => ears(heard.from, heard.distance, heard.wall),
                    None => [1.; 2],
                };
                (peer, ears.map(|ear| ear * volume.gain()))
            })
            .collect()
    }
}

/// The open card.
pub struct PersonCard {
    /// The device whose bot was clicked.
    pub peer: PeerId,
    slider: Entity<SliderState>,
    _changes: Subscription,
}

impl View {
    pub(super) fn open_person_card(&mut self, peer: PeerId, cx: &mut Context<Self>) {
        let identity = self.member_identity(peer);
        let percent = self.voice.read(cx).volumes.get(identity).percent;
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(f32::from(MAX_PERCENT))
                .step(5.)
                .default_value(f32::from(percent))
        });
        let changes = cx.subscribe(&slider, move |v, _, event, cx| {
            let (value, done) = match event {
                SliderEvent::Change(value) => (value, false),
                SliderEvent::Release(value) => (value, true),
            };
            let volume = Volume {
                percent: value.end().round().clamp(0., MAX_PERCENT.into()) as u8,
                // Reaching for the volume means you want to hear them.
                muted: false,
            };
            v.voice.update(cx, |voice, cx| {
                voice.set_person_volume(identity, volume, done, cx);
            });
        });
        self.voice_room.card = Some(PersonCard {
            peer,
            slider,
            _changes: changes,
        });
        cx.notify();
    }

    /// The card over the person's bot, or under it near the top of the room.
    pub(super) fn person_card(
        &self,
        card: &PersonCard,
        o: &Occupant,
        plan: &Plan,
        g: &Geometry,
        cx: &Context<Self>,
    ) -> Div {
        let identity = o.identity;
        let volume = self.voice.read(cx).volumes.get(identity);
        let mute = icon_button_with(
            "person-mute",
            if volume.muted {
                ICON_VOLUME_OFF
            } else {
                ICON_VOLUME
            },
            if volume.muted {
                "Unmute for you"
            } else {
                "Mute for you"
            },
            if volume.muted {
                Paint::tonal_danger()
            } else {
                Paint::quiet()
            },
        )
        .on_click(cx.listener(move |v, _, _, cx| {
            v.voice.update(cx, |voice, cx| {
                let volume = voice.volumes.get(identity);
                let muted = !volume.muted;
                voice.set_person_volume(identity, Volume { muted, ..volume }, true, cx);
            });
        }));

        let (x, y) = plan.origin(o.tile);
        let top = y as f32 - f32::from(plan.lift(o.tile));
        let (center, top) = g.at(x as f32 + TILE as f32 / 2., top);
        let (_, bottom) = g.at(0., (y + TILE) as f32);
        // From here on, inside the room's box.
        let (width, height) = g.size;
        let (center, top, bottom) = (center - g.origin.0, top - g.origin.1, bottom - g.origin.1);
        let left = (center - CARD_WIDTH / 2.)
            .min(width - CARD_WIDTH - 8.)
            .max(8.);
        let muted = volume.silent();
        div()
            .absolute()
            .left(px(left))
            .map(|d| {
                if top > 110. {
                    d.bottom(px(height - top + 6.))
                } else {
                    // Clear of the name.
                    d.top(px(bottom + 22.))
                }
            })
            .w(px(CARD_WIDTH))
            .occlude()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(radius::POPOVER)
            .bg(surface::popover())
            .border_1()
            .border_color(border::default())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(bot_avatar(identity, true, 28.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .type_style(Type::Nav)
                            .text_color(text::primary())
                            .child(o.name.clone()),
                    )
                    .child(mute),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&card.slider).accessibility_label("Volume for you")),
                    )
                    .child(
                        div()
                            .w(px(38.))
                            .text_right()
                            .type_style(Type::Meta)
                            .text_color(if muted {
                                text::muted()
                            } else {
                                text::secondary()
                            })
                            .mono(cx)
                            .child(format!("{}%", volume.percent)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` attribute.
    use super::{HashMap, PeerId, Volume, Volumes, format, parse};

    #[test]
    fn muting_keeps_the_volume_to_come_back_to() {
        let mut volume = Volume {
            percent: 150,
            muted: false,
        };
        assert_eq!(volume.gain(), 1.5);
        volume.muted = true;
        assert!(volume.silent());
        volume.muted = false;
        assert_eq!(volume.gain(), 1.5);
        assert_eq!(Volume::default().gain(), 1.);
    }

    #[test]
    fn volumes_survive_a_save_and_only_changes_are_kept() {
        let (a, b) = (PeerId::generate(), PeerId::generate());
        let quiet = Volume {
            percent: 35,
            muted: true,
        };
        let mut volumes = Volumes::default();
        volumes.set(a, quiet);
        volumes.set(b, quiet);
        volumes.set(b, Volume::default());
        assert_eq!(volumes.people.len(), 1);
        assert_eq!(parse(&format(&volumes.people)), HashMap::from([(a, quiet)]));
        assert_eq!(volumes.get(b), Volume::default());
    }

    #[test]
    fn bad_files_keep_what_can_be_read() {
        assert!(parse("nope").is_empty());
        let id = PeerId::generate();
        let raw = format!(
            r#"{{"{}":{{"percent":9000,"muted":false}},"x":{{"percent":5,"muted":false}},"{}":3}}"#,
            id.0,
            PeerId::generate().0
        );
        let loud = Volume {
            percent: 200,
            muted: false,
        };
        assert_eq!(parse(&raw), HashMap::from([(id, loud)]));
    }
}
