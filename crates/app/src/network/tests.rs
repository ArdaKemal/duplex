use super::*;
use duplex_chat::Chat;
use duplex_core::Uuid;
use std::time::Duration;

#[test]
fn authenticated_loopback() -> Result<()> {
    let _platform = crate::GPUI_TEST_LOCK.lock().unwrap();
    let app = gpui_platform::application();
    let executor = app.background_executor();
    let (_lifetime, stop) = async_channel::bounded(1);
    let rt = Arc::new(GpuiRuntime(executor.clone(), stop));
    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    fs::create_dir(&dir)?;
    let a = Identity::load(&dir.join("a.key"))?;
    let b = Identity::load(&dir.join("b.key"))?;
    let pa = a.fingerprint();
    let pb = b.fingerprint();
    assert_eq!(pa, Identity::load(&dir.join("a.key"))?.fingerprint());
    let local = "127.0.0.1:0".parse()?;
    let (at, ar) = async_channel::unbounded();
    let restored = at.clone();
    let (bt, br) = async_channel::unbounded();
    let mut left = Chat::open(dir.join("a.db"))?;
    let mut right = Chat::open(dir.join("b.db"))?;
    let mut ledger = duplex_governance::Ledger::create_genesis(
        a.signer(),
        Uuid::new_v4(),
        "Team",
        "Alice",
        "Desktop",
    )?;
    ledger.append(
        a.signer(),
        duplex_governance::Action::PublishInvite {
            invite_id: [0; 16],
            code_hash: [0; 32],
            expires_at: None,
            max_uses: None,
        },
    )?;
    ledger.append(
        a.signer(),
        duplex_governance::Action::AcceptMember {
            member: b.public_key(),
            display_name: "Bob".into(),
            device_name: "Desktop".into(),
            invite_id: [0; 16],
        },
    )?;
    left.adopt_workspace(&ledger, "")?;
    right.adopt_workspace(&ledger, "")?;
    let ca = left.channels()?[0].id;
    let cb = right.channels()?[0].id;
    let data: Vec<u8> = (0..4_000_000).map(|i| (i % 251) as u8).collect();
    let source = dir.join("sample.bin");
    fs::write(&source, &data)?;
    let (hash, size) = left.files.import(&source)?;
    fs::write(&source, b"changed since sharing")?;
    let first = left.send(
        ca,
        "before connect",
        None,
        &[duplex_chat::Attachment {
            name: "sample.bin".into(),
            size,
            hash,
        }],
    )?;
    let server = Node::bind(local, b, dir.join("b.db"), rt.clone(), move |u| {
        if u == duplex_sync::Update::Chat {
            bt.try_send(()).unwrap()
        }
    })?;
    let addr = server.address()?;
    let listen = executor.spawn(server.clone().listen());
    let client = Node::bind(local, a, dir.join("a.db"), rt.clone(), move |u| {
        if u == duplex_sync::Update::Chat {
            at.try_send(()).unwrap()
        }
    })?;
    let connect = |client: Arc<Node>| {
        executor.spawn(async move {
            let r = client.connect(addr, pb).await;
            eprintln!("Connection ended {r:?}");
            r
        })
    };
    let wait = |rx: &async_channel::Receiver<()>| {
        app.foreground_executor()
            .block_with_timeout(Duration::from_secs(8), rx.recv())
            .unwrap_or_else(|_| panic!("Timed out waiting for synchronization"))
            .unwrap()
    };
    let task = connect(client.clone());
    wait(&br);
    assert_eq!(right.history(cb, None, 10)?[0].id, first);
    let remote = right.history(cb, None, 10)?.remove(0);
    assert_eq!(remote.attachments[0].hash, hash);
    assert!(!right.files.contains(hash, size));
    let files = server.changes();
    assert!(files.online(remote.author));
    app.foreground_executor().block_on(files.probe_sources(&[hash]));
    assert!(files.available(remote.author, hash));
    assert!(!right.files.contains(hash, size), "Availability must not transfer contents");
    let (signal, events) = async_channel::unbounded();
    let store = right.files.clone();
    let source_node = client.clone();
    let transfers = files.clone();
    let download = executor.spawn(async move {
        let mut stopped = false;
        transfers
            .fetch_with_progress(&store, remote.author, hash, size, |p| match p {
                duplex_sync::Progress::Bytes(_) if !stopped => {
                    stopped = true;
                    source_node.close();
                }
                duplex_sync::Progress::Started(n) => {
                    signal.try_send(n).unwrap();
                }
                _ => {}
            })
            .await
    });
    let start = || {
        app.foreground_executor()
            .block_with_timeout(Duration::from_secs(8), events.recv())
            .unwrap_or_else(|_| panic!("No download request"))
            .unwrap()
    };
    assert_eq!(start(), 0);
    let _ = app.foreground_executor().block_on(task);
    let client = Node::bind(
        local,
        Identity::load(&dir.join("a.key"))?,
        dir.join("a.db"),
        rt.clone(),
        move |u| {
            if u == duplex_sync::Update::Chat {
                restored.try_send(()).unwrap()
            }
        },
    )?;
    let task = connect(client.clone());
    let offset = start();
    assert!(offset > 0 && offset < size);
    app.foreground_executor()
        .block_with_timeout(Duration::from_secs(8), download)
        .unwrap_or_else(|_| panic!("Transfer stalled"))?;
    let dest = dir.join("saved.bin");
    right.files.save(hash, size, &dest)?;
    assert_eq!(fs::read(dest)?, data);
    let image_bytes = b"\x89PNG\r\n\x1a\nimage-data";
    let (img_hash, img_size) = left.images(ca).import_reader(image_bytes.as_slice())?;
    left.send_message(
        ca,
        "",
        None,
        &[],
        &[duplex_chat::ChatImage {
            format: "png".into(),
            size: img_size,
            hash: *img_hash.as_bytes(),
        }],
    )?;
    client.changes().wake();
    wait(&br);
    assert!(!right.images(cb).contains(img_hash, img_size));
    app.foreground_executor()
        .block_with_timeout(
            Duration::from_secs(8),
            files.fetch(&right.images(cb), remote.author, img_hash, img_size),
        )
        .unwrap_or_else(|_| panic!("Image fetch timed out"))?;
    assert_eq!(fs::read(right.images(cb).path(img_hash))?, image_bytes);
    // A fresh cache on the left can retrieve either digest from the right
    // even with no connection at all to the nominated original sender.
    let replica = client.changes();
    let offline = duplex_core::PeerId::generate();
    assert!(!replica.available(offline, hash));
    app.foreground_executor().block_on(replica.probe_sources(&[hash, img_hash]));
    assert!(replica.available(offline, hash));
    assert!(replica.available(offline, img_hash));
    let extra = duplex_files::Store::new(dir.join("extra-cache"));
    app.foreground_executor().block_on(replica.fetch_available(&extra, offline, hash, size))?;
    assert_eq!(fs::read(extra.path(hash))?, data);
    app.foreground_executor().block_on(replica.fetch_available(&extra, offline, img_hash, img_size))?;
    assert_eq!(fs::read(extra.path(img_hash))?, image_bytes);
    app.foreground_executor()
        .block_on(client.changes().set_typing(ca, true));
    let mut saw_typing = false;
    for _ in 0..50 {
        if files.typing(ca).contains(&remote.author) {
            saw_typing = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_typing);
    app.foreground_executor()
        .block_on(client.changes().set_typing(ca, false));
    let mut cleared = false;
    for _ in 0..50 {
        if files.typing(ca).is_empty() {
            cleared = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cleared);

    // Project workspace name, badge, metadata immediate sync, lazy content fetch,
    // working-on presence counts, and live editor sync vs unopened lazy sync.
    let proj_dir = dir.join("proj_a");
    fs::create_dir(&proj_dir)?;
    let initial_src = "fn hello() {\n    println!(\"v1\");\n}\n";
    fs::write(proj_dir.join("main.rs"), initial_src)?;
    left.set_workspace_name("Acme Corp")?;
    left.create_project_with_badge("Renderer", "Core")?;
    let proj_left = left.project_by_name("Renderer")?.unwrap();
    left.set_project_dir(proj_left.id, Some(&proj_dir.to_string_lossy()))?;
    let scanned = duplex_files::scan_directory(&proj_dir, &duplex_files::IgnoreRules::default())?;
    assert_eq!(left.sync_local_scan(proj_left.id, &scanned)?, 1);
    client.changes().wake();
    // Wait until right receives the workspace rename, project, badge, and file metadata
    let mut synced_meta = false;
    for _ in 0..80 {
        if right.workspace_name()? == "Acme Corp"
            && let Some(p) = right.project_by_name("Renderer")?
            && p.badge == "Core"
            && right.project_files(p.id)?.len() == 1
        {
            synced_meta = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(synced_meta, "Project metadata and badge did not sync");
    while br.try_recv().is_ok() {}
    let proj_right = right.project_by_name("Renderer")?.unwrap();
    let pfiles = right.project_files(proj_right.id)?;
    assert_eq!(pfiles[0].path, "main.rs");
    assert!(!pfiles[0].cached, "Project file content must stay lazy until requested");

    // Fetch project file lazily on demand over QUIC directly from peer's linked project directory
    app.foreground_executor()
        .block_with_timeout(
            Duration::from_secs(8),
            files.fetch(&right.files, remote.author, pfiles[0].hash, pfiles[0].size),
        )
        .unwrap_or_else(|_| panic!("Project file lazy fetch timed out"))?;
    assert_eq!(fs::read_to_string(right.files.path(pfiles[0].hash))?, initial_src);

    // A renamed folder is renamed on the other side as well, without fetching anything again.
    let right_dir = std::path::PathBuf::from(proj_right.root_dir.unwrap());
    duplex_files::apply_atomic_bytes(
        &right_dir,
        "main.rs",
        initial_src.as_bytes(),
        pfiles[0].hash,
        None,
        false,
    )?;
    right.mark_file_synced(proj_right.id, "main.rs", pfiles[0].hash)?;
    fs::create_dir(proj_dir.join("src"))?;
    fs::rename(proj_dir.join("main.rs"), proj_dir.join("src/lib.rs"))?;
    let scanned = duplex_files::scan_directory(&proj_dir, &duplex_files::IgnoreRules::default())?;
    assert_eq!(left.sync_local_scan(proj_left.id, &scanned)?, 1);
    client.changes().wake();
    let mut renamed = false;
    for _ in 0..80 {
        renamed = right.project_files(proj_right.id)?.iter().any(|f| {
            f.path == "src/lib.rs" && f.cached
        });
        if renamed {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(renamed, "The rename did not arrive");
    assert!(!right_dir.join("main.rs").exists());
    assert_eq!(fs::read_to_string(right_dir.join("src/lib.rs"))?, initial_src);
    while br.try_recv().is_ok() {}

    // Presence: left works on Renderer (no file open yet) -> right sees 1 peer working on Renderer
    app.foreground_executor().block_on(client.changes().set_activity(
        duplex_sync::PeerActivity {
            project: Some("Renderer".into()),
            open_file: None,
        },
    ));
    let mut saw_working = false;
    for _ in 0..50 {
        if files.project_peers("Renderer").contains(&remote.author) {
            saw_working = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_working, "Peer working-on project presence not received");

    // Live editor sync check:
    // 1. Right does NOT have main.rs open -> live edit is NOT sent to right (stays lazy)
    let edited_src = "fn hello() {\n    println!(\"live v2\");\n}\n";
    let mut live_doc = duplex_sync::LiveDocument::new(initial_src)?;
    let change = live_doc.edit(&[duplex_sync::Replacement {
        range: 0..initial_src.len(),
        insert: edited_src.to_owned(),
    }])?;
    let live_edit = live_doc.frame(
        "Renderer",
        "main.rs",
        change,
        duplex_sync::Selection { anchor: 0, head: 0 },
    );
    assert_eq!(
        app.foreground_executor()
            .block_on(client.changes().send_live_edit(&live_edit)),
        0,
        "Unopened peer must not receive live edits"
    );
    assert!(files.drain_live_edits().is_empty());

    // 2. Right opens main.rs -> live edit IS sent and applied in real time!
    app.foreground_executor().block_on(files.set_activity(
        duplex_sync::PeerActivity {
            project: Some("Renderer".into()),
            open_file: Some(("Renderer".into(), "main.rs".into())),
        },
    ));
    let mut saw_open = false;
    for _ in 0..50 {
        if !client.changes().file_peers("Renderer", "main.rs").is_empty() {
            saw_open = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_open, "Open-file presence not received");
    assert_eq!(
        app.foreground_executor()
            .block_on(client.changes().send_live_edit(&live_edit)),
        1,
        "Peer with file open must receive live edit"
    );
    let mut received_live = Vec::new();
    for _ in 0..50 {
        received_live = files.drain_live_edits();
        if !received_live.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(received_live.len(), 1);
    assert_eq!(received_live[0].edit, live_edit);

    let mut live_a = duplex_sync::LiveDocument::new(initial_src)?;
    let mut live_b = duplex_sync::LiveDocument::new(initial_src)?;
    let change = live_a.edit(&[duplex_sync::Replacement { range: 0..0, insert: "// café\n".into() }])?;
    let position = duplex_sync::Selection { anchor: 3, head: 8 };
    let update = live_a.frame("Renderer", "main.rs", change, position);
    assert_eq!(app.foreground_executor().block_on(replica.send_live_edit(&update)), 1);
    let read_edit = || {
        for _ in 0..100 {
            if let Some(incoming) = files.drain_live_edits().pop() {
                assert_eq!(incoming.peer, remote.author);
                return incoming.edit;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Missing collaboration message")
    };
    let change = live_b.receive(&read_edit())?;
    assert_eq!(live_b.value(), live_a.value());
    assert_eq!(live_b.resolve(&change.cursor.unwrap()), Some(position));
    let moved = duplex_sync::Selection { anchor: 9, head: 9 };
    let cursor = live_a.frame("Renderer", "main.rs", duplex_sync::Operation::Cursor, moved);
    assert!(app.foreground_executor().block_on(replica.send_live_edit_to(replica.online_peers()[0], &cursor)));
    let cursor = live_b.receive(&read_edit())?;
    assert!(cursor.edits.is_empty());
    assert_eq!(live_b.resolve(&cursor.cursor.unwrap()), Some(moved));
    let other = live_a.frame("Renderer", "unopened", duplex_sync::Operation::Cursor, moved);
    assert!(!app.foreground_executor().block_on(replica.send_live_edit_to(replica.online_peers()[0], &other)));

    assert!(right.edit(first, "spoof").is_err());
    right.send(cb, "reply", Some(first), &[])?;
    server.changes().wake();
    wait(&ar);
    assert_eq!(left.history(ca, None, 10)?[0].reply, Some(first));
    left.edit(first, "after connect")?;
    client.changes().wake();
    wait(&br);
    assert_eq!(right.history(cb, None, 10)?[2].body, "after connect");
    client.close();
    let _ = app.foreground_executor().block_on(task);
    app.foreground_executor()
        .block_on(duplex_sync::Changes::default().fetch(&right.files, remote.author, hash, size))?;
    left.delete(first)?;
    let a = Identity::load(&dir.join("a.key"))?;
    let client = Node::bind(local, a, dir.join("a.db"), rt.clone(), |_| {})?;
    let reconnect = connect(client.clone());
    wait(&br);
    let rows = right.history(cb, None, 10)?;
    assert_eq!(rows.len(), 3);
    assert!(rows[2].deleted.is_some());
    let fresh = duplex_files::Store::new(dir.join("empty"));
    assert!(
        app.foreground_executor()
            .block_with_timeout(
                Duration::from_secs(5),
                files.fetch(&fresh, remote.author, hash, size)
            )
            .ok()
            .is_some_and(|r| r.is_err())
    );
    let outsider = Identity::load(&dir.join("c.key"))?;
    let bad = Node::bind(local, outsider, dir.join("c.db"), rt, |_| {})?;
    assert!(
        app.foreground_executor()
            .block_with_timeout(Duration::from_secs(5), bad.connect(addr, pb))
            .ok()
            .is_some_and(|r| r.is_err())
    );
    client.close();
    server.close();
    let _ = app.foreground_executor().block_on(reconnect);
    app.foreground_executor().block_on(listen);
    drop((left, right));
    let _ = fs::remove_dir_all(dir);
    Ok(())
}
