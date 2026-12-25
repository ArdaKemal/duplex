//! X11, where every program can read the screen. Nothing tells us about changes, so we look
//! at the wanted rate and compare.

use crate::{
    Event, Frame, OnEvent, Options, Source, SourceId, SourceKind,
    latest::{Latest, Over},
    pixels::{Pointer, draw},
    worker::{Worker, hand_out},
};
use anyhow::{Context, Result, bail, ensure};
use std::sync::Arc;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        composite::{self, ConnectionExt as _, Redirect},
        randr::ConnectionExt as _,
        xfixes::ConnectionExt as _,
        xproto::{Atom, AtomEnum, ConnectionExt as _, ImageFormat, ImageOrder, MapState, Window},
    },
    rust_connection::RustConnection,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST_STACKING,
        _NET_CLIENT_LIST,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_STATE_SKIP_TASKBAR,
        UTF8_STRING,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// By the name of its output.
    Screen(Atom),
    Window(Window),
}

/// A picture to read: where it is in `from`, and where that is on the whole desktop.
#[derive(Clone, Copy)]
struct Place {
    from: Window,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    desktop: (i32, i32),
}

struct Monitor {
    name: Atom,
    main: bool,
    place: Place,
}

struct Display {
    connection: RustConnection,
    root: Window,
    atoms: Atoms,
}

impl Display {
    fn open() -> Result<Self> {
        let (connection, screen) = x11rb::connect(None).context("no X11 display")?;
        let root = connection.setup().roots[screen].root;
        let atoms = Atoms::new(&connection)?.reply()?;
        Ok(Self {
            connection,
            root,
            atoms,
        })
    }

    /// The main one first.
    fn monitors(&self) -> Result<Vec<Monitor>> {
        let found = self
            .connection
            .randr_get_monitors(self.root, true)?
            .reply()?;
        let mut monitors: Vec<Monitor> = found
            .monitors
            .into_iter()
            .map(|m| Monitor {
                name: m.name,
                main: m.primary,
                place: Place {
                    from: self.root,
                    x: m.x,
                    y: m.y,
                    width: m.width,
                    height: m.height,
                    desktop: (m.x.into(), m.y.into()),
                },
            })
            .collect();
        monitors.sort_by_key(|m| !m.main);
        Ok(monitors)
    }

    fn find(&self, id: Option<&SourceId>) -> Result<Target> {
        let Some(SourceId(id)) = id else {
            let main = self.monitors()?.into_iter().next();
            return Ok(Target::Screen(main.context("there is no screen")?.name));
        };
        let (kind, number) = id.split_once(':').context("not a screen or a window")?;
        let number = number.parse().context("not a screen or a window")?;
        let target = match kind {
            "screen" => Target::Screen(number),
            "window" => Target::Window(number),
            _ => bail!("not a screen or a window"),
        };
        ensure!(self.exists(target), "this screen or window is gone");
        Ok(target)
    }

    fn exists(&self, target: Target) -> bool {
        match target {
            Target::Screen(name) => self
                .monitors()
                .is_ok_and(|monitors| monitors.iter().any(|m| m.name == name)),
            Target::Window(window) => self
                .connection
                .get_window_attributes(window)
                .is_ok_and(|asked| asked.reply().is_ok()),
        }
    }

    /// Where the target is now, unless it is minimized or gone.
    fn place(&self, target: Target) -> Result<Option<Place>> {
        match target {
            Target::Screen(name) => {
                let monitors = self.monitors()?;
                Ok(monitors.iter().find(|m| m.name == name).map(|m| m.place))
            }
            Target::Window(window) => {
                let shown = self.connection.get_window_attributes(window)?;
                let size = self.connection.get_geometry(window)?;
                let corner = self
                    .connection
                    .translate_coordinates(window, self.root, 0, 0)?;
                let (Ok(shown), Ok(size), Ok(corner)) =
                    (shown.reply(), size.reply(), corner.reply())
                else {
                    return Ok(None);
                };
                Ok((shown.map_state == MapState::VIEWABLE).then_some(Place {
                    from: window,
                    x: 0,
                    y: 0,
                    width: size.width,
                    height: size.height,
                    desktop: (corner.dst_x.into(), corner.dst_y.into()),
                }))
            }
        }
    }

    fn text(&self, window: Window, name: Atom, kind: Atom) -> Option<String> {
        let asked = self
            .connection
            .get_property(false, window, name, kind, 0, 256);
        let value = asked.ok()?.reply().ok()?.value;
        (!value.is_empty()).then(|| String::from_utf8_lossy(&value).into_owned())
    }

    fn numbers(&self, window: Window, name: Atom, kind: AtomEnum) -> Vec<u32> {
        let asked = self
            .connection
            .get_property(false, window, name, kind, 0, 1 << 16);
        let Some(reply) = asked.ok().and_then(|asked| asked.reply().ok()) else {
            return Vec::new();
        };
        reply.value32().map(Iterator::collect).unwrap_or_default()
    }

    /// The windows of the taskbar, front to back, without our own.
    fn windows(&self) -> Vec<Source> {
        let list = |name| self.numbers(self.root, name, AtomEnum::WINDOW);
        let mut windows = list(self.atoms._NET_CLIENT_LIST_STACKING);
        if windows.is_empty() {
            windows = list(self.atoms._NET_CLIENT_LIST);
        }
        let own = std::process::id();
        let hidden = [
            self.atoms._NET_WM_STATE_HIDDEN,
            self.atoms._NET_WM_STATE_SKIP_TASKBAR,
        ];
        let source = |window: Window| {
            let state = self.numbers(window, self.atoms._NET_WM_STATE, AtomEnum::ATOM);
            let process = self.numbers(window, self.atoms._NET_WM_PID, AtomEnum::CARDINAL);
            if process.first() == Some(&own) || state.iter().any(|s| hidden.contains(s)) {
                return None;
            }
            let name = self
                .text(window, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)
                .or_else(|| self.text(window, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into()))?;
            let place = self.place(Target::Window(window)).ok()??;
            (!name.trim().is_empty()).then(|| Source {
                id: SourceId(format!("window:{window}")),
                kind: SourceKind::Window,
                name,
                width: place.width.into(),
                height: place.height.into(),
            })
        };
        windows.into_iter().rev().filter_map(source).collect()
    }
}

pub fn sources() -> Result<Vec<Source>> {
    let display = Display::open()?;
    let screens = display.monitors()?.into_iter().zip(1..);
    let mut sources: Vec<Source> = screens
        .map(|(monitor, number)| Source {
            id: SourceId(format!("screen:{}", monitor.name)),
            kind: SourceKind::Screen,
            name: format!("Screen {number}"),
            width: monitor.place.width.into(),
            height: monitor.place.height.into(),
        })
        .collect();
    sources.extend(display.windows());
    Ok(sources)
}

pub fn start(source: Option<&SourceId>, options: Options, on_event: OnEvent) -> Result<Worker> {
    let source = source.cloned();
    // Holds no picture, only that it is time to look again.
    let latest = Arc::new(Latest::new());
    let stop = latest.clone();
    Worker::spawn(
        move || stop.finish(Over::Stopped),
        move |ready| {
            let display = Display::open()?;
            let target = display.find(source.as_ref())?;
            let mut session = Session::open(display, target, options.cursor)?;
            ready.tell();
            latest.put(());
            hand_out(
                &latest,
                options.fps,
                on_event,
                |(), on_event| {
                    session.look(on_event)?;
                    latest.put(());
                    Ok(true)
                },
                || true,
            );
            Ok(())
        },
    )
}

struct Session {
    display: Display,
    target: Target,
    cursor: bool,
    /// The last picture that was shown.
    last: Vec<u8>,
    size: (u16, u16),
}

impl Session {
    fn open(display: Display, target: Target, cursor: bool) -> Result<Self> {
        let connection = &display.connection;
        let setup = connection.setup();
        let screen = setup.roots.iter().find(|s| s.root == display.root);
        let plain = screen.is_some_and(|screen| {
            screen
                .allowed_depths
                .iter()
                .flat_map(|d| &d.visuals)
                .any(|v| v.visual_id == screen.root_visual && v.red_mask == 0xff_0000)
        });
        ensure!(
            plain && setup.image_byte_order == ImageOrder::LSB_FIRST,
            "this display has colours that cannot be captured"
        );
        if cursor {
            // Has to be said before asking for the pointer.
            connection.xfixes_query_version(5, 0)?.reply()?;
        }
        if let Target::Window(window) = target
            && connection
                .extension_information(composite::X11_EXTENSION_NAME)?
                .is_some()
        {
            connection.composite_query_version(0, 4)?.reply()?;
            // Keeps the window's picture whole where others cover it. Ends with the
            // connection.
            connection
                .composite_redirect_window(window, Redirect::AUTOMATIC)?
                .check()?;
        }
        Ok(Self {
            display,
            target,
            cursor,
            last: Vec::new(),
            size: (0, 0),
        })
    }

    /// Shows what the target looks like now, if that is new. Fails when it is gone.
    fn look(&mut self, on_event: &mut OnEvent) -> Result<()> {
        let picture = match self.display.place(self.target)? {
            Some(place) => self.read(place)?.map(|pixels| (place, pixels)),
            None => None,
        };
        let Some((place, pixels)) = picture else {
            // Minimized, or its size changed just now.
            ensure!(self.display.exists(self.target), "the source is gone");
            return Ok(());
        };
        let size = (place.width, place.height);
        if size == self.size && pixels == self.last {
            return Ok(());
        }
        let (width, height) = (u32::from(size.0), u32::from(size.1));
        let frame = Frame::new(width, height, width as usize * 4, &pixels)?;
        on_event(Event::Frame(frame));
        self.last = pixels;
        self.size = size;
        Ok(())
    }

    fn read(&self, place: Place) -> Result<Option<Vec<u8>>> {
        let connection = &self.display.connection;
        let image = connection.get_image(
            ImageFormat::Z_PIXMAP,
            place.from,
            place.x,
            place.y,
            place.width,
            place.height,
            !0,
        )?;
        let pointer = self
            .cursor
            .then(|| connection.xfixes_get_cursor_image())
            .transpose()?;
        let pointer = pointer.and_then(|asked| asked.reply().ok());
        let Ok(image) = image.reply() else {
            return Ok(None);
        };
        let mut pixels = image.data;
        let len = usize::from(place.width) * usize::from(place.height) * 4;
        ensure!(
            matches!(image.depth, 24 | 32) && pixels.len() >= len,
            "a picture with other colours"
        );
        pixels.truncate(len);
        if let Some(p) = pointer {
            let pointer = Pointer {
                pixels: &p.cursor_image,
                width: p.width.into(),
                x: i32::from(p.x) - i32::from(p.xhot) - place.desktop.0,
                y: i32::from(p.y) - i32::from(p.yhot) - place.desktop.1,
            };
            draw(&pointer, &mut pixels, place.width.into());
        }
        Ok(Some(pixels))
    }
}
