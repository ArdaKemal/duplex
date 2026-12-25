//! The pixel grid the generator draws into, and its drawing helpers.

pub const SIZE: usize = 16;
pub(crate) const S: i32 = SIZE as i32;

/// What a pixel depicts. The renderer maps each class to a theme color.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Pixel {
    #[default]
    Empty,
    Outline,
    Body,
    Shade,
    Light,
    Accent,
    Eye,
    Pupil,
    Mouth,
}

impl Pixel {
    pub const COUNT: usize = 9;
    pub const ALL: [Pixel; Self::COUNT] = [
        Pixel::Empty,
        Pixel::Outline,
        Pixel::Body,
        Pixel::Shade,
        Pixel::Light,
        Pixel::Accent,
        Pixel::Eye,
        Pixel::Pupil,
        Pixel::Mouth,
    ];

    pub(crate) fn is_solid(self) -> bool {
        !matches!(self, Pixel::Empty | Pixel::Outline)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pose {
    Idle,
    /// Mouth open.
    Talk,
    /// Mouth open and head sunk into the shoulders, before and after a hop.
    Squash,
}

impl Pose {
    /// Whether the mouth is open.
    pub(crate) fn talks(self) -> bool {
        self != Pose::Idle
    }
}

/// One step of the loop a talking creature goes through: its pose, and how many of its
/// pixels it is off the ground. Start people at different steps, so a crowd is never in
/// lockstep.
pub fn talking(step: usize) -> (Pose, u8) {
    const LOOP: [(Pose, u8); 10] = [
        (Pose::Squash, 0),
        (Pose::Talk, 1),
        (Pose::Idle, 1),
        (Pose::Squash, 0),
        (Pose::Idle, 0),
        (Pose::Talk, 0),
        (Pose::Idle, 0),
        (Pose::Squash, 0),
        (Pose::Talk, 0),
        (Pose::Idle, 0),
    ];
    LOOP[step % LOOP.len()]
}

/// Which way a creature looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    /// At you.
    Front,
    Left,
    Right,
    /// Away from you.
    Back,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Sprite {
    rows: [[Pixel; SIZE]; SIZE],
}

impl Sprite {
    pub(crate) fn empty() -> Self {
        Self {
            rows: [[Pixel::Empty; SIZE]; SIZE],
        }
    }

    pub fn get(&self, x: usize, y: usize) -> Pixel {
        self.rows[y][x]
    }

    pub fn rows(&self) -> &[[Pixel; SIZE]; SIZE] {
        &self.rows
    }

    /// Every painted pixel as `(x, y, class)`, row by row.
    pub fn pixels(&self) -> impl Iterator<Item = (usize, usize, Pixel)> + '_ {
        self.rows.iter().enumerate().flat_map(|(y, row)| {
            row.iter()
                .enumerate()
                .filter(|(_, p)| **p != Pixel::Empty)
                .map(move |(x, p)| (x, y, *p))
        })
    }

    pub(crate) fn at(&self, x: i32, y: i32) -> Pixel {
        if (0..S).contains(&x) && (0..S).contains(&y) {
            self.rows[y as usize][x as usize]
        } else {
            Pixel::Empty
        }
    }

    pub(crate) fn set(&mut self, x: i32, y: i32, pixel: Pixel) {
        if (0..S).contains(&x) && (1..S).contains(&y) {
            self.rows[y as usize][x as usize] = pixel;
        }
    }

    /// Sets a left-half pixel and its mirror on the right.
    pub(crate) fn set2(&mut self, x: i32, y: i32, pixel: Pixel) {
        self.set(x, y, pixel);
        self.set(S - 1 - x, y, pixel);
    }

    /// Flips left and right.
    pub(crate) fn mirror(&mut self) {
        for row in &mut self.rows {
            row.reverse();
        }
    }

    /// Rings every solid pixel with a 1-px outline (4-neighbourhood).
    pub(crate) fn outline(&mut self) {
        let solid = self.clone();
        for y in 0..S {
            for x in 0..S {
                if solid.at(x, y) == Pixel::Empty
                    && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|(dx, dy)| solid.at(x + dx, y + dy).is_solid())
                {
                    self.rows[y as usize][x as usize] = Pixel::Outline;
                }
            }
        }
    }
}
