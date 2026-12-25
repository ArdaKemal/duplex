//! What there is to capture.

use crate::{Source, SourceId, SourceKind};
use anyhow::{Context, Result, bail};
use windows::{
    Graphics::SizeInt32,
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{
                DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW,
                GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetShellWindow, GetWindowLongPtrW, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, MONITORINFOF_PRIMARY,
            WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, PCWSTR},
};

#[derive(Clone, Copy)]
pub enum Target {
    Screen(HMONITOR),
    Window(HWND),
}

impl Target {
    /// The source with this id, or the main screen.
    pub fn find(id: Option<&SourceId>) -> Result<Self> {
        let Some(SourceId(id)) = id else {
            let main = screens().into_iter().next().context("there is no screen")?;
            return Ok(Self::Screen(main.monitor));
        };
        match id.split_once(':') {
            Some(("screen", device)) => {
                let screen = screens().into_iter().find(|s| s.device_name() == device);
                Ok(Self::Screen(screen.context("this screen is gone")?.monitor))
            }
            Some(("window", handle)) => {
                let handle: usize = handle.parse().context("not a window")?;
                let window = Self::Window(HWND(handle as *mut _));
                anyhow::ensure!(window.alive(), "this window is gone");
                Ok(window)
            }
            _ => bail!("not a screen or a window"),
        }
    }

    /// How large its picture is likely to get: a window can fill any of the screens.
    pub fn most(self) -> SizeInt32 {
        let mut most = SizeInt32::default();
        if let Self::Window(_) = self {
            for (width, height) in screens().iter().filter_map(Screen::size) {
                most.Width = most.Width.max(width as i32);
                most.Height = most.Height.max(height as i32);
            }
        }
        most
    }

    /// Whether the screen is still connected, or the window still open.
    pub fn alive(self) -> bool {
        match self {
            Self::Screen(monitor) => Screen::read(monitor).is_some(),
            // SAFETY: any value may be asked about; one that is not a window gives false.
            Self::Window(window) => unsafe { IsWindow(Some(window)) }.as_bool(),
        }
    }
}

struct Screen {
    monitor: HMONITOR,
    device: [u16; 32],
    main: bool,
}

impl Screen {
    fn read(monitor: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `info` is a MONITORINFOEXW and says so in its size; a stale monitor fails.
        let known =
            unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()).as_bool() };
        known.then_some(Self {
            monitor,
            device: info.szDevice,
            main: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
    }

    /// `\\.\DISPLAY1`
    fn device_name(&self) -> String {
        text(&self.device)
    }

    /// The size of its picture, whatever scaling this process sees.
    fn size(&self) -> Option<(u32, u32)> {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: the name is zero-terminated by the system, and `mode` says how large it is.
        let known = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(self.device.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
        };
        known
            .as_bool()
            .then_some((mode.dmPelsWidth, mode.dmPelsHeight))
    }
}

/// All screens, the main one first.
fn screens() -> Vec<Screen> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the vector below, which outlives the enumeration and is not used
        // by anyone else meanwhile.
        let found = unsafe { &mut *(found.0 as *mut Vec<HMONITOR>) };
        found.push(monitor);
        true.into()
    }
    let mut found: Vec<HMONITOR> = Vec::new();
    // SAFETY: `add` gets the vector it expects, and runs only before this returns.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut found as isize)) };
    let mut screens: Vec<Screen> = found.into_iter().filter_map(Screen::read).collect();
    screens.sort_by_key(|s| (!s.main, s.device));
    screens
}

/// What decides whether people see a window as one they could share.
#[derive(Clone, Debug, Default)]
struct Window {
    title: String,
    process: u32,
    visible: bool,
    minimized: bool,
    /// On another virtual desktop, or an app the system keeps suspended.
    cloaked: bool,
    /// A floating palette, which the taskbar leaves out too.
    tool: bool,
    /// The desktop itself.
    shell: bool,
    size: (u32, u32),
}

impl Window {
    fn read(window: HWND) -> Self {
        let mut process = 0;
        let mut title = [0; 512];
        let mut cloaked = 0u32;
        let mut frame = RECT::default();
        // SAFETY: these only read, into buffers whose sizes they get, and fail for a window
        // that is gone by now, which leaves the defaults.
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            let len = GetWindowTextW(window, &mut title).max(0) as usize;
            let _ = DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            let _ = DwmGetWindowAttribute(
                window,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut frame).cast(),
                size_of::<RECT>() as u32,
            );
            Self {
                title: text(&title[..len]),
                process,
                visible: IsWindowVisible(window).as_bool(),
                minimized: IsIconic(window).as_bool(),
                cloaked: cloaked != 0,
                tool: GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0,
                shell: GetShellWindow() == window,
                size: (
                    (frame.right - frame.left).max(0) as u32,
                    (frame.bottom - frame.top).max(0) as u32,
                ),
            }
        }
    }

    fn can_share(&self, own_process: u32) -> bool {
        self.visible
            && !self.minimized
            && !self.cloaked
            && !self.tool
            && !self.shell
            && self.process != own_process
            && !self.title.trim().is_empty()
            && self.size.0 > 0
            && self.size.1 > 0
    }
}

pub fn sources() -> Result<Vec<Source>> {
    unsafe extern "system" fn add(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: as for the screens, `found` is the vector below and nobody else uses it.
        let found = unsafe { &mut *(found.0 as *mut Vec<HWND>) };
        found.push(window);
        true.into()
    }
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: `add` gets the vector it expects, and runs only before this returns.
    unsafe { EnumWindows(Some(add), LPARAM(&raw mut windows as isize)) }?;

    let screens = screens()
        .into_iter()
        .zip(1..)
        .filter_map(|(screen, number)| {
            let (width, height) = screen.size()?;
            Some(Source {
                id: SourceId(format!("screen:{}", screen.device_name())),
                kind: SourceKind::Screen,
                name: format!("Screen {number}"),
                width,
                height,
            })
        });
    let own = std::process::id();
    let windows = windows.into_iter().filter_map(|handle| {
        let window = Window::read(handle);
        window.can_share(own).then(|| Source {
            id: SourceId(format!("window:{}", handle.0 as usize)),
            kind: SourceKind::Window,
            width: window.size.0,
            height: window.size.1,
            name: window.title,
        })
    });
    Ok(screens.chain(windows).collect())
}

fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_people_can_see_and_name_are_offered() {
        let shown = Window {
            title: "Notes".into(),
            process: 7,
            visible: true,
            size: (800, 600),
            ..Default::default()
        };
        assert!(shown.can_share(1));
        assert!(!shown.can_share(7), "our own");
        let but = |change: fn(&mut Window)| {
            let mut window = shown.clone();
            change(&mut window);
            window.can_share(1)
        };
        assert!(!but(|w| w.visible = false));
        assert!(!but(|w| w.minimized = true));
        assert!(!but(|w| w.cloaked = true));
        assert!(!but(|w| w.tool = true));
        assert!(!but(|w| w.shell = true));
        assert!(!but(|w| w.title = " ".into()));
        assert!(!but(|w| w.size.1 = 0));
    }

    #[test]
    fn ids_that_name_nothing_are_errors() {
        for id in ["", "screen:none", "window:", "window:0", "camera:1"] {
            assert!(Target::find(Some(&SourceId(id.into()))).is_err(), "{id:?}");
        }
    }
}
