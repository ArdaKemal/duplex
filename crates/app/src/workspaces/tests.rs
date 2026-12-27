use super::*;
use ::core::prelude::v1::test;
use anyhow::Result;
use duplex_sync::Identity;
use std::fs;

#[test]
fn accepted_invitation_adds_a_workspace_without_adopting_the_original_database() -> Result<()> {
    use duplex_relay::RelayServer;
    use std::time::Duration;

    let (executor, foreground) = crate::test_executors();
    let relay = foreground.block_on(RelayServer::bind("127.0.0.1:0".parse()?))?;
    let addr = relay.local_addr();
    let runtime = executor.clone();
    let _relay = executor.spawn(relay.serve(move |task| runtime.spawn(task).detach()));
    let owner = tempfile::tempdir()?;
    let (owner_dir, id) = storage::create(owner.path(), "Design", "Ari")?;
    let (tx, events) = async_channel::unbounded();
    let owner_connection = network::start(&owner_dir, false, executor.clone(), tx)?;
    let changes = &owner_connection.changes;
    changes.set_relay_url(addr.to_string())?;
    let root = tempfile::tempdir()?;
    let mut original = Chat::open(root.path().join(DATABASE))?;
    let original_id = original.workspace();
    original.create_project("Private")?;
    let timeout = Duration::from_secs(12);
    let joined = foreground
        .block_with_timeout(timeout, async {
            while !changes.relay_connected() {
                events.recv().await?;
            }
            let invite = changes.create_invite(Some(3600), Some(1))?;
            let (tx, _progress) = async_channel::unbounded();
            let joining = executor.spawn(join::Invitation::Join(invite, "Mira".into()).accept(
                root.path().to_owned(),
                executor.clone(),
                tx,
            ));
            while changes.pending_requests().is_empty() {
                events.recv().await?;
            }
            changes.accept_join_request(changes.pending_requests()[0].pubkey)?;
            joining.await
        })
        .unwrap_or_else(|_| panic!("Timed out joining the local relay"))?;
    assert_eq!(joined.start.db.workspace().0, id);
    assert_eq!(joined.contents.snapshot.0, "Design");
    assert!(joined.contents.snapshot.1.is_empty());
    assert!(
        joined
            .start
            .connection
            .as_ref()
            .unwrap()
            .changes
            .local_user_id()
            .is_some()
    );
    let reopened = Chat::open(root.path().join(DATABASE))?;
    assert_eq!(reopened.workspace(), original_id);
    assert_eq!(reopened.projects()?[0].name, "Private");
    assert!(reopened.stored_governance()?.is_none());
    assert_eq!(storage::discover(root.path())?.len(), 2);
    Ok(())
}

#[test]
fn workspaces_keep_separate_membership_projects_and_history() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut original = Chat::open(root.path().join(DATABASE))?;
    let channel = original.channels()?[0].id;
    original.send(channel, "private draft", None, &[])?;
    original.create_project("Engine")?;
    let (dir, id) = storage::create(root.path(), " Studio ", "Mira")?;
    let mut other = Chat::open(dir.join(DATABASE))?;
    assert_ne!(original.workspace(), other.workspace());
    assert_eq!(id, other.workspace().0);
    assert_eq!(other.workspace_name()?, "Studio");
    assert!(other.history(other.channels()?[0].id, None, 50)?.is_empty());
    assert!(other.projects()?.is_empty());
    other.create_project("Engine")?;
    assert_ne!(
        original.projects()?[0].root_dir,
        other.projects()?[0].root_dir
    );
    assert_eq!(original.history(channel, None, 50)?.len(), 1);
    assert_eq!(storage::discover(root.path())?.len(), 2);
    fs::write(root.path().join(storage::LAST), id.to_string())?;
    assert_eq!(storage::discover(root.path())?[0].1, Some(id));
    fs::write(root.path().join(storage::LAST), Uuid::new_v4().to_string())?;
    assert_eq!(storage::discover(root.path())?[0].1, None);
    assert!(storage::create(root.path(), "  ", "Mira").is_err());
    assert!(storage::prepare_join(root.path(), id).is_err());
    Ok(())
}

#[test]
fn pending_and_unrecognized_devices_are_excluded() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = TestApp::new();
    let executor = app.background_executor().clone();
    let target = Uuid::new_v4();
    let pending = storage::prepare_join(root.path(), target)?;
    assert_eq!(storage::prepare_join(root.path(), target)?, pending);
    assert!(storage::load(&pending, Some(target), executor.clone())?.is_none());
    let (dir, id) = storage::create(root.path(), "Lab", "Uma")?;
    fs::rename(dir.join("identity.pk8"), dir.join("original.key"))?;
    Identity::load(&dir.join("identity.pk8"))?;
    assert!(storage::load(&dir, Some(id), executor)?.is_none());
    Ok(())
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Missing {selector}"));
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    let position = bounds.center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn directory_and_sidebar_share_the_profile_without_overlapping_actions(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (folder, id) = storage::create(dir.path(), "Atria Sense", "Kemal").unwrap();
    let data = storage::load(&folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    window.run_until_parked();
    click(window, "nav-users");
    for width in [860., 1440.] {
        window.simulate_resize(size(px(width), px(640.)));
        window.run_until_parked();
        let profile = window.debug_bounds("switch-workspace").unwrap();
        let settings = window.debug_bounds("open-settings").unwrap();
        assert!(profile.right() < settings.left());
        assert_eq!(profile.center().y, settings.center().y);
        let member = window.debug_bounds("member-row-0").unwrap();
        let device = window.debug_bounds("device-row-0").unwrap();
        let link = window.debug_bounds("link-new-device").unwrap();
        assert_eq!(member.size, device.size);
        assert_eq!(member.left(), device.left());
        assert!(member.size.width <= px(800.) && member.size.width > px(500.));
        assert!(member.bottom() < link.top() && link.bottom() < device.top());
        assert_eq!(link.right(), device.right());
        assert!(device.right() < px(width));
    }
    click(window, "edit-own-name");
    assert!(window.read(|cx| view.read(cx).users_ui.editing_name.is_some()));
    window.simulate_keystrokes("escape");
    assert!(window.read(|cx| view.read(cx).users_ui.editing_name.is_none()));
    click(window, "open-settings");
    assert!(window.read(|cx| view.read(cx).screen == Screen::Settings));
    click(window, "switch-workspace");
    assert!(window.debug_bounds("workspace-card-0").is_some());
}

#[gpui::test]
fn profile_opens_gallery_and_cards_restore_their_own_draft(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();

    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let mut loaded = Vec::new();
    for name in ["Workshop", "Studio"] {
        let (folder, _) = storage::create(dir.path(), name, "Dana").unwrap();
        let db = Chat::open(folder.join(DATABASE)).unwrap();
        loaded.push(Loaded::read(db, None, async_channel::bounded(1).1).unwrap());
    }
    let mut host = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let entity = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            for data in loaded {
                host.load(data, window, cx);
            }
            host.active = Some(0);
            let first = host.sessions[0].view.read(cx).input.clone();
            first.update(cx, |input, cx| input.set_value("unsent", window, cx));
            host
        });
        host = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    let host = host.unwrap();
    window.simulate_resize(size(px(860.), px(560.)));
    window.run_until_parked();
    let profile = window.debug_bounds("switch-workspace").unwrap();
    let avatar = point(profile.left() + px(20.), profile.center().y);
    window.simulate_mouse_move(avatar, None, Modifiers::default());
    window.simulate_click(avatar, Modifiers::default());
    window.run_until_parked();
    assert!(window.read(|cx| host.read(cx).gallery));
    let first = window.debug_bounds("workspace-card-0").unwrap();
    let second = window.debug_bounds("workspace-card-1").unwrap();
    assert_eq!(first.top(), second.top());
    assert!(first.right() < second.left() && second.right() < px(860.));
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(!window.read(|cx| host.read(cx).gallery));
    click(window, "switch-workspace");
    click(window, "workspace-card-1");
    window.read(|cx| {
        let host = host.read(cx);
        assert_eq!(host.active, Some(1));
        let view = host.current().unwrap().view.read(cx);
        assert_eq!(view.sync.workspace_name, "Studio");
        assert!(view.input.read(cx).value().is_empty());
    });
    window.run_until_parked();
    assert_eq!(
        fs::read_to_string(dir.path().join(storage::LAST)).unwrap(),
        window.read(|cx| host.read(cx).sessions[1].id.to_string())
    );
    click(window, "switch-workspace");
    click(window, "workspace-card-0");
    window.read(|cx| {
        let host = host.read(cx);
        assert_eq!(host.active, Some(0));
        let view = host.current().unwrap().view.read(cx);
        assert_eq!(view.input.read(cx).value().as_ref(), "unsent");
    });
    click(window, "switch-workspace");
    click(window, "gallery-join");
    assert!(window.read(|cx| host.read(cx).join.is_some()));
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(window.read(|cx| host.read(cx).join.is_none()));
    click(window, "gallery-create");
    window.simulate_input("Archive");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read(|cx| {
        let host = host.read(cx);
        assert_eq!(host.active, Some(2), "{:?}", host.error);
        assert_eq!(
            host.current().unwrap().view.read(cx).sync.workspace_name,
            "Archive"
        );
    });
    window.simulate_resize(size(px(1200.), px(700.)));
    window.run_until_parked();
    click(window, "switch-workspace");
    let first = window.debug_bounds("workspace-card-0").unwrap();
    let third = window.debug_bounds("workspace-card-2").unwrap();
    assert_eq!(first.top(), third.top());
    assert!(first.right() < third.left() && third.right() < px(1200.));
}

#[gpui::test]
fn wide_csv_table_scrolls_sideways_in_the_inspector(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (folder, id) = storage::create(dir.path(), "Atria Sense", "Kemal").unwrap();
    let data = storage::load(&folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    window.simulate_resize(size(px(860.), px(640.)));
    // Twelve columns at the 88 px floor are far wider than the panel.
    let header = (0..12)
        .map(|i| format!("col{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let csv = format!(
        "{header}\n{}",
        (0..12).map(|_| "value").collect::<Vec<_>>().join(",")
    );
    let (_, table) = crate::inspector::parse("bench.csv", csv.as_bytes()).unwrap();
    window.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.screen = Screen::Chat;
            let scroll = gpui::ScrollHandle::new();
            let scrollbar = cx.new(|_| {
                crate::chat::ScrollbarView::with_axis(
                    scroll.clone(),
                    "inspector-scrollbar",
                    gpui_component::scroll::ScrollbarAxis::Both,
                )
            });
            v.inspector = Some(crate::inspector::Inspector {
                name: "bench.csv".into(),
                format: "CSV",
                state: crate::inspector::State::Ready(table),
                scroll,
                scrollbar,
            });
            cx.notify();
        });
    });
    window.run_until_parked();
    let range = window.read(|cx| {
        view.read(cx)
            .inspector
            .as_ref()
            .unwrap()
            .scroll
            .max_offset()
            .x
    });
    assert!(
        range > px(300.),
        "wide table must overflow sideways, range={range:?}"
    );
    // Markdown takes the same panel, whatever the document contains.
    let source = "# Title\n\n- [x] done\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
        ![logo](https://example.com/a.png) [link](https://example.com)\n\n```rust\nfn main() {}\n```\n"
        .repeat(40);
    let (format, data) = crate::inspector::parse("README.md", source.as_bytes()).unwrap();
    window.update(|_, cx| {
        view.update(cx, |v, cx| {
            let inspector = v.inspector.as_mut().unwrap();
            inspector.name = "README.md".into();
            inspector.format = format;
            inspector.state = crate::inspector::State::Ready(data);
            cx.notify();
        });
    });
    window.run_until_parked();
}

/// Renders one agent reply and returns how far its history overflows.
fn agent_reply_overflow(app: &mut TestAppContext, reply: &str) -> Pixels {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (folder, id) = storage::create(dir.path(), "Atria Sense", "Kemal").unwrap();
    let history = serde_json::json!({ "workspace": [{ "kind": "Agent", "body": reply }] });
    fs::write(dir.path().join(format!("agent-history-{id}.json")), history.to_string()).unwrap();
    let data = storage::load(&folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    window.simulate_resize(size(px(1000.), px(640.)));
    window.update(|window, cx| view.update(cx, |v, cx| v.open_agent_chat(window, cx)));
    window.run_until_parked();
    window.read(|cx| {
        let scroll = &view.read(cx).agent_chat.scroll;
        assert!(scroll.bounds_for_item(0).unwrap().size.height > px(0.));
        scroll.max_offset().y
    })
}

#[gpui::test]
fn agent_replies_render_as_markdown(app: &mut TestAppContext) {
    // As plain text the address alone would fill many screens.
    let link = format!("[docs](https://example.com/{})", "path/".repeat(2_000));
    assert_eq!(agent_reply_overflow(app, &link), px(0.));
}

#[gpui::test]
fn long_agent_replies_take_their_full_height(app: &mut TestAppContext) {
    let reply = "## Step\n\n- **one**\n- `two`\n\n".repeat(40);
    assert!(agent_reply_overflow(app, &reply) > px(1000.));
}

#[gpui::test]
fn last_chat_message_clears_the_composer(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (folder, id) = storage::create(dir.path(), "Atria Sense", "Kemal").unwrap();
    let mut db = Chat::open(folder.join(DATABASE)).unwrap();
    let channel = db.channels().unwrap()[0].id;
    for _ in 0..40 {
        db.send(channel, "dağ", None, &[]).unwrap();
    }
    drop(db);
    let data = storage::load(&folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    window.simulate_resize(size(px(900.), px(640.)));
    // The first frame learns the scroll range, the next one scrolls to it.
    for _ in 0..3 {
        window.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.screen = Screen::Chat;
                cx.notify();
            })
        });
        window.run_until_parked();
    }
    let gap = window.read(|cx| {
        let scroll = &view.read(cx).scroll;
        assert!(scroll.max_offset().y > px(100.));
        let last = scroll.bounds_for_item(scroll.children_count() - 1).unwrap();
        scroll.bounds().bottom() - last.bottom() - scroll.offset().y
    });
    assert!(gap >= px(11.), "last message is cut off, gap={gap:?}");
}

#[gpui::test]
fn toasts_keep_clear_of_the_toolbar_and_the_window_edge(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let mut toasts = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| test_host(dir.path(), cx));
        toasts = Some(host.read(cx).toasts.clone());
        Root::new(host, window, cx)
    });
    let (width, height) = MIN_WINDOW;
    window.simulate_resize(size(px(width), px(height)));
    window.update(|_, cx| {
        toasts.unwrap().update(cx, |toasts, cx| {
            for i in 0..4 {
                toasts.show(&format!("Kemal {i}"), &"a long message ".repeat(20), cx);
            }
        })
    });
    window.run_until_parked();
    let bounds = window.debug_bounds("toasts").unwrap();
    let inset = panes::TRAY_INSET + 20.;
    assert_eq!(bounds.top(), px(design::metric::TOOLBAR + inset));
    assert_eq!(bounds.right(), px(width - inset));
    assert!(bounds.left() > px(inset));
    assert!(bounds.bottom() < px(height), "{bounds:?}");
}

#[gpui::test]
fn a_file_left_open_does_not_keep_you_in_its_project(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (folder, id) = storage::create(dir.path(), "Atria Sense", "Kemal").unwrap();
    let mut db = Chat::open(folder.join(DATABASE)).unwrap();
    db.create_project("Alpha").unwrap();
    db.create_project("Beta").unwrap();
    let find = |db: &Chat, name: &str| {
        let projects = db.projects().unwrap();
        projects.iter().find(|p| p.name == name).unwrap().id
    };
    let (alpha, beta) = (find(&db, "Alpha"), find(&db, "Beta"));
    drop(db);
    let data = storage::load(&folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    // The project announced to peers, and the ones whose card shows the local user.
    let mut go = |act: &dyn Fn(&mut View, &mut Window, &mut Context<View>)| {
        window.update(|window, cx| view.update(cx, |v, cx| act(v, window, cx)));
        window.run_until_parked();
        window.read(|cx| {
            let v = view.read(cx);
            let shown = v
                .sync
                .projects
                .iter()
                .filter(|p| v.project_members(p).iter().any(|m| m.active))
                .map(|p| p.name.clone())
                .collect::<Vec<_>>();
            let announced = v.changes.local_activity();
            assert_eq!(shown, Vec::from_iter(announced.project.clone()));
            assert_eq!(announced.open_file.is_some(), v.editor.is_some());
            (announced.project, v.editor.is_some())
        })
    };
    let alpha_open = (Some("Alpha".to_owned()), true);
    assert_eq!(go(&|v, w, cx| v.select_board_project(alpha, w, cx)).0, alpha_open.0);
    let open = |v: &mut View, w: &mut Window, cx: &mut Context<View>| {
        v.open_text(alpha, "main.rs", "fn main() {}", w, cx)
    };
    assert_eq!(go(&open), alpha_open);
    // The editor stays open behind each of these.
    let beta_shown = (Some("Beta".to_owned()), true);
    assert_eq!(go(&|v, w, cx| v.select_board_project(beta, w, cx)), beta_shown);
    assert_eq!(go(&|v, w, cx| v.run(Command::ShowUsers, w, cx)), (None, true));
    assert_eq!(go(&open), alpha_open);
    assert_eq!(go(&|v, _, cx| v.close_project_pane(cx)), (None, true));
}

#[gpui::test]
fn renaming_a_file_moves_it_on_disk_and_in_the_editor(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (folder, id) = storage::create(dir.path(), "Atria Sense", "Kemal").unwrap();
    let root = dir.path().join("alpha");
    fs::create_dir_all(root.join("docs")).unwrap();
    let mut db = Chat::open(folder.join(DATABASE)).unwrap();
    db.create_project("Alpha").unwrap();
    let project = db.projects().unwrap()[0].id;
    db.set_project_dir(project, Some(root.to_str().unwrap())).unwrap();
    for (path, text) in [("docs/a.md", "first"), ("docs/taken.md", "second")] {
        fs::write(root.join(path), text).unwrap();
        let (hash, size, modified) = duplex_files::hash_file(&root.join(path)).unwrap();
        db.record_local_file(project, path, hash, size, modified, false).unwrap();
    }
    drop(db);
    let data = storage::load(&folder, Some(id), app.background_executor.clone())
        .unwrap()
        .unwrap();
    let mut view = None;
    let (_, window) = app.add_window_view(|window, cx| {
        let host = cx.new(|cx| {
            let mut host = test_host(dir.path(), cx);
            let index = host.load(data, window, cx);
            host.active = Some(index);
            view = Some(host.sessions[index].view.clone());
            host
        });
        Root::new(host, window, cx)
    });
    let view = view.unwrap();
    let mut go = |act: &dyn Fn(&mut View, &mut Window, &mut Context<View>)| {
        window.update(|window, cx| view.update(cx, |v, cx| act(v, window, cx)));
        window.run_until_parked();
        window.read(|cx| {
            let v = view.read(cx);
            let files = v.sync.files[&project].iter().filter(|f| !f.deleted);
            let files = files.map(|f| (f.path.clone(), f.cached)).collect::<Vec<_>>();
            (files, v.editor.as_ref().map(|e| e.path.clone()), v.error.clone())
        })
    };
    let rename = |name: &'static str| {
        move |v: &mut View, w: &mut Window, cx: &mut Context<View>| {
            v.error = None;
            v.select_board_project(project, w, cx);
            let open = v.editor.as_ref().unwrap().path.clone();
            v.begin_edit_file(project, open, w, cx);
            let input = v.board_ui.editing_file.as_ref().unwrap().2.clone();
            input.update(cx, |input, cx| input.set_value(name, w, cx));
            v.commit_edit_file(w, cx);
        }
    };
    go(&|v, w, cx| {
        v.worker.update(cx, |worker, _| worker.watching.ignore());
        v.open_text(project, "docs/a.md", "first", w, cx)
    });

    // Neither of these may touch anything.
    for name in ["taken.md", "../b.md", ".duplex-tmp-b.md", " "] {
        let (files, open, error) = go(&rename(name));
        assert_eq!(files[0].0, "docs/a.md", "{name}");
        assert_eq!(open.as_deref(), Some("docs/a.md"));
        assert_eq!(error.is_some(), name != " ", "{name}");
        assert_eq!(fs::read_to_string(root.join("docs/a.md")).unwrap(), "first");
        assert_eq!(fs::read_to_string(root.join("docs/taken.md")).unwrap(), "second");
    }

    let expected = |name: &str| {
        let mut files = vec![(format!("docs/{name}"), true), ("docs/taken.md".into(), true)];
        files.sort();
        (files, Some(format!("docs/{name}")), None)
    };
    assert_eq!(go(&rename("b.md")), expected("b.md"));
    assert!(!root.join("docs/a.md").exists());
    assert_eq!(fs::read_to_string(root.join("docs/b.md")).unwrap(), "first");
    // Only the casing changes, which is the same file on some systems.
    assert_eq!(go(&rename("B.md")), expected("B.md"));

    // The watcher reports the same renames later, which is no news to anyone.
    let mut db = Chat::open(folder.join(DATABASE)).unwrap();
    let observed = duplex_files::Observed {
        renamed: vec![("docs/b.md".into(), "docs/B.md".into())],
        ..Default::default()
    };
    assert_eq!(db.record_observed(project, &observed).unwrap().published, 0);
}

#[gpui::test]
fn dialogs_open_in_place_without_sliding_in(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, window) = pin_tests::open(app, dir.path(), |_| {});
    // Tests reduce motion, which would hide an entrance.
    window.update(|_, cx| cx.set_reduce_motion(false));
    click(window, "add-channel");
    let opened = window.debug_bounds("dialog-0").unwrap();
    window.executor().advance_clock(std::time::Duration::from_secs(1));
    window.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    assert_eq!(window.debug_bounds("dialog-0").unwrap(), opened);
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(window.debug_bounds("dialog-0").is_none());
}

#[gpui::test]
fn a_toast_opens_what_it_is_about_but_its_dismiss_button_does_not(app: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        gpui_component::init(cx);
        design::apply_theme(None, dir.path(), None, None, cx);
    });
    let (toasts, window) = app.add_window_view(|_, _| notifications::ToastCenter::new());
    let opened = std::rc::Rc::new(std::cell::Cell::new(0));
    for (from_right, times) in [(26., 0), (120., 1)] {
        let count = opened.clone();
        toasts.update(window, |toasts, cx| {
            toasts.show_link(std::rc::Rc::new(move |_, _| count.set(count.get() + 1)), cx)
        });
        window.run_until_parked();
        let card = window.debug_bounds("toasts").unwrap();
        let at = point(card.right() - px(from_right), card.top() + px(24.));
        window.simulate_mouse_move(at, None, Modifiers::default());
        window.simulate_click(at, Modifiers::default());
        window.run_until_parked();
        assert_eq!(opened.get(), times);
        // Both ways put it away.
        assert!(window.debug_bounds("toasts").is_none());
    }
}

#[gpui::test]
fn every_settings_tab_can_be_shown(app: &mut TestAppContext) {
    use crate::settings::SettingsCategory::*;
    let dir = tempfile::tempdir().unwrap();
    let (view, window) = super::pin_tests::open(app, dir.path(), |_| {});
    click(window, "open-settings");
    // Set directly: a click on Voice would open the microphone.
    for (category, card) in [
        (Appearance, "settings Appearance"),
        (Notifications, "settings Notifications"),
        (Voice, "settings Voice"),
        (Connections, "settings Connections"),
        (General, "settings General"),
    ] {
        window.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.settings.as_mut().unwrap().category = category;
                cx.notify();
            })
        });
        window.run_until_parked();
        assert!(window.debug_bounds(card).is_some(), "no {card}");
    }
}
