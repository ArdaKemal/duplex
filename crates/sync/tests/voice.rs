use anyhow::Result;
use duplex_chat::Chat;
use duplex_core::Uuid;
use duplex_governance::{Action, Ledger};
use duplex_sync::{Identity, Node, Runtime, VoiceControl, VoiceMessage};
use std::{fs, sync::Arc, time::Duration};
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
    let bind = |name: &str, identity| -> Result<Arc<Node>> {
        let path = root.join(name);
        Chat::open(&path)?.adopt_workspace(&ledger, "")?;
        let node = Node::bind(
            "127.0.0.1:0".parse()?,
            identity,
            path,
            rt.clone(),
            |_| {},
        )?;
        rt.spawn(Box::pin(node.clone().listen()));
        Ok(node)
    };
    let (alice_id, bob_id) = (alice.public_key().peer_id(), bob.public_key().peer_id());
    let a = bind("a.db", alice)?;
    let b = bind("b.db", bob)?;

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

    let call = [7; 16];
    // Call control rides a reliable uni stream.
    futures_lite::future::block_on(
        a.changes()
            .send_voice_control(bob_id, &VoiceControl::Start { call }),
    )?;
    // Audio rides an unreliable datagram tagged with the call id.
    a.changes().send_voice_frame(bob_id, call, 41, b"opus bytes")?;

    let (mut control, mut frame) = (false, false);
    assert!(
        wait_until(Duration::from_secs(8), || {
            for incoming in b.changes().take_voice() {
                assert_eq!(incoming.peer, alice_id);
                match incoming.message {
                    VoiceMessage::Control(VoiceControl::Start { call: c }) => {
                        control = control || c == call;
                    }
                    VoiceMessage::Frame {
                        call: c,
                        seq,
                        payload,
                    } => {
                        frame = frame
                            || (c == call && seq == 41 && payload.as_ref() == b"opus bytes");
                    }
                    _ => {}
                }
            }
            control && frame
        }),
        "voice control={} frame={}",
        control,
        frame
    );

    // A frame larger than the negotiated datagram size must be refused
    // locally instead of being silently dropped by the network.
    assert!(
        a.changes()
            .send_voice_frame(bob_id, call, 42, &vec![0u8; 70 * 1024])
            .is_err()
    );

    a.close();
    b.close();
    drop(Chat::open(root.join("a.db"))?);
    drop(Chat::open(root.join("b.db"))?);
    let _ = fs::remove_dir_all(root);
    Ok(())
}
