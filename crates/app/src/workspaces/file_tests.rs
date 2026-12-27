//! Renaming and deleting project files, used as people do.

use super::pin_tests::{center, open};
use super::*;
use ::core::prelude::v1::test;
use std::{fs, path::Path};

/// A window that shows a project with these files, which contain their own names.
fn project<'a>(
    app: &'a mut TestAppContext,
    dir: &Path,
    names: &[&str],
) -> (Entity<View>, &'a mut VisualTestContext) {
    let root = dir.join("alpha");
    fs::create_dir_all(&root).unwrap();
    let (view, window) = open(app, dir, |db| {
        db.create_project("Alpha").unwrap();
        let project = db.projects().unwrap()[0].id;
        db.set_project_dir(project, Some(root.to_str().unwrap())).unwrap();
        for name in names {
            fs::write(root.join(name), name).unwrap();
            let (hash, size, modified) = duplex_files::hash_file(&root.join(name)).unwrap();
            db.record_local_file(project, name, hash, size, modified, false).unwrap();
        }
    });
    let node = center(window, "node Alpha");
    window.simulate_click(node, Modifiers::default());
    window.run_until_parked();
    (view, window)
}

fn listed(view: &Entity<View>, window: &mut VisualTestContext) -> Vec<String> {
    window.read(|cx| {
        let sync = &view.read(cx).sync;
        let files = sync.files[&sync.projects[0].id].iter();
        files.filter(|f| !f.deleted).map(|f| f.path.clone()).collect()
    })
}

fn press(window: &mut VisualTestContext, keys: &str) {
    window.simulate_keystrokes(keys);
    window.run_until_parked();
}

fn begin_rename(view: &Entity<View>, window: &mut VisualTestContext, from: &str, to: &str) {
    window.update(|window, cx| {
        view.update(cx, |v, cx| {
            let project = v.sync.projects[0].id;
            v.begin_edit_file(project, from.into(), window, cx);
            let input = v.board_ui.editing_file.as_ref().unwrap().2.clone();
            input.update(cx, |input, cx| input.set_value(to.to_owned(), window, cx));
        })
    });
    window.run_until_parked();
}

#[gpui::test]
fn renames_are_undone_and_redone_with_the_keyboard(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    let (view, window) = project(app, dir.path(), &["a.md"]);
    for (from, to) in [("a.md", "b.md"), ("b.md", "c.md")] {
        begin_rename(&view, window, from, to);
        press(window, "enter");
    }
    assert_eq!(listed(&view, window), ["c.md"]);

    // As fast as anyone can press it.
    press(window, "secondary-z secondary-z");
    assert_eq!(listed(&view, window), ["a.md"]);
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "a.md");
    press(window, "secondary-z");
    assert_eq!(listed(&view, window), ["a.md"]);
    press(window, "secondary-shift-z");
    assert_eq!(listed(&view, window), ["b.md"]);
    press(window, "secondary-y");
    assert_eq!(listed(&view, window), ["c.md"]);

    // While something is being written, the keys are about that.
    begin_rename(&view, window, "c.md", "d.md");
    press(window, "secondary-z secondary-shift-z");
    assert_eq!(listed(&view, window), ["c.md"]);
    press(window, "escape");

    // A click on the list gives the keys back to it, but one on a text field does not.
    window.update(|window, cx| {
        view.update(cx, |v, cx| {
            let project = v.sync.projects[0].id;
            v.toggle_create_file(project, window, cx);
        })
    });
    window.run_until_parked();
    let field = center(window, "create-file");
    window.simulate_click(field, Modifiers::default());
    press(window, "secondary-z");
    assert_eq!(listed(&view, window), ["c.md"]);
    let list = center(window, "project-body");
    window.simulate_click(list, Modifiers::default());

    // A new rename leaves nothing to redo.
    press(window, "secondary-z");
    assert_eq!(listed(&view, window), ["b.md"]);
    begin_rename(&view, window, "b.md", "e.md");
    press(window, "enter");
    press(window, "secondary-y");
    assert_eq!(listed(&view, window), ["e.md"]);
    window.read(|cx| assert_eq!(view.read(cx).error, None));
}

#[gpui::test]
fn undoing_a_rename_replaces_no_other_file(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    let (view, window) = project(app, dir.path(), &["a.md"]);
    begin_rename(&view, window, "a.md", "b.md");
    press(window, "enter");
    fs::write(root.join("a.md"), "another").unwrap();
    press(window, "secondary-z");
    assert_eq!(listed(&view, window), ["b.md"]);
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "another");
    assert_eq!(fs::read_to_string(root.join("b.md")).unwrap(), "a.md");
    window.read(|cx| {
        let error = view.read(cx).error.clone().unwrap();
        assert_eq!(error, "Could not rename b.md: a.md already exists");
    });
}

#[gpui::test]
fn a_file_that_got_lost_stays_listed(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    let (view, window) = project(app, dir.path(), &["a.md", "b.md"]);
    let scan = |window: &mut VisualTestContext| {
        let rules = duplex_files::IgnoreRules::default();
        let scan = duplex_files::scan_directory(&root, &rules).unwrap();
        window.update(|window, cx| {
            view.update(cx, |v, cx| {
                let project = v.sync.projects[0].id;
                v.with_db(
                    window,
                    cx,
                    move |db| db.sync_local_scan(project, &scan).unwrap(),
                    |v, _, window, cx| v.run(Command::Refresh, window, cx),
                );
            });
        });
        window.run_until_parked();
    };
    scan(window);
    fs::remove_file(root.join("a.md")).unwrap();
    scan(window);
    assert_eq!(listed(&view, window), ["a.md", "b.md"]);
    window.update(|window, cx| {
        view.update(cx, |v, cx| {
            let project = v.sync.projects[0].id;
            let file = v.sync.file(project, "a.md").unwrap().clone();
            assert!(!file.cached && v.is_available(&file));
            v.fetch_project_file(project, file, false, window, cx);
        })
    });
    window.run_until_parked();
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "a.md");
    window.read(|cx| {
        let sync = &view.read(cx).sync;
        assert!(sync.file(sync.projects[0].id, "a.md").unwrap().cached);
    });
}

#[gpui::test]
fn deletions_are_undone_unless_they_are_for_good(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    let (view, window) = project(app, dir.path(), &["a.md", "huge.bin"]);
    let delete = |window: &mut VisualTestContext, name: &str| {
        window.update(|window, cx| {
            view.update(cx, |v, cx| {
                let project = v.sync.projects[0].id;
                let file = v.sync.file(project, name).unwrap().clone();
                v.delete_project_file(project, file, window, cx);
            })
        });
        window.run_until_parked();
        press(window, "enter");
    };
    delete(window, "a.md");
    assert_eq!(listed(&view, window), ["huge.bin"]);
    assert!(!root.join("a.md").exists());
    for _ in 0..2 {
        press(window, "secondary-z");
        assert_eq!(listed(&view, window), ["a.md", "huge.bin"]);
        assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "a.md");
        press(window, "secondary-y");
        assert_eq!(listed(&view, window), ["huge.bin"]);
        assert!(!root.join("a.md").exists());
    }

    delete(window, "huge.bin");
    press(window, "escape");
    assert_eq!(listed(&view, window), ["huge.bin"]);
    assert!(root.join("huge.bin").exists());

    delete(window, "huge.bin");
    press(window, "enter");
    assert!(listed(&view, window).is_empty());
    assert!(!root.join("huge.bin").exists());
    // Nothing is left to bring back, and that must not undo something older instead.
    press(window, "secondary-z");
    assert!(listed(&view, window).is_empty());
    window.read(|cx| assert!(view.read(cx).error.is_some()));
    // The one before that can still be brought back, but never in place of another file.
    fs::write(root.join("a.md"), "another").unwrap();
    press(window, "secondary-z");
    assert!(listed(&view, window).is_empty());
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "another");
    assert!(dir.path().join("trashed-a.md").exists());
}
