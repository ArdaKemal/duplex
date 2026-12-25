//! Wayland lets nobody look at the screen but the portal, which asks the person. On X11
//! everyone can look, so the sources are listed as on the other systems.

mod portal;
mod stream;
mod x11;

use super::*;

pub fn picks() -> bool {
    // XWayland sets DISPLAY too, but shows only some of the windows there.
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty())
}

pub fn sources() -> Result<Vec<Source>> {
    if picks() {
        Ok(Vec::new())
    } else {
        x11::sources()
    }
}

pub fn start(source: Option<&SourceId>, options: Options, on_event: OnEvent) -> Result<Worker> {
    if picks() {
        portal::start(options, on_event)
    } else {
        x11::start(source, options, on_event)
    }
}
