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
    let (bt, br) = async_channel::unbounded();
    let mut left = Chat::open(dir.join("a.db"))?;
    let mut right = Chat::open(dir.join("b.db"))?;
    let ca = left.channels()?[0].id;
    let cb = right.channels()?[0].id;
    let first = left.send(ca, "before connect", None, &[])?;
    let server = Node::bind(
        local,
        b,
        vec![pa],
        dir.join("b.db"),
        rt.clone(),
        move || bt.try_send(()).unwrap(),
    )?;
    let addr = server.address()?;
    let listen = executor.spawn(server.clone().listen());
    let client = Node::bind(
        local,
        a,
        vec![pb],
        dir.join("a.db"),
        rt.clone(),
        move || at.try_send(()).unwrap(),
    )?;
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
    assert!(right.edit(first, "spoof").is_err());
    right.send(cb, "reply", Some(first), &[])?;
    server.changes().wake();
    wait(&ar);
    assert_eq!(left.history(ca, None, 10)?[0].reply, Some(first));
    left.edit(first, "after connect")?;
    client.changes().wake();
    wait(&br);
    assert_eq!(right.history(cb, None, 10)?[1].body, "after connect");
    client.close();
    let _ = app.foreground_executor().block_on(task);
    left.delete(first)?;
    let a = Identity::load(&dir.join("a.key"))?;
    let client = Node::bind(local, a, vec![pb], dir.join("a.db"), rt.clone(), || {})?;
    let reconnect = connect(client.clone());
    wait(&br);
    let rows = right.history(cb, None, 10)?;
    assert_eq!(rows.len(), 2);
    assert!(rows[1].deleted.is_some());
    let outsider = Identity::load(&dir.join("c.key"))?;
    let bad = Node::bind(local, outsider, vec![pb], dir.join("c.db"), rt, || {})?;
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
