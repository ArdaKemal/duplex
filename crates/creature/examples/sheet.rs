//! Renders a contact sheet of creatures on dark and light surfaces, each from the front, talking,
//! from both sides and from the back.
//!
//! `cargo run -p duplex-creature --example sheet -- out.png [count] [first] [scale]`

use duplex_creature::{Creature, Facing, Pose, Rgb, SIZE, Theme};
use std::{fs::File, io::BufWriter};

const PAD: usize = 2;
const COLS: usize = 4;
const VIEWS: [(Facing, Pose); 7] = [
    (Facing::Front, Pose::Idle),
    (Facing::Front, Pose::Talk),
    (Facing::Front, Pose::Squash),
    (Facing::Right, Pose::Idle),
    (Facing::Left, Pose::Talk),
    (Facing::Back, Pose::Idle),
    (Facing::Back, Pose::Talk),
];

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_else(|| "creatures.png".into());
    let count: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(64);
    let first: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(0);
    let scale: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(5);

    let cells: Vec<(usize, usize, Creature)> = (0..count)
        .map(|i| {
            let key = blake3::hash(&(first + i as u32).to_le_bytes());
            (i / COLS, i % COLS, Creature::from_identity(key.as_bytes()))
        })
        .collect();

    let cell_w = (VIEWS.len() * SIZE + PAD) * scale;
    let cell_h = (SIZE + PAD) * scale;
    let rows = count.div_ceil(COLS);
    let panel_w = COLS * cell_w + PAD * scale;
    let (w, h) = (panel_w * 2, rows * cell_h + PAD * scale);

    let panels = [
        (
            Theme::Dark,
            Rgb {
                r: 0x16,
                g: 0x16,
                b: 0x16,
            },
        ),
        (
            Theme::Light,
            Rgb {
                r: 0xF4,
                g: 0xEF,
                b: 0xE4,
            },
        ),
    ];
    let mut img = vec![0u8; w * h * 3];
    let mut put = |x: usize, y: usize, c: Rgb| {
        img[(y * w + x) * 3..][..3].copy_from_slice(&[c.r, c.g, c.b]);
    };
    for (panel, &(theme, bg)) in panels.iter().enumerate() {
        for y in 0..h {
            for x in panel * panel_w..(panel + 1) * panel_w {
                put(x, y, bg);
            }
        }
        for (row, col, c) in &cells {
            let colors = c.colors(theme);
            let ox = panel * panel_w + PAD * scale + col * cell_w;
            let oy = PAD * scale + row * cell_h;
            for (k, (facing, pose)) in VIEWS.into_iter().enumerate() {
                for (px, py, p) in c.sprite(facing, pose).pixels() {
                    let Some(rgb) = colors.get(p) else { continue };
                    for dy in 0..scale {
                        for dx in 0..scale {
                            put(ox + (k * SIZE + px) * scale + dx, oy + py * scale + dy, rgb);
                        }
                    }
                }
            }
        }
    }

    let file = BufWriter::new(File::create(&path).unwrap());
    let mut encoder = png::Encoder::new(file, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&img)
        .unwrap();
    println!("wrote {path}");
}
