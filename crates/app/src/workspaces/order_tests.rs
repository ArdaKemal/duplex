//! Arranging the projects in the sidebar.

use super::pin_tests::{center, open};
use super::*;
use ::core::prelude::v1::test;

fn names(view: &Entity<View>, window: &mut VisualTestContext) -> Vec<String> {
    window.read(|cx| {
        let projects = view.read(cx).sync.projects.iter();
        projects.map(|p| p.name.clone()).collect()
    })
}

fn drag(window: &mut VisualTestContext, from: &'static str, to: &'static str) {
    let (start, end) = (center(window, from), center(window, to));
    let none = Modifiers::default();
    window.simulate_mouse_down(start, MouseButton::Left, none);
    window.simulate_mouse_move(start + point(px(0.), px(6.)), MouseButton::Left, none);
    window.simulate_mouse_move(end, MouseButton::Left, none);
    window.simulate_mouse_up(end, MouseButton::Left, none);
    window.run_until_parked();
}

#[gpui::test]
fn projects_are_arranged_in_the_sidebar(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = open(app, dir.path(), |db| {
        for name in ["Alpha", "Beta", "Gamma"] {
            db.create_project(name).unwrap();
        }
    });
    let nothing_open = |window: &mut VisualTestContext| {
        window.read(|cx| {
            let sync = &view.read(cx).sync;
            assert_eq!(sync.selected, None);
            // What stands in for an open project stays the same.
            assert_eq!(sync.selected_project().unwrap().name, "Alpha");
        });
    };
    drag(window, "project row Gamma", "project row Alpha");
    assert_eq!(names(&view, window), ["Gamma", "Alpha", "Beta"]);
    nothing_open(window);
    drag(window, "project row Gamma", "project row Beta");
    assert_eq!(names(&view, window), ["Alpha", "Beta", "Gamma"]);
    drag(window, "project row Alpha", "project row Beta");
    assert_eq!(names(&view, window), ["Beta", "Alpha", "Gamma"]);

    // Let go anywhere else, it stays where it was, and nothing gets opened.
    drag(window, "project row Gamma", "node Beta");
    assert_eq!(names(&view, window), ["Beta", "Alpha", "Gamma"]);
    nothing_open(window);

    // The rows are where the list says.
    let tops = ["project row Beta", "project row Alpha", "project row Gamma"]
        .map(|row| center(window, row).y);
    assert!(tops.is_sorted(), "{tops:?}");
}
