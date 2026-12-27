//! The board with things pinned to it, used as people do.

use super::*;
use ::core::prelude::v1::test;
use duplex_chat::PinItem;
use std::{fs, path::Path};

/// Loads a workspace that nobody can reach. The timers of its connection would outlive the
/// test, and hold up the thread that all sockets share.
pub(super) fn load(app: &TestAppContext, folder: &Path, id: Uuid) -> storage::Loaded {
    let data = storage::load(folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    data.start.connection.as_ref().unwrap().stop();
    data
}

/// A window with the workspace that `fill` leaves behind.
pub(super) fn open<'a>(
    app: &'a mut TestAppContext,
    dir: &Path,
    fill: impl FnOnce(&mut Chat),
) -> (Entity<View>, &'a mut VisualTestContext) {
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir, None, None, cx);
    });
    let (folder, id) = storage::create(dir, "Atria Sense", "Kemal").unwrap();
    let mut db = Chat::open(folder.join(DATABASE)).unwrap();
    fill(&mut db);
    drop(db);
    let data = load(app, &folder, id);
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir, cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    window.update(|_, cx| {
        let worker = view.read(cx).worker.clone();
        worker.update(cx, |worker, _| worker.watching.ignore());
    });
    window.simulate_resize(size(px(1500.), px(900.)));
    window.run_until_parked();
    (view, window)
}

fn note(text: &str) -> PinItem {
    PinItem::Note(text.into())
}

pub(super) fn center(window: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
    let bounds = window.debug_bounds(selector);
    bounds.unwrap_or_else(|| panic!("Missing {selector}")).center()
}

fn titles(view: &Entity<View>, window: &mut VisualTestContext, project: bool) -> Vec<String> {
    window.read(|cx| {
        let v = view.read(cx);
        let scope = project.then(|| v.sync.projects[0].id);
        let pins = v.sync.pins(scope).iter();
        pins.map(|pin| v.pin_face(pin).title.to_string()).collect()
    })
}

fn drop_file(window: &mut VisualTestContext, path: &Path, position: Point<Pixels>) {
    drop_files(window, &[path.to_owned()], position);
}

pub(super) fn drop_files(
    window: &mut VisualTestContext,
    paths: &[std::path::PathBuf],
    position: Point<Pixels>,
) {
    let paths = ExternalPaths(paths.iter().cloned().collect());
    window.simulate_event(FileDropEvent::Entered { position, paths });
    window.simulate_event(FileDropEvent::Pending { position });
    window.simulate_event(FileDropEvent::Submit { position });
    window.run_until_parked();
}

#[gpui::test]
fn pins_hang_on_what_they_belong_to(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        db.create_project("Alpha").unwrap();
        let project = db.projects().unwrap()[0].id;
        for name in ["four", "three", "two", "one"] {
            db.create_pin(Some(project), note(name), "").unwrap();
        }
        db.create_pin(None, note("for all"), "").unwrap();
    });
    let shared = window.debug_bounds("pin for all").unwrap();
    let first = window.debug_bounds("pin one").unwrap();
    let second = window.debug_bounds("pin two").unwrap();
    assert!(shared.bottom() < first.top());
    assert!(first.bottom() < second.top());
    assert_eq!(first.left(), second.left());
    assert!(window.debug_bounds("pin three").is_none());

    // The rest is one click away, in the project itself.
    let more = center(window, "+2 more");
    window.simulate_click(more, Modifiers::default());
    window.run_until_parked();
    window.read(|cx| {
        let v = view.read(cx);
        assert_eq!(v.sync.selected, Some(v.sync.projects[0].id));
    });
}

#[gpui::test]
fn a_note_is_written_moved_and_taken_down(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        db.create_pin(None, note("older"), "").unwrap();
    });
    window.update(|window, cx| view.update(cx, |v, cx| v.new_note(None, window, cx)));
    window.run_until_parked();
    window.simulate_input("Release plan");
    let confirm = center(window, "confirm-pin");
    window.simulate_click(confirm, Modifiers::default());
    window.run_until_parked();
    assert_eq!(titles(&view, window, false), ["Release plan", "older"]);

    let (from, to) = (center(window, "pin older"), center(window, "pin Release plan"));
    window.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(from + point(px(12.), px(0.)), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(titles(&view, window, false), ["older", "Release plan"]);
    // Dragging a pin is neither a click on it nor a pan of the canvas.
    window.read(|cx| assert!(view.read(cx).pin_inputs().is_none()));

    // A click opens it for changes.
    let at = center(window, "pin older");
    window.simulate_click(at, Modifiers::default());
    window.run_until_parked();
    window.update(|window, cx| {
        let (text, _) = view.read(cx).pin_inputs().unwrap();
        text.unwrap().update(cx, |text, cx| text.set_value("newer", window, cx));
        view.update(cx, |v, cx| v.submit_pin(window, cx));
    });
    window.run_until_parked();
    assert_eq!(titles(&view, window, false), ["newer", "Release plan"]);
}

#[gpui::test]
fn dropped_files_go_where_they_were_dropped(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("main.rs"), "fn main() {}").unwrap();
    let outside = dir.path().join("results.csv");
    fs::write(&outside, "a,b").unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        db.create_project("Alpha").unwrap();
        let project = db.projects().unwrap()[0].id;
        db.set_project_dir(project, Some(root.to_str().unwrap())).unwrap();
        let (hash, size, modified) = duplex_files::hash_file(&root.join("main.rs")).unwrap();
        db.record_local_file(project, "main.rs", hash, size, modified, false).unwrap();
    });
    let canvas = window.debug_bounds("graph").unwrap();
    let submit = |window: &mut VisualTestContext, why: &'static str| {
        window.simulate_input(why);
        let confirm = center(window, "confirm-pin");
        window.simulate_click(confirm, Modifiers::default());
        window.run_until_parked();
    };
    drop_file(window, &outside, canvas.origin + point(px(30.), px(30.)));
    submit(window, "baseline");
    assert_eq!(titles(&view, window, false), ["results.csv"]);
    assert!(titles(&view, window, true).is_empty());

    // A file of the project stays that file instead of becoming a copy.
    let node = center(window, "node Alpha");
    drop_file(window, &root.join("main.rs"), node);
    submit(window, "start here");
    window.read(|cx| {
        let v = view.read(cx);
        let project = v.sync.projects[0].id;
        let pin = &v.sync.pins(Some(project))[0];
        assert_eq!(pin.item, PinItem::ProjectFile("main.rs".into()));
        assert_eq!(pin.why, "start here");
        assert_eq!(v.file_pin(project, "main.rs"), Some(pin.id));
        assert!(!v.pin_offline(&v.sync.pins(None)[0]));
        assert!(v.files.pending.is_empty());
    });
}

#[gpui::test]
fn a_pinned_message_is_found_in_a_long_history(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        let channel = db.channels().unwrap()[0].id;
        let mut wanted = None;
        for i in 0..160 {
            let sent = db.send(channel, &format!("message {i}"), None, &[]).unwrap();
            if i == 40 {
                wanted = Some(sent);
            }
        }
        db.create_pin(None, PinItem::Message(wanted.unwrap().0), "").unwrap();
    });
    let pin = center(window, "pin message 40");
    window.simulate_click(pin, Modifiers::default());
    window.run_until_parked();
    // The scroll range is known after the first frame.
    for _ in 0..2 {
        window.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        window.run_until_parked();
    }
    window.read(|cx| {
        let v = view.read(cx);
        assert!(v.screen == Screen::Chat);
        assert!(v.error.is_none());
        let (found, _) = v.pins.found.as_ref().expect("the message is marked");
        let row = v.row_of(*found).unwrap();
        let bounds = v.scroll.bounds_for_item(row).unwrap();
        let top = bounds.top() + v.scroll.offset().y;
        let area = v.scroll.bounds();
        assert!(top >= area.top() - px(1.) && top < area.bottom(), "{top:?} in {area:?}");
    });
}
