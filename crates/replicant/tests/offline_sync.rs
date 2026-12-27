use anyhow::Result;
use duplex_chat::{Attachment, Chat};
use duplex_governance::Role;
use duplex_relay::RelayServer;
use duplex_replicant::{MirrorPolicy, Replicant, ReplicantConfig, ReplicantRuntime};
use duplex_storage::WorkspaceStore;
use duplex_sync::{Identity, InviteCode, JoinStatus, Node, Runtime, Update};
use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    pred()
}

fn start_relay(rt: Arc<dyn Runtime>) -> Result<String> {
    let (tx, rx) = async_channel::bounded(1);
    rt.spawn(Box::pin(async move {
        let server = RelayServer::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let addr = server.local_addr().to_string();
        let _ = tx.send(addr).await;
        let _ = server
            .serve(|fut| {
                std::thread::spawn(move || {
                    futures_lite::future::block_on(fut);
                });
            })
            .await;
    }));
    Ok(futures_lite::future::block_on(rx.recv())?)
}

#[test]
fn offline_peer_receives_messages_and_blobs_via_replicant() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let rt: Arc<dyn Runtime> = ReplicantRuntime::global();
    let relay_addr = start_relay(rt.clone())?;

    // 1. Start Owner Alice.
    let a_id = Identity::load(&dir.join("alice.key"))?;
    let a_db_path = dir.join("alice.db");
    let mut a_chat = Chat::open(&a_db_path)?;
    let main_chan = a_chat.channels()?[0].id;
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
    assert!(wait_until(Duration::from_secs(5), || {
        a_node.changes().relay_connected()
    }));

    let invite = a_node.changes().create_invite(Some(3600), Some(10))?;
    let invite_link = invite.to_link()?;

    // 2. Start Member Bob and admit him so he is part of the workspace.
    let b_key_path = dir.join("bob.key");
    let b_db_path = dir.join("bob.db");
    let b_id = Identity::load(&b_key_path)?;
    let b_pk = b_id.public_key();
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
    b_node
        .changes()
        .request_join(InviteCode::parse(&invite_link)?, "Bob".into())?;
    assert!(wait_until(Duration::from_secs(8), || {
        a_node
            .changes()
            .pending_requests()
            .iter()
            .any(|r| r.pubkey == b_pk && !r.replicant)
    }));
    a_node.changes().accept_join_request(b_pk)?;
    assert!(wait_until(Duration::from_secs(8), || {
        matches!(b_node.changes().join_status(), JoinStatus::Accepted { .. })
    }));

    // 3. Start the headless Replicant using the same invite link.
    let rep_dir = dir.join("replicant");
    let rep_cfg = ReplicantConfig {
        data_dir: rep_dir.clone(),
        bind: "127.0.0.1:0".parse()?,
        name: "Always-On Mirror".into(),
        invite: Some(invite_link.clone()),
        relay: None,
        policy: MirrorPolicy::default(),
        sweep_interval: Duration::from_secs(1),
    };
    let replicant = Replicant::start(rep_cfg)?;
    let rep_pk = replicant.changes().local_public_key().unwrap();

    // Alice receives a replicant-flagged pending join request.
    assert!(wait_until(Duration::from_secs(8), || {
        a_node
            .changes()
            .pending_requests()
            .iter()
            .any(|r| r.pubkey == rep_pk && r.replicant)
    }));
    a_node.changes().accept_join_request(rep_pk)?;
    assert!(wait_until(Duration::from_secs(8), || {
        matches!(
            replicant.changes().join_status(),
            JoinStatus::Accepted { .. }
        )
    }));
    assert!(replicant.is_joined());

    // Governance records the replicant with Role::Replicant.
    let ws = a_node.changes().workspace_state().unwrap();
    let rep_info = ws.member_by_device(&rep_pk).expect("replicant in state");
    assert_eq!(rep_info.role, Role::Replicant);
    assert!(rep_info.is_replicant());
    assert!(!rep_info.can_accept_users());

    // Wait for replicant to connect to Alice.
    assert!(wait_until(Duration::from_secs(8), || {
        !replicant.changes().online_peers().is_empty()
    }));

    // Bob has to know the replicant before he leaves. Once Alice is gone, nobody else could
    // tell him about it.
    assert!(wait_until(Duration::from_secs(8), || {
        b_node
            .changes()
            .workspace_state()
            .is_some_and(|ws| ws.route_key(&rep_pk.pin()).is_some())
    }));

    // 4. Bob goes completely offline before Alice sends content!
    b_node.close();
    drop(b_node);

    // 5. While Bob is offline, Alice posts a message with an attachment AND adds a project file.
    let att_bytes = b"hello from alice while bob was offline - attachment payload";
    let att_path = dir.join("report.txt");
    fs::write(&att_path, att_bytes)?;
    let (att_hash, att_size) = WorkspaceStore::open_existing(&a_db_path)?
        .files
        .import(&att_path)?;
    let att = Attachment {
        name: "report.txt".into(),
        size: att_size,
        hash: att_hash,
    };
    a_chat.send(
        main_chan,
        "Offline sync test message",
        None,
        std::slice::from_ref(&att),
    )?;
    a_node.changes().wake();

    // Also create a project and record a project file backed by a local folder on Alice.
    let proj_dir = dir.join("alice-project");
    fs::create_dir_all(&proj_dir)?;
    let proj_file_bytes = b"fn main() { println!(\"synced via replicant\"); }\n";
    let proj_file_path = proj_dir.join("main.rs");
    fs::write(&proj_file_path, proj_file_bytes)?;
    let (proj_hash, proj_size) = duplex_files::hash_file(&proj_file_path)
        .map(|(h, s, _)| (h, s))?;
    {
        let mut a_store = WorkspaceStore::open_existing(&a_db_path)?;
        a_store.create_project("Engine")?;
        let proj = a_store
            .projects()?
            .into_iter()
            .find(|p| p.name == "Engine")
            .unwrap();
        a_store.set_project_dir(proj.id, Some(proj_dir.to_string_lossy().as_ref()))?;
        a_store.record_local_file(proj.id, "main.rs", proj_hash, proj_size, 1_700_000_000, false)?;
    }
    a_node.changes().wake();

    // Wait for metadata (message + project file) to reach the Replicant.
    assert!(wait_until(Duration::from_secs(10), || {
        let Ok(store) = WorkspaceStore::open_existing(replicant.db_path()) else {
            return false;
        };
        let Ok(blobs) = store.referenced_blobs() else {
            return false;
        };
        blobs.len() >= 2
    }));

    // Run a mirror pass on the Replicant so it proactively pulls both blobs from Alice.
    let stats = futures_lite::future::block_on(replicant.mirror_now())?;
    assert_eq!(stats.fetched, 2, "expected attachment + project file fetched: {stats:?}");
    assert_eq!(stats.failed, 0);

    // 6. Now Alice goes completely offline too! Only the Replicant remains online.
    a_node.close();
    drop(a_node);

    // 7. Verify Replicant can restart from its data_dir WITHOUT needing --invite.
    replicant.close();
    drop(replicant);
    let restarted = Replicant::start(ReplicantConfig {
        data_dir: rep_dir.clone(),
        bind: "127.0.0.1:0".parse()?,
        name: "Always-On Mirror".into(),
        invite: None,
        relay: None,
        policy: MirrorPolicy::default(),
        sweep_interval: Duration::from_secs(1),
    })?;
    assert!(restarted.is_joined());
    assert!(wait_until(Duration::from_secs(5), || {
        restarted.changes().relay_connected()
    }));

    // 8. Bob comes back online while Alice is offline.
    let b_id2 = Identity::load(&b_key_path)?;
    let b_node2 = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        b_id2,
        None,
        Some("Bob".into()),
        b_db_path.clone(),
        rt.clone(),
        |_: Update| {},
    )?;
    rt.spawn(Box::pin(b_node2.clone().listen()));

    // Bob receives Alice's chat message from the Replicant!
    assert!(
        wait_until(Duration::from_secs(12), || {
            let db = Chat::open(&b_db_path).unwrap();
            let ch = db.channels().unwrap()[0].id;
            db.history(ch, None, 20)
                .unwrap()
                .iter()
                .any(|m| m.body == "Offline sync test message")
        }),
        "Bob did not receive Alice's message via replicant"
    );

    // Bob probes sources and downloads BOTH Alice's chat attachment AND project file from the Replicant!
    let b_store = WorkspaceStore::open_existing(&b_db_path)?;
    let att_hash = duplex_files::hash_bytes(att_bytes);
    let att_size = att_bytes.len() as u64;
    let alice_peer = {
        let db = Chat::open(&b_db_path)?;
        let ch = db.channels()?[0].id;
        db.history(ch, None, 20)?
            .into_iter()
            .find(|m| m.body == "Offline sync test message")
            .unwrap()
            .author
    };

    futures_lite::future::block_on(async {
        b_node2.changes().probe_sources(&[att_hash, proj_hash]).await;
        b_node2
            .changes()
            .fetch_available(&b_store.files, alice_peer, att_hash, att_size)
            .await?;
        b_node2
            .changes()
            .fetch_available(&b_store.files, alice_peer, proj_hash, proj_size)
            .await?;
        anyhow::Ok(())
    })?;

    assert!(b_store.files.contains(att_hash, att_size));
    assert!(b_store.files.contains(proj_hash, proj_size));

    b_node2.close();
    restarted.close();
    Ok(())
}

#[test]
fn mirror_policy_respects_limits_and_prunes_unreferenced_blobs() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("workspace.db");
    let store = WorkspaceStore::open(&db_path)?;

    // Plant an unreferenced blob directly into the content-addressed store.
    let (orphan_hash, orphan_size) = store.files.import_reader(&b"orphan data"[..])?;
    assert!(store.files.contains(orphan_hash, orphan_size));

    // Also add a referenced attachment via Chat.
    let mut chat = Chat::open(&db_path)?;
    let chan = chat.channels()?[0].id;
    let kept_path = tmp.path().join("kept.bin");
    fs::write(&kept_path, b"kept attachment bytes")?;
    let (kept_hash, kept_size) = store.files.import(&kept_path)?;
    let kept = Attachment {
        name: "kept.bin".into(),
        size: kept_size,
        hash: kept_hash,
    };
    chat.send(chan, "with attachment", None, std::slice::from_ref(&kept))?;
    assert!(store.files.contains(kept_hash, kept_size));

    let rt: Arc<dyn Runtime> = ReplicantRuntime::global();
    let id = Identity::load(&tmp.path().join("id.key"))?;
    let node = Node::bind_with_options(
        "127.0.0.1:0".parse()?,
        id,
        None,
        Some("Test".into()),
        db_path.clone(),
        rt,
        |_: Update| {},
    )?;

    // Mirror pass should keep the referenced attachment and prune the orphan blob.
    let stats = futures_lite::future::block_on(duplex_replicant::mirror_once(
        &db_path,
        &node.changes(),
        &MirrorPolicy::default(),
    ))?;
    assert_eq!(stats.already_cached, 1);
    assert_eq!(stats.pruned_files, 1);
    assert_eq!(stats.pruned_bytes, orphan_size);
    assert!(!store.files.contains(orphan_hash, orphan_size));
    assert!(store.files.contains(kept_hash, kept_size));

    // Tightening max_cache_bytes below the attachment size evicts it cleanly.
    let stats2 = futures_lite::future::block_on(duplex_replicant::mirror_once(
        &db_path,
        &node.changes(),
        &MirrorPolicy {
            max_cache_bytes: Some(4),
            ..MirrorPolicy::default()
        },
    ))?;
    assert_eq!(stats2.skipped_policy, 1);
    assert_eq!(stats2.pruned_files, 1);
    assert!(!store.files.contains(kept_hash, kept_size));

    node.close();
    Ok(())
}
