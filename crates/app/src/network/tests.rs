use super::*;
use duplex_chat::Chat;
use duplex_core::Uuid;

#[test]
fn authenticated_loopback() -> Result<()> {
    let app = gpui_platform::application();
    let executor = app.background_executor();
    let rt = Arc::new(GpuiRuntime(executor.clone()));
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
    let server = Node::bind(local, b, vec![pa], dir.join("b.db"), rt.clone(), move |u| {
        if u == duplex_sync::Update::Chat {
            bt.try_send(()).unwrap()
        }
    })?;
    let addr = server.address()?;
    let listen = executor.spawn(server.clone().listen());
    let client = Node::bind(local, a, vec![pb], dir.join("a.db"), rt.clone(), move |u| {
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
        vec![pb],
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
    let client = Node::bind(local, a, vec![pb], dir.join("a.db"), rt.clone(), |_| {})?;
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
    let bad = Node::bind(local, outsider, vec![pb], dir.join("c.db"), rt, |_| {})?;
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
