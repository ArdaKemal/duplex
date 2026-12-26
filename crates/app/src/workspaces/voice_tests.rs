//! Managing voice rooms in the sidebar, as people do.

use super::pin_tests::{center, open};
use super::*;
use crate::voice::ActiveCall;
use crate::voice_room::Choice;
use ::core::prelude::v1::test;

fn names(view: &Entity<View>, window: &mut VisualTestContext) -> Vec<String> {
    window.read(|cx| {
        let rooms = view.read(cx).voice_rooms.iter();
        rooms.map(|room| room.name.clone()).collect()
    })
}

fn shown(view: &Entity<View>, window: &mut VisualTestContext) -> Option<String> {
    window.read(|cx| {
        let v = view.read(cx);
        let room = v.shown_voice_room().filter(|_| v.screen == Screen::Voice);
        room.map(|room| room.name.clone())
    })
}

fn click(window: &mut VisualTestContext, selector: &'static str, button: MouseButton) {
    let at = center(window, selector);
    window.simulate_mouse_move(at, None, Modifiers::default());
    window.simulate_mouse_down(at, button, Modifiers::default());
    window.simulate_mouse_up(at, button, Modifiers::default());
    window.run_until_parked();
}

/// Right-clicks a room and picks from its menu by the keyboard.
fn pick(window: &mut VisualTestContext, row: &'static str, keys: &str) {
    click(window, row, MouseButton::Right);
    window.simulate_keystrokes(keys);
    window.run_until_parked();
}

fn rename(view: &Entity<View>, window: &mut VisualTestContext, row: &'static str, name: &str) {
    pick(window, row, "down enter");
    window.update(|window, cx| {
        let (_, input, _) = view.read(cx).board_ui.editing_name.as_ref().expect("no field");
        let input = input.clone();
        input.update(cx, |input, cx| input.set_value(name, window, cx));
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
}

#[gpui::test]
fn voice_rooms_are_added_renamed_and_deleted_in_the_sidebar(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |_| {});
    assert_eq!(names(&view, window), ["Lounge"]);

    click(window, "add-voice-room", MouseButton::Left);
    window.simulate_input("Studio");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(names(&view, window), ["Lounge", "Studio"]);
    // It opens, but nothing joins on its own.
    assert_eq!(shown(&view, window).as_deref(), Some("Studio"));
    window.read(|cx| assert!(view.read(cx).voice.read(cx).active_call.is_none()));

    rename(&view, window, "voice row Studio", "Stage");
    assert_eq!(names(&view, window), ["Lounge", "Stage"]);
    assert_eq!(shown(&view, window).as_deref(), Some("Stage"));
    rename(&view, window, "voice row Lounge", "stage");
    assert_eq!(names(&view, window), ["Lounge", "Stage"]);
    window.read(|cx| {
        let error = view.read(cx).error.as_deref();
        assert_eq!(error, Some("That name is already in use"));
    });
    rename(&view, window, "voice row Lounge", "Kitchen");
    assert_eq!(names(&view, window), ["Kitchen", "Stage"]);

    // Deleting the room you are in and look at takes you out of both.
    window.update(|_, cx| {
        let v = view.read(cx);
        let call = crate::voice_room::call_of(v.voice_room.shown.unwrap());
        v.voice.clone().update(cx, |voice, _| voice.active_call = Some(ActiveCall { call }));
    });
    pick(window, "voice row Stage", "down down enter");
    assert_eq!(names(&view, window), ["Kitchen", "Stage"], "deleted without asking");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(names(&view, window), ["Kitchen"]);
    window.read(|cx| {
        let v = view.read(cx);
        assert!(v.voice.read(cx).active_call.is_none());
        assert!(v.screen == Screen::Board);
    });
}

#[gpui::test]
fn every_room_shows_its_own_background(app: &mut TestAppContext) {
    use duplex_rooms::Kind;
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        db.create_voice_room("Studio").unwrap();
    });
    window.update(|_, cx| {
        view.read(cx).voice.clone().update(cx, |v, cx| {
            let call = |i: usize| crate::voice_room::call_of(v.listed[i].id);
            let (lounge, studio) = (call(0), call(1));
            v.hear_room_pick(studio, Choice::Background, Kind::Campfire.id(), 1, cx);
            assert_eq!(v.inside(studio), Kind::Campfire);
            assert_eq!(v.inside(lounge), Kind::Lounge);
        })
    });
}

#[gpui::test]
fn positional_audio_follows_where_people_stand(app: &mut TestAppContext) {
    use duplex_rooms::Tile;
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |_| {});
    click(window, "voice row Lounge", MouseButton::Left);
    let peer = PeerId::generate();
    let (call, floor) = window.update(|_, cx| {
        let call = crate::voice_room::call_of(view.read(cx).voice_room.shown.unwrap());
        view.read(cx).voice.clone().update(cx, |v, _| {
            v.active_call = Some(ActiveCall { call });
            // The longest row of floor to walk along.
            let plan = &duplex_rooms::scene(v.inside(call)).plan;
            let row = |y| {
                let tiles = (0..duplex_rooms::MAX_COLS).map(move |x| Tile { x, y });
                tiles.filter(|&t| plan.walkable(t)).collect::<Vec<_>>()
            };
            let rows = (0..duplex_rooms::MAX_ROWS).map(row);
            (call, rows.max_by_key(Vec::len).unwrap())
        })
    });
    let (left, right) = (floor[0], *floor.last().unwrap());
    assert!(right.x - left.x > 4);
    let place = |window: &mut VisualTestContext, them: Tile| {
        window.update(|_, cx| {
            view.read(cx).voice.clone().update(cx, |v, cx| {
                v.rooms.entry(call).or_default().entry(peer).or_default().tile = Some(them);
                v.apply_person_volumes(cx);
            })
        });
    };
    let wait = |window: &mut VisualTestContext, ms: u64| {
        for _ in 0..ms.div_ceil(33) {
            window.executor().advance_clock(std::time::Duration::from_millis(33));
            window.run_until_parked();
        }
    };
    let walk = |window: &mut VisualTestContext, tile: Tile| {
        window.update(|_, cx| view.read(cx).voice.clone().update(cx, |v, cx| v.move_to(tile, cx)));
    };
    let ears = |window: &mut VisualTestContext| {
        window.read(|cx| {
            let ears = {
                let now = cx.background_executor().now();
                view.read(cx).voice.read(cx).person_ears(now)
            };
            assert_eq!(ears.len(), 1);
            assert_eq!(ears[0].0, peer);
            ears[0].1
        })
    };
    place(window, right);
    walk(window, left);
    wait(window, 2500);
    assert_eq!(ears(window), [1.; 2], "on before anyone turned it on");

    click(window, "room-positional", MouseButton::Left);
    let [l, r] = ears(window);
    assert!(l < r && r < 1., "{l} {r}");
    // Next to them, at full volume, and still on the right.
    walk(window, floor[floor.len() - 2]);
    // They get louder with every step, not all at once.
    let mut before = [l, r];
    assert_eq!(ears(window), before, "there before you walked");
    for step in 1..4 {
        wait(window, 300);
        let now = ears(window);
        assert!(now[1] > before[1], "step {step}: {before:?} to {now:?}");
        before = now;
    }
    assert!(before[1] < 1., "there too soon: {before:?}");
    wait(window, 2500);
    let [l, r] = ears(window);
    assert!(window.read(|cx| view.read(cx).voice.read(cx).walking.is_none()), "never stops");
    assert!(l < r && r > 1., "{l} {r}");
    // On their other side.
    place(window, left);
    // Their steps are heard too.
    assert!(ears(window)[1] > 1.);
    wait(window, 2500);
    let [l, r] = ears(window);
    assert!(l > r && l < 1., "{l} {r}");

    click(window, "room-positional", MouseButton::Left);
    assert_eq!(ears(window), [1.; 2]);
    // Next door you hear them through the door, and nothing jumps on the way there.
    click(window, "room-positional", MouseButton::Left);
    place(window, Tile { x: 12, y: 4 });
    walk(window, Tile { x: 12, y: 3 });
    wait(window, 2500);
    let mut before = ears(window);
    assert!(before[0] > 0.9 && before[1] > 0.9, "{before:?}");
    walk(window, Tile { x: 17 + 14, y: 4 });
    for step in 0..80 {
        wait(window, 33);
        let now = ears(window);
        for (a, b) in before.into_iter().zip(now) {
            assert!((b / a).log2().abs() < 0.35, "step {step}: {before:?} to {now:?}");
        }
        before = now;
    }
    assert!(before[0] > before[1] && before[0] < 0.6, "{before:?}");
    // Right behind the wall is further away than it looks.
    walk(window, Tile { x: 17, y: 4 });
    place(window, Tile { x: 16, y: 4 });
    wait(window, 2500);
    let [l, r] = ears(window);
    assert!(l < 0.7 && r < 0.7, "{l} {r}");
    click(window, "room-positional", MouseButton::Left);

    // Someone else turns it on, and an older word from before does not turn it off again.
    window.update(|_, cx| {
        view.read(cx).voice.clone().update(cx, |v, cx| {
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
            let later = later.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
            v.hear_room_pick(call, Choice::Positional, 1, later, cx);
            v.hear_room_pick(call, Choice::Positional, 0, later - 1, cx);
        })
    });
    assert!(ears(window)[0] > ears(window)[1]);
}

#[gpui::test]
fn the_last_of_many_users_can_be_scrolled_to(app: &mut TestAppContext) {
    use duplex_governance::{Action, Signer};
    const JOINED: usize = 40;
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        let key = db.db_path().unwrap().with_file_name("identity.pk8");
        let identity = duplex_sync::Identity::load(&key).unwrap();
        let owner = identity.signer();
        let mut ledger = db.stored_governance().unwrap().unwrap();
        let invite = Action::PublishInvite {
            invite_id: [0; 16],
            code_hash: [0; 32],
            expires_at: None,
            max_uses: None,
        };
        ledger.append(owner, invite).unwrap();
        for i in 0..JOINED {
            let member = Signer::generate().unwrap().0.public_key();
            let accept = Action::AcceptMember {
                member,
                display_name: format!("User {i:02}"),
                device_name: "Desktop".into(),
                invite_id: [0; 16],
            };
            ledger.append(owner, accept).unwrap();
        }
        db.save_governance_events(ledger.events()).unwrap();
    });
    let (width, height) = MIN_WINDOW;
    window.simulate_resize(size(px(width), px(height)));
    click(window, "nav-users", MouseButton::Left);

    let inside = |window: &mut VisualTestContext, row: &'static str| {
        let area = window.read(|cx| view.read(cx).users_ui.scroll.bounds());
        assert!(area.bottom() <= px(height), "{area:?}");
        let row = window.debug_bounds(row).unwrap();
        row.top() >= area.top() && row.bottom() <= area.bottom()
    };
    assert!(inside(window, "member-row-0"));
    assert!(!inside(window, "member-row-40"));
    let profile = window.debug_bounds("switch-workspace").unwrap();
    assert!(profile.bottom() <= px(height));

    let area = window.read(|cx| view.read(cx).users_ui.scroll.bounds());
    window.simulate_event(ScrollEvent {
        position: area.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-100_000.))),
        ..Default::default()
    });
    window.run_until_parked();
    // Your own devices come after the members.
    assert!(inside(window, "device-row-0"));
    assert!(!inside(window, "member-row-0"));
}
