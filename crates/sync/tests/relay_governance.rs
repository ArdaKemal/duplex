use anyhow::Result;
use duplex_chat::Chat;
use duplex_governance::{InviteCode, LinkCode, Permissions, UserId};
use duplex_sync::{Identity, JoinStatus, Node, PeerRoute, Runtime, Update};
use std::{fs, sync::Arc, time::Duration};

mod common;
use common::{ThreadRuntime, start_relay, wait_until};

#[test]
fn relay_invite_accept_delegate_and_chat_sync() -> Result<()> {
    let dir =
        std::env::temp_dir().join(format!("duplex-relay-test-{}", duplex_core::Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);

    // 1. Start embedded relay server.
    let relay_addr = start_relay(rt.clone())?;

    // 2. Start Owner Alice on the relay (no peers.txt, no direct IP sharing).
    let a_id = Identity::load(&dir.join("a.pk8"))?;
    let a_db_path = dir.join("a.db");
    let mut a_chat = Chat::open(&a_db_path)?;
    let a_chan = a_chat.channels()?[0].id;
    let a_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        a_id,
        Some(relay_addr.clone()),
        Some("Alice".into()),
        a_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(a_node.clone().listen()));
    assert!(wait_until(Duration::from_secs(5), || a_node
        .changes()
        .relay_connected()));

    // Alice posts a message before Bob joins.
    a_chat.send(a_chan, "Welcome to Duplex over relay!", None, &[])?;

    // 3. Alice generates an invite link and QR code.
    let invite = a_node.changes().create_invite(Some(3600), Some(10))?;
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
        None,
        Some("Bob".into()),
        b_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(b_node.clone().listen()));

    // 5. A wrong token has no routable destination, just like an offline approver.
    let mut bad_invite = InviteCode::parse(&link)?;
    bad_invite.token[0] ^= 0xff;
    b_node.changes().request_join(bad_invite, "Bob".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(b_node.changes().join_status(), JoinStatus::Failed(_))
        }),
        "Expected an unreachable invite, got {:?}",
        b_node.changes().join_status()
    );
    assert!(a_node.changes().pending_requests().is_empty());

    // 6. Now Bob uses the real invite link -> automatic join request arrives at Alice.
    let parsed = InviteCode::parse(&link)?;
    b_node.changes().request_join(parsed, "Bob".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            a_node
                .changes()
                .pending_requests()
                .iter()
                .any(|r| r.pubkey == b_pk)
        }),
        "Alice never received Bob's join request (Bob status: {:?})",
        b_node.changes().join_status()
    );
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(
            b_node.changes().join_status(),
            JoinStatus::PendingApproval { .. }
        )
    }));

    // 7. Alice accepts Bob into the workspace!
    a_node.changes().accept_join_request(b_pk)?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(b_node.changes().join_status(), JoinStatus::Accepted { .. })
        }),
        "Bob was not notified of acceptance: {:?}",
        b_node.changes().join_status()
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

    // ICE upgrades the established QUIC session. Prove that data goes over UDP by
    // taking both TCP connections down before sending a multi-packet message.
    let alice = a_node.changes().local_public_key().unwrap().peer_id();
    let bob = b_pk.peer_id();
    assert!(
        wait_until(Duration::from_secs(6), || {
            a_node.changes().peer_route(bob) == Some(PeerRoute::Direct)
                && b_node.changes().peer_route(alice) == Some(PeerRoute::Direct)
        }),
        "ICE did not nominate a direct path"
    );
    a_node.changes().set_relay_url(String::new())?;
    b_node.changes().set_relay_url(String::new())?;
    assert!(wait_until(Duration::from_secs(2), || {
        !a_node.changes().relay_connected() && !b_node.changes().relay_connected()
    }));
    let body = "direct UDP ".repeat(1024);
    let sent = a_chat.send(a_chan, &body, None, &[])?;
    a_node.changes().wake();
    assert!(
        wait_until(Duration::from_secs(5), || {
            let db = Chat::open(&b_db_path).unwrap();
            db.history(db.channels().unwrap()[0].id, None, 10)
                .unwrap()
                .iter()
                .any(|m| m.id == sent && m.body == body)
        }),
        "direct sync stalled with the relay disconnected"
    );
    a_node.changes().set_relay_url(relay_addr.clone())?;
    b_node.changes().set_relay_url(relay_addr.clone())?;
    assert!(wait_until(Duration::from_secs(5), || {
        a_node.changes().relay_connected() && b_node.changes().relay_connected()
    }));

    // 9. Alice grants Bob permission to accept users -> gossips to Bob.
    a_node
        .changes()
        .set_member_permissions(UserId(b_pk), Permissions { accept_users: true })?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            b_node
                .changes()
                .workspace_state()
                .unwrap()
                .can_accept_device(&b_pk)
        }),
        "Permission grant did not gossip to Bob"
    );

    // 10. Bob invites and accepts Carol -> gossips back to Alice!
    let delegated = a_node.changes().create_invite(None, Some(1))?;
    assert_eq!(
        InviteCode::parse(&delegated.to_link()?)?.fallbacks,
        vec![b_pk.pin()]
    );
    let bob_invite = b_node.changes().create_invite(None, Some(1))?;
    let c_id = Identity::load(&dir.join("c.pk8"))?;
    let c_pk = c_id.public_key();
    let c_db_path = dir.join("c.db");
    let c_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        c_id,
        None,
        Some("Carol".into()),
        c_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(c_node.clone().listen()));

    c_node.changes().request_join(bob_invite, "Carol".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            b_node
                .changes()
                .pending_requests()
                .iter()
                .any(|r| r.pubkey == c_pk)
        }),
        "Bob never received Carol's join request"
    );
    b_node.changes().accept_join_request(c_pk)?;
    assert!(wait_until(Duration::from_secs(8), || {
        matches!(c_node.changes().join_status(), JoinStatus::Accepted { .. })
    }));

    // Alice receives Carol's membership via blockchain-style gossip!
    assert!(
        wait_until(Duration::from_secs(8), || {
            a_node
                .changes()
                .workspace_state()
                .unwrap()
                .active_members()
                .len()
                == 3
                && a_node
                    .changes()
                    .workspace_state()
                    .unwrap()
                    .member(&UserId(c_pk))
                    .is_some()
        }),
        "Alice did not converge to 3 members: {:?}",
        a_node.changes().workspace_state().unwrap().active_members()
    );

    // 11. Multi-device: Alice links her Laptop to her Owner account over the relay!
    let link_code = a_node.changes().create_device_link()?;
    let link_str = link_code.to_link()?;
    let laptop_id = Identity::load(&dir.join("a-laptop.pk8"))?;
    let laptop_pk = laptop_id.public_key();
    let laptop_db = dir.join("a-laptop.db");
    let laptop_node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        laptop_id,
        None,
        Some("Ignored".into()),
        laptop_db.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(laptop_node.clone().listen()));

    laptop_node
        .changes()
        .request_device_link(LinkCode::parse(&link_str)?, "Work Laptop".into())?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            a_node
                .changes()
                .pending_link_requests()
                .iter()
                .any(|r| r.device == laptop_pk)
        }),
        "Alice Desktop never received Laptop link request"
    );
    a_node.changes().approve_device_link(laptop_pk)?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(
                laptop_node.changes().join_status(),
                JoinStatus::Accepted { .. }
            )
        }),
        "Laptop was not notified of link approval: {:?}",
        laptop_node.changes().join_status()
    );

    // Laptop inherits Alice's Owner role and UserId, and total member count stays 3 (not 4)!
    assert!(
        laptop_node
            .changes()
            .workspace_state()
            .unwrap()
            .is_owner_device(&laptop_pk)
    );
    assert_eq!(
        laptop_node.changes().local_user_id(),
        a_node.changes().local_user_id()
    );
    assert_eq!(
        laptop_node
            .changes()
            .workspace_state()
            .unwrap()
            .active_members()
            .len(),
        3
    );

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
    let alice_uid = a_node.changes().local_user_id().unwrap();
    assert!(
        wait_until(Duration::from_secs(8), || {
            b_node
                .changes()
                .workspace_state()
                .unwrap()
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

    // Paired device (Laptop) cannot revoke the origin device (Desktop).
    assert!(
        laptop_node
            .changes()
            .revoke_device(alice_uid, a_node.changes().local_public_key().unwrap())
            .is_err()
    );

    // Alice's origin device (Desktop) revokes her paired Laptop.
    a_node.changes().revoke_device(alice_uid, laptop_pk)?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            !b_node
                .changes()
                .workspace_state()
                .unwrap()
                .is_active_pin(&laptop_pk.pin())
                && b_node
                    .changes()
                    .workspace_state()
                    .unwrap()
                    .is_owner_device(&a_node.changes().local_public_key().unwrap())
        }),
        "Device revocation did not gossip to Bob"
    );
    assert!(
        wait_until(Duration::from_secs(8), || {
            laptop_node.changes().local_user_id().is_none()
        }),
        "Revoked device did not observe its own revocation"
    );

    laptop_node.close();
    a_node.close();
    b_node.close();
    c_node.close();
    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn join_and_reconnect_beyond_single_frame_limit() -> Result<()> {
    use duplex_governance::Action;
    let dir = std::env::temp_dir().join(format!("duplex-large-{}", duplex_core::Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);
    let relay = start_relay(rt.clone())?;
    let alice = Identity::load(&dir.join("alice.pk8"))?;
    let bob = Identity::load(&dir.join("bob.pk8"))?;
    let (alice_pk, bob_pk) = (alice.public_key(), bob.public_key());
    let mut db = Chat::open(dir.join("alice.db"))?;
    let ledger = db.ensure_governance(alice.signer(), "Alice", "Laptop")?;
    let history = ledger.sign_actions(
        alice.signer(),
        (0..3000).map(|n| Action::SetDisplayName {
            user: UserId(alice_pk),
            display_name: format!("Alice {n}"),
        }),
    );
    assert!(serde_json::to_vec(&history)?.len() > 2 * 1024 * 1024);
    db.save_governance_events(&history)?;
    let bind = |identity, path| {
        Node::bind_with_options(
            "127.0.0.1:0".parse()?,
            identity,
            Some(relay.clone()),
            None,
            dir.join(path),
            rt.clone(),
            |_| {},
        )
    };
    let a = bind(alice, "alice.db")?;
    let b = bind(bob, "bob.db")?;
    rt.spawn(Box::pin(a.clone().listen()));
    rt.spawn(Box::pin(b.clone().listen()));
    b.changes()
        .request_join(a.changes().create_invite(None, Some(1))?, "Bob".into())?;
    let timeout = Duration::from_secs(30);
    assert!(wait_until(timeout, || !a
        .changes()
        .pending_requests()
        .is_empty()));
    a.changes().accept_join_request(bob_pk)?;
    assert!(
        wait_until(timeout, || matches!(
            b.changes().join_status(),
            JoinStatus::Accepted { .. }
        )),
        "{:?}",
        b.changes().join_status()
    );
    assert!(wait_until(timeout, || b
        .changes()
        .online(alice_pk.peer_id())));
    b.close();
    assert!(wait_until(timeout, || !a
        .changes()
        .online(bob_pk.peer_id())));
    b.changes().set_relay_url(String::new())?;
    a.changes().set_display_name("Alice updated".into())?;
    let b = bind(Identity::load(&dir.join("bob.pk8"))?, "bob.db")?;
    rt.spawn(Box::pin(b.clone().listen()));
    assert!(wait_until(timeout, || b
        .changes()
        .workspace_state()
        .unwrap()
        .member(&UserId(alice_pk))
        .unwrap()
        .display_name
        == "Alice updated"));
    a.changes().remove_member(UserId(bob_pk))?;
    assert!(
        !a.changes()
            .workspace_state()
            .unwrap()
            .is_active_pin(&bob_pk.pin())
    );
    assert!(
        wait_until(Duration::from_secs(8), || {
            b.changes().local_user_id().is_none()
        }),
        "Removed member did not observe its own removal"
    );
    let result = futures_lite::future::block_on(a.connect(b.address()?, bob_pk.pin()));
    assert!(
        result.unwrap_err().to_string().contains("Unknown peer"),
        "revoked peer bypassed removal"
    );
    let persisted = db.stored_governance()?.unwrap();
    assert!(!persisted.state().is_active_pin(&bob_pk.pin()));
    a.close();
    b.close();
    drop(db);
    let _ = fs::remove_dir_all(dir);
    Ok(())
}
