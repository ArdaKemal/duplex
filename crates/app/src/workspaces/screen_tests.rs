//! Sharing a screen and opening someone else's, as people do.

use super::pin_tests::{center, open};
use super::*;
use crate::voice::{ActiveCall, Sharing};
use crate::voice_room::{ScreenPicture, call_of};
use ::core::prelude::v1::test;
use duplex_rooms::Kind;
use duplex_screen::{FrameRate, Picture, Resolution};
use std::path::Path;

fn click(window: &mut VisualTestContext, selector: &'static str) {
    let at = center(window, selector);
    window.simulate_mouse_move(at, None, Modifiers::default());
    window.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
}

fn shows(window: &mut VisualTestContext, selector: &'static str) -> bool {
    window.debug_bounds(selector).is_some()
}

/// Changes the call as the network would.
fn call<R>(
    view: &Entity<View>,
    window: &mut VisualTestContext,
    change: impl FnOnce(&mut crate::voice::Voice, [u8; 16], &mut Context<crate::voice::Voice>) -> R,
) -> R {
    let result = window.update(|_, cx| {
        let v = view.read(cx);
        let call = call_of(v.voice_rooms[0].id);
        v.voice.clone().update(cx, |voice, cx| {
            let result = change(voice, call, cx);
            cx.notify();
            result
        })
    });
    window.run_until_parked();
    // Marks are placed from where the room was painted.
    window.update(|window, _| window.refresh());
    window.run_until_parked();
    result
}

/// You in the Lounge with some people who share their screens.
fn in_call<'a>(
    app: &'a mut TestAppContext,
    dir: &Path,
    kind: Kind,
    presenters: usize,
) -> (Entity<View>, &'a mut VisualTestContext, Vec<PeerId>) {
    let (view, window) = open(app, dir, |_| {});
    click(window, "voice row Lounge");
    let peers: Vec<_> = (0..presenters).map(|_| PeerId::generate()).collect();
    call(&view, window, |voice, call, cx| {
        voice.active_call = Some(ActiveCall { call });
        voice.set_room_background(call, kind, cx);
        for &peer in &peers {
            voice.hear_share(peer, call, true, cx);
        }
    });
    (view, window, peers)
}

/// Lets everyone walk for a while.
fn walk_for(window: &mut VisualTestContext, ms: u64) {
    for _ in 0..ms.div_ceil(33) {
        window.executor().advance_clock(std::time::Duration::from_millis(33));
        window.run_until_parked();
    }
    window.update(|window, _| window.refresh());
    window.run_until_parked();
}

/// The room your bot is in, whether or not it already got there.
fn inside(view: &Entity<View>, window: &mut VisualTestContext) -> Kind {
    call(view, window, |v, call, _| v.inside(call))
}

fn watching(view: &Entity<View>, window: &mut VisualTestContext) -> Option<PeerId> {
    window.read(|cx| view.read(cx).voice.read(cx).watching())
}

fn selector(name: String) -> &'static str {
    name.leak()
}

#[gpui::test]
fn the_share_panel_remembers_the_quality(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, _) = in_call(app, dir.path(), Kind::Lounge, 0);
    if duplex_screen::system_picks() {
        return;
    }
    click(window, "voice-share");
    for resolution in ["480p", "720p", "1080p", "1440p", "2160p"] {
        assert!(shows(window, resolution), "{resolution} is not offered");
    }
    click(window, "2160p");
    click(window, "60");
    window.read(|cx| {
        let quality = view.read(cx).app_settings.share_quality;
        assert_eq!(quality.resolution, Resolution::P2160);
        assert_eq!(quality.frame_rate, FrameRate::Fps60);
        assert_eq!(crate::settings::AppSettings::load(dir.path()).share_quality, quality);
        assert_eq!(view.read(cx).voice.read(cx).sharing(), Sharing::No);
    });
    // A click beside it closes it, and does not reach the room.
    let tile = call(&view, window, |voice, call, _| voice.room_tiles(call));
    window.simulate_click(point(px(700.), px(300.)), Modifiers::default());
    window.run_until_parked();
    assert!(!shows(window, "2160p"));
    let after = call(&view, window, |voice, call, _| voice.room_tiles(call));
    assert_eq!(tile, after);

    click(window, "voice-share");
    assert!(shows(window, "2160p"));
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(!shows(window, "2160p"));
}

#[gpui::test]
fn a_mark_on_the_presenter_opens_their_screen(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, peers) = in_call(app, dir.path(), Kind::Lounge, 1);
    assert!(!shows(window, "room-screen"), "the lounge has no screen");
    assert_eq!(watching(&view, window), None, "opened by itself");
    let mark = selector(format!("presenter {}", peers[0].0));
    click(window, mark);
    assert_eq!(watching(&view, window), Some(peers[0]));
    assert!(shows(window, "watched-screen"));
    assert!(shows(window, "voice-share"), "the call is out of reach");

    click(window, "watch-back");
    assert_eq!(watching(&view, window), None);
    assert!(shows(window, mark));

    click(window, mark);
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert_eq!(watching(&view, window), None);

    // They stop while you watch.
    click(window, mark);
    call(&view, window, |v, call, cx| v.hear_share(peers[0], call, false, cx));
    assert_eq!(watching(&view, window), None);
    assert!(!shows(window, "watched-screen") && !shows(window, mark));
}

#[gpui::test]
fn the_television_opens_the_screen(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, peers) = in_call(app, dir.path(), Kind::Lounge, 0);
    click(window, "room-door");
    walk_for(window, 2500);
    assert_eq!(inside(&view, window), Kind::TvRoom);
    assert!(!shows(window, "room-screen"), "nothing is on");
    let first = PeerId::generate();
    call(&view, window, |v, call, cx| v.hear_share(first, call, true, cx));
    click(window, "room-screen");
    assert_eq!(watching(&view, window), Some(first));
    click(window, "watch-back");

    // Several people: it asks which.
    let second = PeerId::generate();
    call(&view, window, |v, call, cx| v.hear_share(second, call, true, cx));
    click(window, "room-screen");
    assert_eq!(watching(&view, window), None);
    click(window, selector(format!("watch {}", second.0)));
    assert_eq!(watching(&view, window), Some(second));
    click(window, "watch-other");
    click(window, selector(format!("watch {}", first.0)));
    assert_eq!(watching(&view, window), Some(first));
    assert!(peers.is_empty());
}

#[gpui::test]
fn you_walk_next_door_and_back(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, peers) = in_call(app, dir.path(), Kind::Lounge, 1);
    walk_for(window, 2500);
    let mark = selector(format!("presenter {}", peers[0].0));
    assert!(shows(window, mark) && !shows(window, "next-door"));
    let start = center(window, mark);

    click(window, "room-door");
    assert_eq!(inside(&view, window), Kind::TvRoom);
    // It takes a moment to get there: you still see the Lounge.
    walk_for(window, 100);
    assert!(shows(window, mark) && !shows(window, "room-screen"));
    walk_for(window, 2500);
    // Now the television is there, and whoever stayed is behind the door.
    assert!(shows(window, "room-screen") && shows(window, "next-door"));
    assert!(!shows(window, mark));

    // They follow you through the same door.
    call(&view, window, |v, call, _| {
        let house = v.shared.background(call);
        let spot = house.presenter();
        v.rooms.get_mut(&call).unwrap().get_mut(&peers[0]).unwrap().tile = spot;
    });
    assert!(shows(window, "next-door"));
    walk_for(window, 2500);
    assert!(shows(window, mark) && !shows(window, "next-door"));

    click(window, "room-door");
    walk_for(window, 2500);
    assert_eq!(inside(&view, window), Kind::Lounge);
    assert!(shows(window, "next-door") && !shows(window, "room-screen"));
    // A click on the floor walks there too, bit by bit.
    call(&view, window, |v, call, _| {
        v.rooms.get_mut(&call).unwrap().get_mut(&peers[0]).unwrap().tile =
            Some(duplex_rooms::Tile { x: 1, y: 4 });
    });
    walk_for(window, 2500);
    let there = center(window, mark);
    assert_ne!(there, start);
    call(&view, window, |v, call, _| {
        v.rooms.get_mut(&call).unwrap().get_mut(&peers[0]).unwrap().tile =
            Some(duplex_rooms::Tile { x: 12, y: 4 });
    });
    walk_for(window, 200);
    let halfway = center(window, mark);
    walk_for(window, 2500);
    let end = center(window, mark);
    assert!(there.x < halfway.x && halfway.x < end.x);
}

#[gpui::test]
fn nobody_sends_what_is_out_of_sight(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, peers) = in_call(app, dir.path(), Kind::Lounge, 1);
    assert!(!shows(window, "voice-watch"), "offered twice");
    window.update(|window, cx| {
        view.update(cx, |v, cx| v.run(Command::ShowBoard, window, cx));
    });
    window.run_until_parked();
    // The call bar takes you there.
    click(window, "voice-watch");
    assert_eq!(watching(&view, window), Some(peers[0]));
    assert!(shows(window, "watched-screen"));
    // Going elsewhere closes it.
    window.update(|window, cx| {
        view.update(cx, |v, cx| v.run(Command::ShowBoard, window, cx));
    });
    window.run_until_parked();
    assert_eq!(watching(&view, window), None);

    click(window, "voice-watch");
    assert!(watching(&view, window).is_some());
    let voice = window.read(|cx| view.read(cx).voice.clone());
    drop(view);
    window.update(|window, _| window.remove_window());
    window.run_until_parked();
    window.read(|cx| assert_eq!(voice.read(cx).watching(), None));
}

#[gpui::test]
fn a_screen_fills_the_window_and_gives_it_back(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, peers) = in_call(app, dir.path(), Kind::Lounge, 1);
    let is_full = |window: &mut VisualTestContext| window.update(|w, _| w.is_fullscreen());
    let mark = selector(format!("presenter {}", peers[0].0));
    click(window, mark);
    click(window, "watch-full");
    assert!(shows(window, "full-screen") && is_full(window));
    // The controls go when the pointer rests, and come back when it moves.
    window.executor().advance_clock(std::time::Duration::from_secs(3));
    window.run_until_parked();
    assert!(!shows(window, "watch-full"));
    window.simulate_mouse_move(point(px(40.), px(40.)), None, Modifiers::default());
    window.run_until_parked();
    assert!(shows(window, "watch-full"));

    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(!is_full(window) && shows(window, "watched-screen"));
    assert_eq!(watching(&view, window), Some(peers[0]));

    click(window, "watch-full");
    call(&view, window, |v, call, cx| v.hear_share(peers[0], call, false, cx));
    assert!(!is_full(window) && !shows(window, "full-screen"));
}

#[gpui::test]
fn old_pictures_leave_memory(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window, peers) = in_call(app, dir.path(), Kind::Lounge, 1);
    click(window, selector(format!("presenter {}", peers[0].0)));
    let mut old = Vec::new();
    for _ in 0..5 {
        let picture = Picture {
            width: 64,
            height: 36,
            pixels: vec![255; 64 * 36 * 4],
        };
        let image = ScreenPicture::image(picture).unwrap();
        old.push(std::sync::Arc::downgrade(&image));
        call(&view, window, |v, _, cx| v.show_picture(image, cx));
    }
    call(&view, window, |v, _, cx| v.stop_watching(cx));
    call(&view, window, |_, _, _| ());
    for (i, image) in old.iter().enumerate() {
        assert_eq!(image.strong_count(), 0, "picture {i} is still held");
    }
}
