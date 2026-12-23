use anyhow::Result;
use duplex_chat::Chat;
use duplex_core::Uuid;
use duplex_governance::{Action, Ledger};
use duplex_sync::{
    Identity, IncomingVoiceFrame, Node, Runtime, Update, VoiceControl,
};
use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
mod common;
use common::{ThreadRuntime, wait_until};

#[test]
fn voice_control_and_frames_arrive_on_their_channels() -> Result<()> {
    let root = std::env::temp_dir().join(format!("duplex-voice-{}", Uuid::new_v4()));
    fs::create_dir_all(&root)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);
    let alice = Identity::load(&root.join("a.key"))?;
    let bob = Identity::load(&root.join("b.key"))?;
    let mut ledger =
        Ledger::create_genesis(alice.signer(), Uuid::new_v4(), "Team", "Alice", "Desktop")?;
    ledger.append(
        alice.signer(),
        Action::PublishInvite {
            invite_id: [0; 16],
            code_hash: [0; 32],
            expires_at: None,
            max_uses: None,
        },
    )?;
    ledger.append(
        alice.signer(),
        Action::AcceptMember {
            member: bob.public_key(),
            display_name: "Bob".into(),
            device_name: "Desktop".into(),
            invite_id: [0; 16],
        },
    )?;
    let bob_voice_updates = Arc::new(AtomicUsize::new(0));
    let bind = |name: &str, identity, voice_updates: Option<Arc<AtomicUsize>>| -> Result<Arc<Node>> {
        let path = root.join(name);
        Chat::open(&path)?.adopt_workspace(&ledger, "")?;
        let node = Node::bind(
            "127.0.0.1:0".parse()?,
            identity,
            path,
            rt.clone(),
            move |update| {
                if update == Update::Voice
                    && let Some(counter) = &voice_updates
                {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            },
        )?;
        rt.spawn(Box::pin(node.clone().listen()));
        Ok(node)
    };
    let (alice_id, bob_id) = (alice.public_key().peer_id(), bob.public_key().peer_id());
    let a = bind("a.db", alice, None)?;
    let b = bind("b.db", bob, Some(bob_voice_updates.clone()))?;

    // Manual direct connection: no relay, no punch, so the session itself
    // owns the datagram demux.
    let addr = b.address()?;
    let pin = b.changes().local_public_key().unwrap().pin();
    let dialer = a.clone();
    rt.spawn(Box::pin(async move {
        let _ = dialer.connect(addr, pin).await;
    }));
    assert!(
        wait_until(Duration::from_secs(8), || a.changes().online(bob_id)
            && a.changes().voice_ready(bob_id)),
        "peer session never became datagram-capable"
    );
    assert!(a.changes().voice_ready_peers().contains(&bob_id));

    let call = [7; 16];
    let expected_controls = vec![
        VoiceControl::Join { call },
        VoiceControl::Mute { call, on: true },
        VoiceControl::Deafen { call, on: true },
        VoiceControl::Leave { call },
    ];
    for control in &expected_controls {
        futures_lite::future::block_on(a.changes().send_voice_control(bob_id, control))?;
    }

    let mut received_controls = Vec::new();
    assert!(
        wait_until(Duration::from_secs(8), || {
            for incoming in b.changes().take_voice_controls() {
                assert_eq!(incoming.peer, alice_id);
                received_controls.push(incoming.control);
            }
            received_controls.len() == expected_controls.len()
        }),
        "received controls: {received_controls:?}"
    );
    for control in &expected_controls {
        assert!(
            received_controls.contains(control),
            "missing control {control:?} in {received_controls:?}"
        );
    }
    assert!(
        wait_until(Duration::from_secs(2), || {
            bob_voice_updates.load(Ordering::SeqCst) >= expected_controls.len()
        }),
        "expected {} Update::Voice notifications, got {}",
        expected_controls.len(),
        bob_voice_updates.load(Ordering::SeqCst)
    );

    // Direct frame sink path: frames bypass the fallback queue and must NOT
    // trigger Update::Voice.
    let sink_frames: Arc<Mutex<Vec<IncomingVoiceFrame>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_frames_clone = sink_frames.clone();
    b.changes()
        .set_voice_frame_sink(Some(Arc::new(move |frame| {
            sink_frames_clone.lock().unwrap().push(frame);
        })));
    let updates_before_sink_frame = bob_voice_updates.load(Ordering::SeqCst);
    a.changes().send_voice_frame(bob_id, call, 41, b"opus sink")?;
    assert!(
        wait_until(Duration::from_secs(8), || {
            !sink_frames.lock().unwrap().is_empty()
        }),
        "voice frame never reached direct sink"
    );
    let frames = sink_frames.lock().unwrap().clone();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].peer, alice_id);
    assert_eq!(frames[0].call, call);
    assert_eq!(frames[0].seq, 41);
    assert_eq!(frames[0].payload.as_ref(), b"opus sink");
    assert_eq!(
        bob_voice_updates.load(Ordering::SeqCst),
        updates_before_sink_frame,
        "Update::Voice must not fire when a frame sink is registered"
    );
    assert!(b.changes().take_voice_frames().is_empty());

    // Fallback inbox path: clearing the sink buffers frames and fires Update::Voice.
    b.changes().set_voice_frame_sink(None);
    let updates_before_fallback = bob_voice_updates.load(Ordering::SeqCst);
    a.changes()
        .send_voice_frame(bob_id, call, 42, b"opus fallback")?;
    let mut fallback_frame = None;
    assert!(
        wait_until(Duration::from_secs(8), || {
            for frame in b.changes().take_voice_frames() {
                fallback_frame = Some(frame);
            }
            fallback_frame.is_some()
        }),
        "voice frame never reached fallback queue"
    );
    let frame = fallback_frame.unwrap();
    assert_eq!(frame.peer, alice_id);
    assert_eq!(frame.call, call);
    assert_eq!(frame.seq, 42);
    assert_eq!(frame.payload.as_ref(), b"opus fallback");
    assert!(
        wait_until(Duration::from_secs(2), || {
            bob_voice_updates.load(Ordering::SeqCst) > updates_before_fallback
        }),
        "Update::Voice must fire on the fallback queue path"
    );

    // A frame larger than the negotiated datagram size must be refused
    // locally instead of being silently dropped by the network.
    assert!(
        a.changes()
            .send_voice_frame(bob_id, call, 43, &vec![0u8; 70 * 1024])
            .is_err()
    );

    a.close();
    b.close();
    drop(Chat::open(root.join("a.db"))?);
    drop(Chat::open(root.join("b.db"))?);
    let _ = fs::remove_dir_all(root);
    Ok(())
}
