//! `room.toml`. Every position is a pixel of the back picture, so it can be read straight
//! off a drawing program; unknown keys are errors, so a typo never goes unnoticed.

use crate::{anim::Motion, paint::Rgba, plan::Facing, when::State};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The one version of the format there is.
const FORMAT: u32 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[allow(dead_code)] // Read on its own first, by `parse`.
    format: u32,
    pub name: String,
    /// The still scenery, without the props.
    pub back: String,
    /// Where the room's top-left corner is in the back picture.
    pub room: (i32, i32),
    /// What fills a window that shows more than the back picture.
    #[serde(default)]
    pub beyond: Beyond,
    /// The top-left of the small picture people pick the room by.
    pub thumbnail: Option<(i32, i32)>,
    /// The soft shadow under everyone.
    #[serde(default = "shadow")]
    pub shadow: Color,
    /// The floor from the back row to the front: `.` is free, `#` is taken, and anything
    /// else is a seat from `seats`.
    pub floor: Vec<String>,
    #[serde(default)]
    pub seats: BTreeMap<char, Seat>,
    pub screen: Option<Screen>,
    pub door: Option<Door>,
    #[serde(default, rename = "prop")]
    pub props: Vec<Prop>,
    #[serde(default, rename = "sprite")]
    pub sprites: Vec<Sprite>,
    #[serde(default, rename = "effect")]
    pub effects: Vec<Effect>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Version {
            format: u32,
        }
        // A later format may not parse as this one, so look at its number alone first.
        let Version { format } = toml::from_str(text)?;
        ensure!(
            format == FORMAT,
            "this room uses format {format}, and this version of Duplex knows format {FORMAT}"
        );
        Ok(toml::from_str(text)?)
    }
}

/// A picture may end where the window does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Beyond {
    /// The picture again, flipped at each edge.
    #[default]
    Mirror,
    Color(Rgba),
}

impl TryFrom<String> for Beyond {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        if text == "mirror" {
            return Ok(Self::Mirror);
        }
        let Color(color) = Color::try_from(text).context("not \"mirror\"")?;
        ensure!(
            color[3] == 255,
            "the color beyond the picture must be solid"
        );
        Ok(Self::Color(color))
    }
}

/// `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Color(pub Rgba);

impl TryFrom<String> for Color {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        let digits = text
            .strip_prefix('#')
            .filter(|d| matches!(d.len(), 6 | 8) && d.bytes().all(|b| b.is_ascii_hexdigit()))
            .with_context(|| {
                format!("{text:?} is not a color like \"#ff9a3c\" or \"#ff9a3c80\"")
            })?;
        let value = u32::from_str_radix(digits, 16)?;
        Ok(Self(if digits.len() == 6 {
            (value << 8 | 0xff).to_be_bytes()
        } else {
            value.to_be_bytes()
        }))
    }
}

fn shadow() -> Color {
    Color([0, 0, 0, 90])
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seat {
    /// How far above the floor it holds you, in art pixels.
    pub lift: u8,
    #[serde(default)]
    pub facing: Facing,
    /// Has no back, so whoever sits there turns to the screen while someone presents.
    #[serde(default)]
    pub turns: bool,
}

/// Where a shared screen shows.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub at: (i32, i32),
    /// Width and height of the picture, close to 16:9.
    pub size: (u32, u32),
    /// The floor tile whoever shares stands on.
    pub presenter: (u8, u8),
}

/// The way to the room next door.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Door {
    pub at: (i32, i32),
    pub size: (u32, u32),
    /// The floor tile people come in on.
    pub tile: (u8, u8),
}

/// Something that stands on the floor and hides whoever is behind it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prop {
    pub image: String,
    pub at: (i32, i32),
    /// The floor row it stands on, when that is not the one its lowest pixel is in.
    pub row: Option<u8>,
}

/// A picture that changes or comes and goes: `frames` pictures side by side in one image.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sprite {
    pub image: String,
    pub at: (i32, i32),
    #[serde(default = "frames")]
    pub frames: u32,
    #[serde(default = "fps")]
    pub fps: u32,
    pub row: Option<u8>,
    /// When it shows, looking at the floor `tiles` or else the whole room.
    pub when: Option<State>,
    #[serde(default)]
    pub tiles: Vec<(u8, u8)>,
}

fn frames() -> u32 {
    1
}

fn fps() -> u32 {
    6
}

/// A shape of one color that fades, drifts, swings or grows: light, sparks, fireflies.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    /// Whatever is drawn here is the shape; its colors do not matter.
    pub mask: String,
    pub at: (i32, i32),
    pub color: Color,
    pub motion: Motion,
    /// What `swing` and `grow` turn and grow around, when that is not the shape's middle.
    pub pivot: Option<(i32, i32)>,
    /// The floor row it belongs to, when it is not over everyone.
    pub row: Option<u8>,
    pub when: Option<State>,
    #[serde(default)]
    pub tiles: Vec<(u8, u8)>,
}
