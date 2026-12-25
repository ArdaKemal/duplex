//! A workspace goes on without its window, and comes back in a new one.

use super::pin_tests::open;
use super::*;
use crate::{notifications::Target, voice::ActiveCall, worker::Worker};
use ::core::prelude::v1::test;
use std::path::Path;

/// What another device would bring in.
fn receive(worker: &Entity<Worker>, app: &mut TestAppContext, body: &str) -> ChannelId {
    let db = worker.read_with(app, |worker, _| worker.db.clone());
    let mut db = db.try_lock().expect("nothing uses the database");
    let channel = db.channels().unwrap()[0].id;
    db.send(channel, body, None, &[]).unwrap();
    channel
}

/// Makes a closed window leave everything in the background, without a real tray icon.
fn close(view: Entity<View>, window: &mut VisualTestContext) -> (WeakEntity<View>, Entity<Worker>) {
    let gone = view.downgrade();
    let worker = window.read(|cx| view.read(cx).worker.clone());
    drop(view);
    window.update(|window, _| window.remove_window());
    window.run_until_parked();
    (gone, worker)
}

fn reopen(worker: &Entity<Worker>, link: Option<desktop::Link>, app: &mut TestAppContext) -> Entity<View> {
    app.update(|cx| desktop::open(link, cx));
    app.run_until_parked();
    let window = app.windows()[0];
    let host = app.update(|cx| {
        window
            .update(cx, |root, _, cx| {
                let root = root.downcast::<Root>().unwrap();
                root.read(cx).view().clone().downcast::<Workspaces>().unwrap()
            })
            .unwrap()
    });
    host.read_with(app, |host, _| {
        let session = host.current().expect("a workspace is shown");
        assert_eq!(session.worker, *worker, "started a second time");
        session.view.clone()
    })
}

fn start(app: &mut TestAppContext, dir: &Path) -> (WeakEntity<View>, Entity<Worker>) {
    let (view, window) = open(app, dir, |_| {});
    close(view, window)
}

#[gpui::test]
fn the_workspace_goes_on_without_its_window(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (gone, worker) = start(app, dir.path());
    assert!(gone.upgrade().is_none(), "the view stayed in memory");
    assert!(app.windows().is_empty());
    worker.read_with(app, |worker, cx| {
        assert!(!worker.attached());
        assert!(worker.accessible());
        assert_eq!(worker.voice.read(cx).listed.len(), 1);
    });

    // A project that arrives now is followed as well.
    let db = worker.read_with(app, |worker, _| worker.db.clone());
    db.try_lock().unwrap().create_project("Alpha").unwrap();
    worker.update(app, |worker, cx| worker.recorded(cx));
    app.run_until_parked();
    worker.read_with(app, |worker, _| assert_eq!(worker.projects[0].name, "Alpha"));
}

#[gpui::test]
fn a_new_window_shows_what_happened_meanwhile(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, worker) = start(app, dir.path());
    let channel = receive(&worker, app, "while you were away");
    worker.update(app, |worker, cx| worker.recorded(cx));
    app.run_until_parked();
    let seen = worker.read_with(app, |worker, _| worker.notifications.last_seen_seq);
    assert!(seen > 0, "nobody was told");

    let view = reopen(&worker, None, app);
    view.read_with(app, |v, cx| {
        assert_eq!(v.messages[0].body, "while you were away");
        assert!(v.worker.read(cx).attached());
        assert_eq!(v.worker.read(cx).notifications.last_seen_seq, seen);
        assert!(v.screen == Screen::Board);
    });

    // From here on the window hears about it again.
    receive(&worker, app, "and now");
    worker.update(app, |worker, cx| worker.recorded(cx));
    app.run_until_parked();
    view.read_with(app, |v, _| {
        assert!(v.messages.iter().any(|m| m.body == "and now"));
        assert_eq!(v.active, channel);
    });
}

#[gpui::test]
fn a_notification_opens_what_it_is_about(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, worker) = start(app, dir.path());
    let id = worker.read_with(app, |worker, _| worker.id);
    let view = reopen(&worker, Some((Some(id), Target::Users)), app);
    view.read_with(app, |v, _| assert!(v.screen == Screen::Users));
    app.update(|cx| assert!(desktop::pending_link(cx).is_none()));

    // With the window there, it goes to the same one.
    let channel = view.read_with(app, |v, _| v.active);
    app.update(|cx| desktop::open(Some((Some(id), Target::Channel(channel))), cx));
    app.run_until_parked();
    assert_eq!(app.windows().len(), 1);
    view.read_with(app, |v, _| assert!(v.screen == Screen::Chat));
}

#[gpui::test]
fn a_call_goes_on_without_the_window(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |_| {});
    let call = window.update(|_, cx| {
        let v = view.read(cx);
        let call = crate::voice_room::call_of(v.voice_rooms[0].id);
        v.voice.clone().update(cx, |voice, _| voice.active_call = Some(ActiveCall { call }));
        call
    });
    let (_, worker) = close(view, window);
    let in_call = |app: &mut TestAppContext| {
        worker.read_with(app, |worker, cx| worker.voice.read(cx).is_in_call(call))
    };
    assert!(in_call(app));
    let view = reopen(&worker, None, app);
    assert!(in_call(app));
    view.read_with(app, |v, _| assert_eq!(v.voice_rooms.len(), 1));
}

#[gpui::test]
fn everything_that_arrived_at_once_is_noticed(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, worker) = start(app, dir.path());
    for i in 0..120 {
        receive(&worker, app, &format!("message {i}"));
    }
    worker.update(app, |worker, cx| worker.recorded(cx));
    app.run_until_parked();
    let db = worker.read_with(app, |worker, _| worker.db.clone());
    let latest = db.try_lock().unwrap().latest_seq().unwrap();
    worker.read_with(app, |worker, _| {
        assert_eq!(worker.notifications.last_seen_seq, latest)
    });
}

#[gpui::test]
fn a_click_that_leads_nowhere_is_forgotten(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, worker) = start(app, dir.path());
    let gone = Uuid::new_v4();
    let view = reopen(&worker, Some((Some(gone), Target::Users)), app);
    app.update(|cx| assert!(desktop::pending_link(cx).is_none()));
    view.read_with(app, |v, _| assert!(v.screen == Screen::Board));
}
