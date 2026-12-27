//! Several files dropped at once.

use super::pin_tests::{center, drop_files, open};
use super::*;
use ::core::prelude::v1::test;
use std::{fs, path::Path};

fn write(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    fs::create_dir_all(dir).unwrap();
    let paths: Vec<_> = names.iter().map(|name| dir.join(name)).collect();
    for path in &paths {
        fs::write(path, path.to_str().unwrap()).unwrap();
    }
    paths
}

#[gpui::test]
fn one_file_that_cannot_be_added_does_not_hold_up_the_others(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    write(&root, &["taken.md"]);
    let mut dropped = write(&dir.path().join("outside"), &["taken.md", "one.rs", "two.csv"]);
    dropped.push(dir.path().join("outside"));
    let (view, window) = open(app, dir.path(), |db| {
        db.create_project("Alpha").unwrap();
        let project = db.projects().unwrap()[0].id;
        db.set_project_dir(project, Some(root.to_str().unwrap())).unwrap();
    });
    let node = center(window, "node Alpha");
    window.simulate_click(node, Modifiers::default());
    window.run_until_parked();
    let list = center(window, "project-body");
    drop_files(window, &dropped, list);

    window.read(|cx| {
        let v = view.read(cx);
        let files = &v.sync.files[&v.sync.projects[0].id];
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        // The one in the way was in the project before.
        assert_eq!(names, ["one.rs", "taken.md", "two.csv"]);
        let (kept, _, _) = duplex_files::hash_file(&root.join("taken.md")).unwrap();
        assert_eq!(files[1].hash, kept);
        let error = v.error.as_deref().unwrap();
        assert!(error.starts_with("Could not add taken.md"), "{error}");
    });
    // What was there is still what it was.
    let kept = fs::read_to_string(root.join("taken.md")).unwrap();
    assert_eq!(kept, root.join("taken.md").to_str().unwrap());
}

#[gpui::test]
fn adding_to_a_missing_folder_deletes_nothing(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("alpha");
    write(&root, &["old.md"]);
    let dropped = write(&dir.path().join("outside"), &["new.md"]);
    let (view, window) = open(app, dir.path(), |db| {
        db.create_project("Alpha").unwrap();
        let project = db.projects().unwrap()[0].id;
        db.set_project_dir(project, Some(root.to_str().unwrap())).unwrap();
        let (hash, size, modified) = duplex_files::hash_file(&root.join("old.md")).unwrap();
        db.record_local_file(project, "old.md", hash, size, modified, false).unwrap();
    });
    fs::remove_dir_all(&root).unwrap();
    let project = window.read(|cx| view.read(cx).sync.projects[0].id);
    window.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.import_dropped_project_files(project, &dropped, window, cx);
        });
    });
    window.run_until_parked();
    assert!(root.join("new.md").is_file());
    let rules = duplex_files::IgnoreRules::default();
    let scan = duplex_files::scan_directory(&root, &rules).unwrap();
    window.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.with_db(
                window,
                cx,
                move |db| db.sync_local_scan(project, &scan).unwrap(),
                |v, published, window, cx| {
                    assert_eq!(published, 0);
                    v.run(Command::Refresh, window, cx);
                },
            );
        });
    });
    window.run_until_parked();
    window.read(|cx| {
        let files = &view.read(cx).sync.files[&project];
        assert!(files.iter().all(|f| !f.deleted) && files.len() == 2);
    });
}

#[gpui::test]
fn a_message_takes_as_many_files_as_it_holds(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..duplex_chat::MAX_ATTACHMENTS + 3)
        .map(|i| format!("{i}.txt"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let files = write(&dir.path().join("outside"), &names);
    let (view, window) = open(app, dir.path(), |_| {});
    let mut attach = |files: &[PathBuf]| {
        let paths = ExternalPaths(files.iter().cloned().collect());
        window.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.drop_files(&paths, window, cx);
                (v.files.pending.len(), v.error.take())
            })
        })
    };
    assert_eq!(attach(&files[..2]), (2, None));
    // Dropping the same ones again adds only what is new.
    assert_eq!(attach(&files[..5]), (5, None));
    let (pending, error) = attach(&files);
    assert_eq!(pending, duplex_chat::MAX_ATTACHMENTS);
    assert!(error.unwrap().starts_with("3 left out"));
}
