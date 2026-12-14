use anyhow::Result;
use duplex_chat::Chat;
use duplex_governance::{InviteCode, LinkCode, Permissions, UserId};
use duplex_relay::RelayServer;
use duplex_sync::{AsyncTimer, AsyncUdpSocket, Identity, JoinStatus, Node, Runtime, Update};
use std::{
    fs,
    future::Future,
    io,
    net::UdpSocket,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug)]
struct ThreadRuntime;

impl Runtime for ThreadRuntime {
    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send>>) {
        std::thread::spawn(move || {
            futures_lite::future::block_on(task);
        });
    }

    fn new_timer(&self, t: Instant) -> Pin<Box<dyn AsyncTimer>> {
        Box::pin(duplex_sync::Timer::at(t))
    }

    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        duplex_sync::wrap_socket(socket)
    }
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    pred()
}

#[test]
fn relay_invite_accept_delegate_and_chat_sync() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("duplex-relay-test-{}", duplex_core::Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);

    // 1. Start embedded relay server.
    let (relay_tx, relay_rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = futures_lite::future::block_on(async move {
            let server = RelayServer::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
            let _ = relay_tx.send(server.local_addr()).await;
            let _ = server
                .serve(|fut| {
                    std::thread::spawn(move || {
                        futures_lite::future::block_on(fut);
                    });
                })
                .await;
        });
    });
    let relay_addr = futures_lite::future::block_on(relay_rx.recv())?.to_string();

    // 2. Start Owner Alice on the relay (no peers.txt, no direct IP sharing).
    let a_id = Identity::load(&dir.join("a.pk8"))?;
    let a_db_path = dir.join("a.db");
    let mut a_chat = Chat::open(&a_db_path)?;
    let a_chan = a_chat.channels()?[0].id;
    let a_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        a_id,
        vec![],
        Some(relay_addr.clone()),
        Some("Alice".into()),
        a_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(a_node.clone().listen()));
    assert!(wait_until(Duration::from_secs(5), || a_node.relay_connected()));

    // Alice posts a message before Bob joins.
    a_chat.send(a_chan, "Welcome to Duplex over relay!", None, &[])?;

    // 3. Alice generates an invite link and QR code.
    let invite = a_node.create_invite(Some(3600), Some(10))?;
    let link = invite.to_link()?;
    let (qr_w, qr_bits) = invite.to_qr_matrix()?;
    assert!(qr_w >= 21 && qr_bits.len() == qr_w * qr_w);

    // 4. Start Bob with NO relay configured initially and NO knowledge of Alice's IP.
    let b_id = Identity::load(&dir.join("b.pk8"))?;
    let b_pk = b_id.public_key();
    let b_db_path = dir.join("b.db");
    let b_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        b_id,
        vec![],
        None,
        Some("Bob".into()),
        b_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(b_node.clone().listen()));

    // 5. Verify a brute-forced/wrong token is rejected immediately.
    let mut bad_invite = InviteCode::parse(&link)?;
    bad_invite.token[0] ^= 0xff;
    b_node.request_join(bad_invite, "Bob".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(b_node.join_status(), JoinStatus::Failed(_))
        }),
        "Expected wrong invite token to fail, got {:?}",
        b_node.join_status()
    );
    assert!(a_node.pending_requests().is_empty());

    // 6. Now Bob uses the real invite link -> automatic join request arrives at Alice.
    let parsed = InviteCode::parse(&link)?;
    b_node.request_join(parsed, "Bob".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            a_node.pending_requests().iter().any(|r| r.pubkey == b_pk)
        }),
        "Alice never received Bob's join request (Bob status: {:?})",
        b_node.join_status()
    );
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(b_node.join_status(), JoinStatus::PendingApproval { .. })
    }));

    // 7. Alice accepts Bob into the workspace!
    a_node.accept_join_request(b_pk)?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(b_node.join_status(), JoinStatus::Accepted { .. })
        }),
        "Bob was not notified of acceptance: {:?}",
        b_node.join_status()
    );

    // 8. Bob automatically connects to Alice over the relay and syncs chat history!
    assert!(
        wait_until(Duration::from_secs(10), || {
            let db = Chat::open(&b_db_path).unwrap();
            let ch = db.channels().unwrap()[0].id;
            db.history(ch, None, 10)
                .unwrap()
                .iter()
                .any(|m| m.body == "Welcome to Duplex over relay!")
        }),
        "Chat message did not sync over relay"
    );

    // 9. Alice grants Bob permission to accept users -> gossips to Bob.
    a_node.set_member_permissions(UserId(b_pk), Permissions { accept_users: true })?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            b_node.workspace_state().can_accept_device(&b_pk)
        }),
        "Permission grant did not gossip to Bob"
    );

    // 10. Bob invites and accepts Carol -> gossips back to Alice!
    let bob_invite = b_node.create_invite(None, None)?;
    let c_id = Identity::load(&dir.join("c.pk8"))?;
    let c_pk = c_id.public_key();
    let c_db_path = dir.join("c.db");
    let c_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        c_id,
        vec![],
        None,
        Some("Carol".into()),
        c_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(c_node.clone().listen()));

    c_node.request_join(bob_invite, "Carol".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            b_node.pending_requests().iter().any(|r| r.pubkey == c_pk)
        }),
        "Bob never received Carol's join request"
    );
    b_node.accept_join_request(c_pk)?;
    assert!(wait_until(Duration::from_secs(8), || {
        matches!(c_node.join_status(), JoinStatus::Accepted { .. })
    }));

    // Alice receives Carol's membership via blockchain-style gossip!
    assert!(
        wait_until(Duration::from_secs(8), || {
            a_node.workspace_state().active_members().len() == 3
                && a_node.workspace_state().member(&UserId(c_pk)).is_some()
        }),
        "Alice did not converge to 3 members: {:?}",
        a_node.workspace_state().active_members()
    );

    // 11. Multi-device: Alice links her Laptop to her Owner account over the relay!
    let link_code = a_node.create_device_link()?;
    let link_str = link_code.to_link()?;
    let laptop_id = Identity::load(&dir.join("a-laptop.pk8"))?;
    let laptop_pk = laptop_id.public_key();
    let laptop_db = dir.join("a-laptop.db");
    let laptop_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        laptop_id,
        vec![],
        None,
        Some("Ignored".into()),
        laptop_db.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(laptop_node.clone().listen()));

    laptop_node.request_device_link(LinkCode::parse(&link_str)?, "Work Laptop".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            a_node
                .pending_link_requests()
                .iter()
                .any(|r| r.device == laptop_pk)
        }),
        "Alice Desktop never received Laptop link request"
    );
    a_node.approve_device_link(laptop_pk)?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(laptop_node.join_status(), JoinStatus::Accepted { .. })
        }),
        "Laptop was not notified of link approval: {:?}",
        laptop_node.join_status()
    );

    // Laptop inherits Alice's Owner role and UserId, and total member count stays 3 (not 4)!
    assert!(laptop_node.workspace_state().is_owner_device(&laptop_pk));
    assert_eq!(laptop_node.local_user_id(), a_node.local_user_id());
    assert_eq!(laptop_node.workspace_state().active_members().len(), 3);

    // Laptop syncs chat messages from Alice Desktop over the relay!
    assert!(
        wait_until(Duration::from_secs(10), || {
            let db = Chat::open(&laptop_db).unwrap();
            let ch = db.channels().unwrap()[0].id;
            db.history(ch, None, 10)
                .unwrap()
                .iter()
                .any(|m| m.body == "Welcome to Duplex over relay!")
        }),
        "Chat history did not sync to linked Laptop"
    );

    // Bob also receives Alice's Laptop device via governance gossip and sees 2 devices on Alice.
    let alice_uid = a_node.local_user_id().unwrap();
    assert!(
        wait_until(Duration::from_secs(8), || {
            b_node
                .workspace_state()
                .member(&alice_uid)
                .is_some_and(|m| m.active_devices().len() == 2)
        }),
        "Linked Laptop did not gossip to Bob"
    );

    // Laptop sends a message -> syncs back to Alice Desktop!
    {
        let mut ldb = Chat::open(&laptop_db)?;
        let lch = ldb.channels()?[0].id;
        ldb.send(lch, "Sent from Alice Laptop", None, &[])?;
        laptop_node.changes().wake();
    }
    assert!(
        wait_until(Duration::from_secs(10), || {
            let db = Chat::open(&a_db_path).unwrap();
            let ch = db.channels().unwrap()[0].id;
            db.history(ch, None, 10)
                .unwrap()
                .iter()
                .any(|m| m.body == "Sent from Alice Laptop")
        }),
        "Message from Laptop did not sync back to Desktop"
    );

    // Alice revokes her old Desktop from her Laptop -> Laptop stays Owner!
    laptop_node.revoke_device(alice_uid, a_node.local_public_key())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            !b_node
                .workspace_state()
                .is_active_pin(&a_node.local_public_key().pin())
                && b_node.workspace_state().is_owner_device(&laptop_pk)
        }),
        "Device revocation did not gossip to Bob"
    );

    laptop_node.close();
    a_node.close();
    b_node.close();
    c_node.close();
    let _ = fs::remove_dir_all(dir);
    Ok(())
}
