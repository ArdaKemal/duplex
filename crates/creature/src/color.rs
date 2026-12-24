//! Creature colors chosen in OKLCH, so equal hue steps look equally different, and fitted into
//! the sRGB gamut by lowering chroma instead of clipping channels.

use crate::{Pixel, dice::Dice};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// The surface the creature is painted on. Light paper needs deeper bodies to keep contrast.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Theme {
    Dark,
    Light,
}

/// The color of every pixel class for one theme; `Empty` has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors([Option<Rgb>; Pixel::COUNT]);

impl Colors {
    pub fn get(&self, pixel: Pixel) -> Option<Rgb> {
        self.0[pixel as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Accent {
    /// A contrasting hue across the wheel.
    Complement(f32),
    /// A nearby hue.
    Analog(f32),
    /// A pale cream of the body hue.
    Cream,
}

/// The color choices of one creature, independent of theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hues {
    /// Body hue in degrees.
    hue: f32,
    chroma: f32,
    /// Small lightness step so equal hues still differ.
    tier: f32,
    accent: Accent,
}

impl Hues {
    pub fn roll(dice: &mut Dice) -> Self {
        let hue = dice.below(3600) as f32 / 10.0;
        let chroma = dice.pick(&[0.12, 0.15, 0.18]);
        let tier = dice.pick(&[0.0, 1.0, 2.0]);
        let accent = match dice.below(3) {
            0 => Accent::Complement(wrap(hue + 150.0 + dice.below(60) as f32)),
            1 => {
                let offset = 35.0 + dice.below(25) as f32;
                Accent::Analog(wrap(if dice.chance(50) {
                    hue + offset
                } else {
                    hue - offset
                }))
            }
            _ => Accent::Cream,
        };
        Self {
            hue,
            chroma,
            tier,
            accent,
        }
    }

    /// The single color that stands for the creature elsewhere in the UI.
    pub fn identity(&self, theme: Theme) -> Rgb {
        oklch(self.body_lightness(theme), self.chroma, self.hue)
    }

    fn body_lightness(&self, theme: Theme) -> f32 {
        match theme {
            Theme::Dark => 0.70 + self.tier * 0.04,
            Theme::Light => 0.60 + self.tier * 0.04,
        }
    }

    pub fn colors(&self, theme: Theme) -> Colors {
        let (h, c) = (self.hue, self.chroma);
        let l = self.body_lightness(theme);
        let outline = match theme {
            Theme::Dark => 0.36,
            Theme::Light => 0.30,
        };
        let accent = match self.accent {
            Accent::Complement(ah) | Accent::Analog(ah) => match theme {
                Theme::Dark => oklch(0.84, 0.11, ah),
                Theme::Light => oklch(0.78, 0.12, ah),
            },
            Accent::Cream => oklch(0.94, 0.035, h),
        };
        let mut out = [None; Pixel::COUNT];
        out[Pixel::Outline as usize] = Some(oklch(outline, c * 0.55, h));
        out[Pixel::Body as usize] = Some(oklch(l, c, h));
        out[Pixel::Shade as usize] = Some(oklch(l - 0.13, c * 0.95, h));
        out[Pixel::Light as usize] = Some(oklch(l + 0.11, c * 0.6, h));
        out[Pixel::Accent as usize] = Some(accent);
        out[Pixel::Eye as usize] = Some(oklch(0.97, 0.01, h));
        out[Pixel::Pupil as usize] = Some(oklch(0.17, 0.02, h));
        out[Pixel::Mouth as usize] = Some(oklch(0.26, 0.07, h));
        Colors(out)
    }
}

fn wrap(deg: f32) -> f32 {
    deg.rem_euclid(360.0)
}

/// OKLCH to 8-bit sRGB, lowering chroma until the color is inside the gamut.
fn oklch(l: f32, c: f32, h: f32) -> Rgb {
    let (sin, cos) = h.to_radians().sin_cos();
    let rgb = |c: f32| linear_srgb(l, c * cos, c * sin);
    let mut best = rgb(c);
    if !in_gamut(best) {
        let (mut lo, mut hi) = (0.0, c);
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            let candidate = rgb(mid);
            if in_gamut(candidate) {
                lo = mid;
                best = candidate;
            } else {
                hi = mid;
            }
        }
        if !in_gamut(best) {
            best = rgb(lo);
        }
    }
    Rgb {
        r: encode(best[0]),
        g: encode(best[1]),
        b: encode(best[2]),
    }
}

fn in_gamut(rgb: [f32; 3]) -> bool {
    rgb.iter().all(|v| (-1e-4..=1.0 + 1e-4).contains(v))
}

/// Björn Ottosson's OKLab to linear sRGB matrices.
fn linear_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

fn encode(linear: f32) -> u8 {
    let v = linear.clamp(0.0, 1.0);
    let srgb = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_endpoints() {
        assert_eq!(
            oklch(1.0, 0.0, 0.0),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(oklch(0.0, 0.0, 0.0), Rgb { r: 0, g: 0, b: 0 });
    }

    /// The way back, to lightness, chroma and hue.
    fn measured(rgb: Rgb) -> (f32, f32, f32) {
        let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|v| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let x = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let y = 0.025_904_04 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        (
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            x.hypot(y),
            wrap(y.atan2(x).to_degrees()),
        )
    }

    #[test]
    fn out_of_gamut_chroma_is_reduced_not_clipped() {
        for hue in (0..360).step_by(15).map(|h| h as f32) {
            // No hue has this much chroma in sRGB. Clipping would shift the other two.
            let color = oklch(0.6, 0.5, hue);
            let (l, c, h) = measured(color);
            let off = (h - hue).abs();
            assert!((l - 0.6).abs() < 0.01, "{hue}: {color:?} has lightness {l}");
            assert!(off.min(360.0 - off) < 2.0, "{hue}: {color:?} has hue {h}");
            assert!(c > 0.05 && c < 0.4, "{hue}: {color:?} has chroma {c}");
        }
    }
}
