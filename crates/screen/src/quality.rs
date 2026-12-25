/// The height a share is sent in. The width follows the shape of the source, and a smaller
/// source is sent as it is, because enlarging it would only cost bandwidth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Resolution {
    P480,
    P720,
    #[default]
    P1080,
    P1440,
    P2160,
}

impl Resolution {
    pub const ALL: [Self; 5] = [
        Self::P480,
        Self::P720,
        Self::P1080,
        Self::P1440,
        Self::P2160,
    ];

    pub const fn height(self) -> u32 {
        match self {
            Self::P480 => 480,
            Self::P720 => 720,
            Self::P1080 => 1080,
            Self::P1440 => 1440,
            Self::P2160 => 2160,
        }
    }

    pub fn from_height(height: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.height() == height)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FrameRate {
    #[default]
    Fps30,
    Fps60,
}

impl FrameRate {
    pub const ALL: [Self; 2] = [Self::Fps30, Self::Fps60];

    pub const fn fps(self) -> u32 {
        match self {
            Self::Fps30 => 30,
            Self::Fps60 => 60,
        }
    }

    pub fn from_fps(fps: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.fps() == fps)
    }
}

/// What the person who shares picks. Every combination is allowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Quality {
    pub resolution: Resolution,
    pub frame_rate: FrameRate,
}

impl Quality {
    /// Bits per second a share may take. Text that does not move takes next to nothing;
    /// this is for the moments when everything does.
    pub const fn bitrate(self) -> u32 {
        let at_30 = match self.resolution {
            Resolution::P480 => 1_000_000,
            Resolution::P720 => 2_000_000,
            Resolution::P1080 => 4_000_000,
            Resolution::P1440 => 6_500_000,
            Resolution::P2160 => 12_000_000,
        };
        match self.frame_rate {
            FrameRate::Fps30 => at_30,
            // Twice the frames have less new in each.
            FrameRate::Fps60 => at_30 / 2 * 3,
        }
    }
}
