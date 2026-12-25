//! What there is to capture.

use crate::{Source, SourceId, SourceKind};
use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use objc2::{AllocAnyThread, rc::Retained};
use objc2_core_foundation::CGRect;
use objc2_core_graphics::{
    CGDisplayCopyDisplayMode, CGDisplayMode, CGMainDisplayID, CGWindowListCreate,
    CGWindowListOption,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStreamErrorCode, SCWindow,
};
use std::{collections::HashMap, sync::mpsc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Screen(u32),
    Window(u32),
}

/// What a target looks like to ScreenCaptureKit, and its size in pixels.
pub struct Found {
    pub filter: Retained<SCContentFilter>,
    pub width: usize,
    pub height: usize,
}

// SAFETY: a filter never changes once it is made, and has only one owner at a time here.
unsafe impl Send for Found {}

impl Target {
    /// The source with this id, or the main screen.
    pub fn parse(id: Option<&SourceId>) -> Result<Self> {
        let Some(SourceId(id)) = id else {
            return Ok(Self::Screen(CGMainDisplayID()));
        };
        let (kind, number) = id.split_once(':').context("not a screen or a window")?;
        let number = number.parse().context("not a screen or a window")?;
        match kind {
            "screen" => Ok(Self::Screen(number)),
            "window" => Ok(Self::Window(number)),
            _ => bail!("not a screen or a window"),
        }
    }

    pub fn find(self) -> Result<Found> {
        content(move |content| match self {
            Self::Screen(id) => {
                let display = content.displays.iter().find(|d| display_id(d) == id)?;
                let (width, height) = screen_size(id)?;
                // SAFETY: a plain initializer with live arguments.
                let filter = unsafe {
                    SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        display,
                        &NSArray::new(),
                    )
                };
                Some(Found {
                    filter,
                    width: width as usize,
                    height: height as usize,
                })
            }
            Self::Window(id) => {
                // SAFETY: only reads the number of a live window.
                let window = content
                    .windows
                    .iter()
                    .find(|w| unsafe { w.windowID() } == id)?;
                let (width, height) = content.window_size(window);
                // SAFETY: a plain initializer with live arguments.
                let filter = unsafe {
                    SCContentFilter::initWithDesktopIndependentWindow(
                        SCContentFilter::alloc(),
                        window,
                    )
                };
                Some(Found {
                    filter,
                    width: width.max(1) as usize,
                    height: height.max(1) as usize,
                })
            }
        })?
        .context("this screen or window is gone")
    }

    /// Whether the screen is still connected, or the window still open.
    pub fn alive(self) -> bool {
        match self {
            Self::Screen(id) => CGDisplayCopyDisplayMode(id).is_some(),
            Self::Window(id) => CGWindowListCreate(CGWindowListOption::OptionIncludingWindow, id)
                .is_some_and(|found| found.count() > 0),
        }
    }
}

struct Content {
    displays: Vec<Retained<SCDisplay>>,
    windows: Vec<Retained<SCWindow>>,
}

impl Content {
    /// In pixels, by the scale of the screen its middle is on.
    fn window_size(&self, window: &SCWindow) -> (u32, u32) {
        // SAFETY: only reads live objects.
        let (frame, displays) = unsafe {
            let displays = self.displays.iter().map(|d| (d.frame(), display_id(d)));
            (window.frame(), displays.collect::<Vec<_>>())
        };
        let x = frame.origin.x + frame.size.width / 2.;
        let y = frame.origin.y + frame.size.height / 2.;
        let display = displays
            .iter()
            .find(|(d, _)| contains(d, x, y))
            .or(displays.first());
        let scale = display.map_or(1., |&(_, id)| scale(id));
        (
            (frame.size.width * scale).round() as u32,
            (frame.size.height * scale).round() as u32,
        )
    }
}

fn contains(rect: &CGRect, x: f64, y: f64) -> bool {
    (rect.origin.x..rect.origin.x + rect.size.width).contains(&x)
        && (rect.origin.y..rect.origin.y + rect.size.height).contains(&y)
}

fn display_id(display: &SCDisplay) -> u32 {
    // SAFETY: only reads the number of a live display.
    unsafe { display.displayID() }
}

/// The size of a screen's picture in pixels.
fn screen_size(id: u32) -> Option<(u32, u32)> {
    let mode = CGDisplayCopyDisplayMode(id)?;
    let width = CGDisplayMode::pixel_width(Some(&mode)) as u32;
    let height = CGDisplayMode::pixel_height(Some(&mode)) as u32;
    Some((width, height))
}

/// Pixels to a point.
fn scale(id: u32) -> f64 {
    let Some(mode) = CGDisplayCopyDisplayMode(id) else {
        return 1.;
    };
    let points = CGDisplayMode::width(Some(&mode)).max(1);
    CGDisplayMode::pixel_width(Some(&mode)) as f64 / points as f64
}

/// Asks the system what can be shared, which asks the person for permission the first
/// time, and waits for what `read` makes of it.
fn content<T: Send + 'static>(read: impl Fn(Content) -> T + Send + 'static) -> Result<T> {
    // Connects to the window server, which ScreenCaptureKit expects to have happened.
    CGMainDisplayID();
    let (tell, told) = mpsc::channel();
    let done = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: the system passes either one, valid during this call.
            let answer = unsafe {
                match (content.as_ref(), error.as_ref()) {
                    (Some(content), _) => Ok(read(Content {
                        displays: content.displays().to_vec(),
                        windows: content.windows().to_vec(),
                    })),
                    (None, error) => Err(failed(error)),
                }
            };
            let _ = tell.send(answer);
        },
    );
    // SAFETY: the block takes what this method passes, and may run on any thread: all it
    // holds is Send, and it runs only once.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(true, true, &done);
    }
    // Otherwise a block that is let go without an answer would leave this waiting.
    drop(done);
    told.recv().context("the system did not answer")?
}

pub fn failed(error: Option<&NSError>) -> anyhow::Error {
    match error {
        Some(e) if e.code() == SCStreamErrorCode::UserDeclined.0 => {
            anyhow!("macOS does not allow Duplex to record the screen")
        }
        Some(e) => anyhow!("{}", e.localizedDescription()),
        None => anyhow!("the screen cannot be captured"),
    }
}

/// Whether people see a window as one they could share: an ordinary one with a title, not a
/// menu, the dock, or one of our own.
fn can_share(title: &str, layer: isize, process: i32, own_process: i32) -> bool {
    layer == 0 && process != own_process && !title.trim().is_empty()
}

pub fn sources() -> Result<Vec<Source>> {
    let own = std::process::id() as i32;
    let (mut screens, mut windows) = content(move |content| {
        let screens: Vec<_> = content.displays.iter().map(|d| display_id(d)).collect();
        let windows: Vec<_> = content
            .windows
            .iter()
            .filter_map(|window| {
                // SAFETY: only reads live objects.
                let (id, title, layer, process) = unsafe {
                    let app = window.owningApplication()?;
                    (
                        window.windowID(),
                        window.title()?.to_string(),
                        window.windowLayer(),
                        app.processID(),
                    )
                };
                let (width, height) = content.window_size(window);
                (can_share(&title, layer, process, own) && width > 0 && height > 0).then(|| {
                    let source = Source {
                        id: SourceId(format!("window:{id}")),
                        kind: SourceKind::Window,
                        name: title,
                        width,
                        height,
                    };
                    (id, source)
                })
            })
            .collect();
        (screens, windows)
    })?;

    let main = CGMainDisplayID();
    screens.sort_by_key(|&id| (id != main, id));
    let screens = screens.into_iter().zip(1..).filter_map(|(id, number)| {
        let (width, height) = screen_size(id)?;
        Some(Source {
            id: SourceId(format!("screen:{id}")),
            kind: SourceKind::Screen,
            name: format!("Screen {number}"),
            width,
            height,
        })
    });
    let order = front_to_back();
    windows.sort_by_key(|(id, _)| order.get(id).copied().unwrap_or(usize::MAX));
    Ok(screens.chain(windows.into_iter().map(|(_, s)| s)).collect())
}

/// Where each window on the screen is, counted from the front.
fn front_to_back() -> HashMap<u32, usize> {
    let Some(list) = CGWindowListCreate(CGWindowListOption::OptionOnScreenOnly, 0) else {
        return HashMap::new();
    };
    (0..list.count())
        // SAFETY: within the list, whose items are the numbers themselves and not pointers.
        .map(|i| {
            (
                unsafe { list.value_at_index(i) } as usize as u32,
                i as usize,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ordinary_windows_of_others_are_offered() {
        assert!(can_share("Notes", 0, 7, 1));
        assert!(!can_share("Notes", 0, 1, 1), "our own");
        assert!(!can_share("Dock", 20, 7, 1));
        assert!(!can_share(" ", 0, 7, 1));
    }

    #[test]
    fn ids_that_name_nothing_are_errors() {
        for id in ["", "screen:none", "window:", "camera:1"] {
            assert!(Target::parse(Some(&SourceId(id.into()))).is_err(), "{id:?}");
        }
        let window = SourceId("window:12".into());
        assert_eq!(Target::parse(Some(&window)).unwrap(), Target::Window(12));
    }
}
