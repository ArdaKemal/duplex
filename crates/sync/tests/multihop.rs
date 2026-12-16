use anyhow::Result;
use duplex_chat::Chat;
use duplex_core::Uuid;
use duplex_governance::{Action, Approval, Ledger};
use duplex_sync::{Identity, Node, Runtime, wrap_socket};
use std::{fs, sync::Arc, time::Duration};
mod common;
use common::{ThreadRuntime, wait_until};

#[test]
fn signed_metadata_survives_an_offline_author_and_an_indirect_edit() -> Result<()> {
    let root = std::env::temp_dir().join(format!("duplex-mesh-{}", Uuid::new_v4()));
    fs::create_dir_all(&root)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);
    let alice = Identity::load(&root.join("a.key"))?;
    let bob = Identity::load(&root.join("b.key"))?;
    let carol = Identity::load(&root.join("c.key"))?;
    let alice_id = alice.public_key().peer_id();
    let mut ledger =
        Ledger::create_genesis(alice.signer(), Uuid::new_v4(), "Team", "Alice", "Desktop")?;
    for id in [&bob, &carol] {
        ledger.append(
            alice.signer(),
            Action::AcceptMember {
                member: id.public_key(),
                display_name: "Member".into(),
                device_name: "Desktop".into(),
                invite_id: [0; 16],
                approval: Approval::Direct,
            },
        )?;
    }
    let bind = |name: &str, identity| -> Result<Arc<Node>> {
        let path = root.join(name);
        Chat::open(&path)?.adopt_workspace(&ledger, "")?;
        let node = Node::bind(
            "127.0.0.1:0".parse()?,
            identity,
            vec![],
            path,
            rt.clone(),
            |_| {},
        )?;
        rt.spawn(Box::pin(node.clone().listen()));
        Ok(node)
    };
    let a = bind("a.db", alice)?;
    let b = bind("b.db", bob)?;
    let c = bind("c.db", carol)?;
    let connect = |from: &Arc<Node>, to: &Arc<Node>| -> Result<()> {
        let addr = to.address()?;
        let pin = to.local_public_key().pin();
        let node = from.clone();
        rt.spawn(Box::pin(async move {
            let _ = node.connect(addr, pin).await;
        }));
        Ok(())
    };
    let mut source = Chat::open(root.join("a.db"))?;
    let middle = Chat::open(root.join("b.db"))?;
    let dest = Chat::open(root.join("c.db"))?;
    let channel = source.channels()?[0].id;
    let id = source.send(channel, "old body", None, &[])?;
    let has = |db: &Chat, body: &str| {
        db.history(db.channels().unwrap()[0].id, None, 10)
            .unwrap()
            .iter()
            .any(|m| m.id == id && m.author == alice_id && m.body == body)
    };
    let wait = Duration::from_secs(8);
    connect(&a, &b)?;
    assert!(wait_until(wait, || has(&middle, "old body")));
    source.edit(id, "new body")?;
    a.changes().wake();
    assert!(wait_until(wait, || has(&middle, "new body")));
    a.close();
    assert!(wait_until(wait, || !b.changes().online(alice_id)));
    connect(&c, &b)?;
    assert!(wait_until(wait, || has(&dest, "new body")));
    assert!(!c.changes().online(alice_id));
    assert_eq!(dest.cursor(alice_id)?, middle.cursor(alice_id)?);
    b.close();
    c.close();
    drop((source, middle, dest));
    let _ = fs::remove_dir_all(root);
    Ok(())
}

#[test]
fn sparse_mesh_fetches_on_demand_and_connects_matching_editors() -> Result<()> {
    use aws_lc_rs::agreement::{PrivateKey, X25519};
    use duplex_sync::PeerActivity;
    use futures_lite::future::block_on;
    let root = std::env::temp_dir().join(format!("duplex-sparse-{}", Uuid::new_v4()));
    fs::create_dir_all(&root)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);
    let relay = common::start_relay(rt.clone())?;
    let mut devices = (0..14)
        .map(|n| Identity::load(&root.join(format!("{n}.key"))))
        .collect::<Result<Vec<_>>>()?;
    devices.sort_by_key(|id| *id.fingerprint().as_bytes());
    let mut ledger = Ledger::create_genesis(
        devices[0].signer(),
        Uuid::new_v4(),
        "Team",
        "Owner",
        "Desktop",
    )?;
    for id in &devices[1..] {
        ledger.append(
            devices[0].signer(),
            Action::AcceptMember {
                member: id.public_key(),
                display_name: "Member".into(),
                device_name: "Desktop".into(),
                invite_id: [0; 16],
                approval: Approval::Direct,
            },
        )?;
    }
    // Only three devices are online. Keep the endpoints outside both the
    // ring neighborhood and the rotating matching during this test.
    let round = duplex_governance::unix_now() / 60;
    let last = (5..=8)
        .find(|&i| (round..=round + 1).all(|r| 2 * r % 13 != i))
        .unwrap() as usize;
    let carol = devices.remove(last);
    let bob = devices.remove(4);
    let alice = devices.remove(0);
    let alice_id = alice.public_key().peer_id();
    for (n, id) in [(1, &alice), (2, &bob), (3, &carol)] {
        let seed = Chat::open(root.join(format!("{n}.db")))?.rendezvous_seed([n; 32])?;
        let key = PrivateKey::from_private_key(&X25519, &seed)
            .unwrap()
            .compute_public_key()
            .unwrap()
            .as_ref()
            .try_into()?;
        ledger.append(
            id.signer(),
            Action::BindRoute {
                device: id.public_key(),
                key,
            },
        )?;
    }
    let bind = |n, identity| -> Result<Arc<Node>> {
        let path = root.join(format!("{n}.db"));
        Chat::open(&path)?.adopt_workspace(&ledger, &relay)?;
        let node = Node::bind(
            "127.0.0.1:0".parse()?,
            identity,
            vec![],
            path,
            rt.clone(),
            |_| {},
        )?;
        rt.spawn(Box::pin(node.clone().listen()));
        Ok(node)
    };
    let a = bind(1, alice)?;
    let b = bind(2, bob)?;
    let c = bind(3, carol)?;
    let mut src = Chat::open(root.join("1.db"))?;
    let dest = Chat::open(root.join("3.db"))?;
    let channel = src.channels()?[0].id;
    let (hash, size) = src.files.import_reader(b"requested bytes".as_slice())?;
    let id = src.send(
        channel,
        "file",
        None,
        &[duplex_chat::Attachment {
            name: "test.txt".into(),
            hash,
            size,
        }],
    )?;
    a.changes().wake();
    let remote = dest.channels()?[0].id;
    let wait = Duration::from_secs(20);
    assert!(wait_until(wait, || dest
        .history(remote, None, 10)
        .unwrap()
        .iter()
        .any(|m| m.id == id)));
    assert!(wait_until(wait, || c.changes().reachable(alice_id)));
    assert!(!c.changes().online(alice_id));
    let topic = duplex_sync::typing_topic(None, "General");
    block_on(a.changes().set_typing(topic, true));
    assert!(wait_until(Duration::from_secs(3), || c
        .changes()
        .typing(duplex_sync::typing_topic(None, "general"))
        .contains(&alice_id)));
    assert!(
        c.changes()
            .typing(duplex_sync::typing_topic(Some("Test"), "General"))
            .is_empty()
    );
    assert!(!dest.files.contains(hash, size));
    block_on(
        c.changes()
            .fetch_available(&dest.files, alice_id, hash, size),
    )?;
    assert!(dest.files.contains(hash, size));
    assert!(wait_until(wait, || !c.changes().online(alice_id)));
    let activity = PeerActivity {
        project: Some("Test".into()),
        open_file: Some(("Test".into(), "path".into())),
    };
    block_on(a.changes().set_activity(activity.clone()));
    block_on(c.changes().set_activity(activity));
    assert!(wait_until(wait, || c.changes().online(alice_id)));
    a.close();
    b.close();
    c.close();
    drop((src, dest));
    let _ = fs::remove_dir_all(root);
    Ok(())
}
