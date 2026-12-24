//! The Duplex design system. Views compose these tokens and components and never name a
//! raw color, icon file or font size themselves. See `DESIGN.md` for the conventions.

mod avatar;
mod bot;
mod controls;
mod icons;
mod identity;
mod palette;
mod status;
mod theme;
mod tokens;
mod typography;

pub use avatar::*;
pub use bot::*;
pub use controls::*;
pub use icons::*;
pub use identity::*;
pub use palette::*;
pub use status::*;
pub use theme::*;
pub use tokens::*;
pub use typography::*;
