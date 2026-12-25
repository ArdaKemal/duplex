//! The icon that stays while Duplex runs without a window.

use anyhow::Result;
use std::sync::Arc;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

const OPEN: &str = "open";
const QUIT: &str = "quit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Open,
    Quit,
}

/// What people do with the icon. There is only one set of handlers per process.
pub fn clicks() -> async_channel::Receiver<Click> {
    let (tx, rx) = async_channel::unbounded();
    let menu = tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        let click = match event.id.as_ref() {
            OPEN => Click::Open,
            QUIT => Click::Quit,
            _ => return,
        };
        let _ = menu.try_send(click);
    })));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = tx.try_send(Click::Open);
        }
    }));
    rx
}

/// Shows the icon until it is dropped.
pub fn show() -> Result<TrayIcon> {
    let menu = Menu::with_items(&[
        &MenuItem::with_id(OPEN, "Open", true, None),
        &MenuItem::with_id(QUIT, "Quit", true, None),
    ])?;
    Ok(TrayIconBuilder::new()
        .with_tooltip("Duplex")
        .with_icon(icon()?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?)
}

/// The icon of the executable, which has a drawing for every size.
#[cfg(windows)]
fn icon() -> Result<Icon> {
    Ok(Icon::from_resource(1, None)?)
}

#[cfg(not(windows))]
fn icon() -> Result<Icon> {
    const SIZE: u32 = 64;
    let image = raster::load_from_memory(include_bytes!("../assets/duplex.png"))?
        .resize_exact(SIZE, SIZE, raster::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Ok(Icon::from_rgba(image.into_raw(), SIZE, SIZE)?)
}
