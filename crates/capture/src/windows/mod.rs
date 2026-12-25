//! Windows Graphics Capture. The system hands out textures; reading one back into memory
//! is the only copy, and the frame points straight at it.

mod list;
mod session;

use super::*;
use crate::{
    latest::{Latest, Over},
    worker::hand_out,
};
use list::Target;
pub use list::sources;
use session::Session;
use std::sync::Arc;

pub fn picks() -> bool {
    false
}

pub fn start(source: Option<&SourceId>, options: Options, on_event: OnEvent) -> Result<Worker> {
    let source = source.cloned();
    let latest = Arc::new(Latest::new());
    let stop = latest.clone();
    Worker::spawn(
        move || stop.finish(Over::Stopped),
        move |ready| {
            let target = Target::find(source.as_ref())?;
            let mut session = Session::open(target, options, &latest)?;
            ready.tell();
            hand_out(
                &latest,
                options.fps,
                on_event,
                |picture, on_event| session.show(picture, on_event),
                || target.alive(),
            );
            Ok(())
        },
    )
}

/// These capture for real, so they need someone logged in, and show a small window for a
/// moment: `cargo test -p duplex-capture -- --ignored`
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Event;
    use std::{sync::mpsc, thread, time::Duration};
    use windows::{
        Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSENDCHANGING, SWP_NOZORDER, SetWindowPos,
                SetWindowTextW, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
            },
        },
        core::{HSTRING, w},
    };

    enum Do {
        Resize(i32, i32),
        /// Look different all the time.
        Flicker,
        Close,
    }

    /// A window on a thread of its own, and a way to change it.
    fn window() -> (SourceId, mpsc::Sender<Do>) {
        let (tell, told) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        thread::spawn(move || {
            // SAFETY: a plain window of a class the system has, used and destroyed only on
            // this thread.
            let window: HWND = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                    w!("STATIC"),
                    w!("Duplex capture test"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    40,
                    40,
                    400,
                    300,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .unwrap();
            tell.send(window.0 as usize).unwrap();
            let mut flicker = false;
            for turn in 0u32.. {
                let mut message = MSG::default();
                // SAFETY: as above.
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                    if flicker {
                        let text = HSTRING::from(turn.to_string());
                        SetWindowTextW(window, &text).unwrap();
                    }
                    match asked.recv_timeout(Duration::from_millis(2)) {
                        Ok(Do::Flicker) => flicker = true,
                        Ok(Do::Resize(w, h)) => {
                            let flags = SWP_NOMOVE
                                | SWP_NOZORDER
                                | SWP_NOACTIVATE
                                // Windows would keep it within the screen.
                                | SWP_NOSENDCHANGING;
                            SetWindowPos(window, None, 0, 0, w, h, flags).unwrap();
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(Do::Close) | Err(_) => {
                            DestroyWindow(window).unwrap();
                            break;
                        }
                    }
                }
            }
        });
        let handle = told.recv().unwrap();
        thread::sleep(Duration::from_millis(300));
        (SourceId(format!("window:{handle}")), ask)
    }

    #[test]
    #[ignore = "needs a desktop"]
    fn a_still_window_follows_its_size_and_ends_when_closed() {
        let (id, change) = window();
        let (tell, sizes) = mpsc::channel();
        let options = Options {
            fps: 30,
            cursor: false,
        };
        let tell_size = move |event: Event| {
            let _ = tell.send(match event {
                Event::Frame(f) => Some((f.width, f.height)),
                Event::Ended => None,
            });
        };
        let capture = Capture::start(Some(&id), options, Box::new(tell_size)).unwrap();
        // The size it has settled on once nothing comes anymore. It draws nothing on its
        // own, so frames only come because of the capture and the resizing.
        let settled = |step: &str| {
            let mut size = None;
            while let Ok(next) = sizes.recv_timeout(Duration::from_millis(700)) {
                size = Some(next);
            }
            size.unwrap_or_else(|| panic!("no frame {step}"))
                .expect("still open")
        };
        assert!(
            !crate::sources().unwrap().iter().any(|s| s.id == id),
            "our own"
        );
        let first = settled("at first");
        change.send(Do::Resize(700, 500)).unwrap();
        let larger = settled("when it grows");
        assert_eq!((larger.0 - first.0, larger.1 - first.1), (300, 200));
        // Past every screen, so past what there was room for.
        let most = Target::find(Some(&id)).unwrap().most();
        let (w, h) = (most.Width + 200, most.Height + 100);
        change.send(Do::Resize(w, h)).unwrap();
        let largest = settled("when it is larger than the screen");
        assert!(largest.0 > larger.0 && largest.1 > larger.1, "{largest:?}");
        change.send(Do::Resize(300, 220)).unwrap();
        let smaller = settled("when it shrinks");
        assert_eq!((first.0 - smaller.0, first.1 - smaller.1), (100, 80));

        change.send(Do::Close).unwrap();
        let end = sizes.recv_timeout(Duration::from_secs(2));
        assert_eq!(end, Ok(None));
        drop(capture);
        assert!(sizes.recv().is_err(), "nothing follows the end");
    }

    #[test]
    #[ignore = "needs a desktop"]
    fn what_changes_all_the_time_comes_at_the_wanted_rate() {
        let (id, change) = window();
        change.send(Do::Flicker).unwrap();
        for source in [None, Some(&id)] {
            for fps in [30, 60] {
                let (tell, told) = mpsc::channel();
                let options = Options { fps, cursor: true };
                let on_event = move |_: Event| {
                    let _ = tell.send(());
                };
                let capture = Capture::start(source, options, Box::new(on_event)).unwrap();
                // Without the start, when frames may come in a bunch.
                thread::sleep(Duration::from_millis(500));
                told.try_iter().count();
                thread::sleep(Duration::from_secs(2));
                let rate = told.try_iter().count() as u32 / 2;
                drop(capture);
                println!("{fps} wanted, {rate} came");
                assert!((fps * 9 / 10..=fps + 1).contains(&rate), "{rate} at {fps}");
            }
        }
    }

    #[test]
    #[ignore = "needs a desktop"]
    fn the_main_screen_is_first_and_comes_in_its_full_size() {
        let main = &crate::sources().unwrap()[0];
        for id in [None, Some(&main.id)] {
            let (tell, told) = mpsc::channel();
            let options = Options {
                fps: 60,
                cursor: true,
            };
            let on_event = move |event: Event| {
                if let Event::Frame(f) = event {
                    let _ = tell.send((f.width, f.height));
                }
            };
            let _capture = Capture::start(id, options, Box::new(on_event)).unwrap();
            let size = told.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(size, (main.width, main.height));
        }
    }
}
