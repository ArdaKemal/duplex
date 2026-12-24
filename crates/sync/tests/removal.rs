//! A removal has to reach the other side even while that side is busy: closing a connection
//! throws away what the other side received but did not read yet.
use anyhow::Result;
use duplex_chat::Chat;
use duplex_core::Uuid;
use duplex_governance::{Action, Ledger, UserId};
use duplex_sync::{Identity, Node, Runtime, Update, VoiceControl};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

mod common;
use common::{ThreadRuntime, wait_until};

const PATIENCE: Duration = Duration::from_secs(8);
const BUSY: Duration = Duration::from_millis(400);

struct Pair {
    alice: Arc<Node>,
    bob: Arc<Node>,
    bob_user: UserId,
    /// Say when each of them starts to be busy with a voice message.
    alice_busy: mpsc::Receiver<()>,
    bob_busy: mpsc::Receiver<()>,
    dir: PathBuf,
}

impl Pair {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("duplex-removal-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);
        let alice = Identity::load(&dir.join("a.key"))?;
        let bob = Identity::load(&dir.join("b.key"))?;
        let (alice_id, bob_key) = (alice.public_key().peer_id(), bob.public_key());
        let mut ledger =
            Ledger::create_genesis(alice.signer(), Uuid::new_v4(), "Team", "Alice", "Desktop")?;
        for action in [
            Action::PublishInvite {
                invite_id: [0; 16],
                code_hash: [0; 32],
                expires_at: None,
                max_uses: None,
            },
            Action::AcceptMember {
                member: bob_key,
                display_name: "Bob".into(),
                device_name: "Desktop".into(),
                invite_id: [0; 16],
            },
        ] {
            ledger.append(alice.signer(), action)?;
        }
        let bind = |name: &str, identity| -> Result<(Arc<Node>, mpsc::Receiver<()>)> {
            let path = dir.join(name);
            Chat::open(&path)?.adopt_workspace(&ledger, "")?;
            let (tx, busy) = mpsc::channel();
            let node = Node::bind(
                "127.0.0.1:0".parse()?,
                identity,
                path,
                rt.clone(),
                move |update| {
                    if update == Update::Voice {
                        let _ = tx.send(());
                        std::thread::sleep(BUSY);
                    }
                },
            )?;
            rt.spawn(Box::pin(node.clone().listen()));
            Ok((node, busy))
        };
        let (alice, alice_busy) = bind("a.db", alice)?;
        let (bob, bob_busy) = bind("b.db", bob)?;
        let (dialer, address) = (alice.clone(), bob.address()?);
        rt.spawn(Box::pin(async move {
            let _ = dialer.connect(address, bob_key.pin()).await;
        }));
        assert!(
            wait_until(PATIENCE, || alice.changes().online(bob_key.peer_id())
                && bob.changes().online(alice_id)),
            "never connected"
        );
        Ok(Self {
            alice,
            bob,
            bob_user: UserId(bob_key),
            alice_busy,
            bob_busy,
            dir,
        })
    }

    fn close(self) {
        self.alice.close();
        self.bob.close();
        let _ = std::fs::remove_dir_all(self.dir);
    }
}

fn keep_busy(from: &Node, to: &Node, busy: &mpsc::Receiver<()>) -> Result<()> {
    let to = to.changes().local_public_key().unwrap().peer_id();
    let message = VoiceControl::Join { call: [7; 16] };
    futures_lite::future::block_on(from.changes().send_voice_control(to, &message))?;
    Ok(busy.recv_timeout(PATIENCE)?)
}

#[test]
fn a_removed_member_learns_of_it_while_busy() -> Result<()> {
    let pair = Pair::new()?;
    keep_busy(&pair.alice, &pair.bob, &pair.bob_busy)?;
    pair.alice.changes().remove_member(pair.bob_user)?;
    // Not meant for Bob anymore, although the connection is still there.
    let mut chat = Chat::open(pair.dir.join("a.db"))?;
    let channel = chat.channels()?[0].id;
    chat.send(channel, "without Bob", None, &[])?;
    pair.alice.changes().wake();

    let bob = pair.bob.changes();
    assert!(
        wait_until(PATIENCE, || bob.local_user_id().is_none()),
        "Bob never learned that he was removed"
    );
    assert!(wait_until(PATIENCE, || {
        pair.alice.changes().online_peers().is_empty() && bob.online_peers().is_empty()
    }));
    let bobs = Chat::open(pair.dir.join("b.db"))?;
    assert!(bobs.history(bobs.channels()?[0].id, None, 10)?.is_empty());
    drop((chat, bobs));
    pair.close();
    Ok(())
}

#[test]
fn a_member_who_leaves_is_gone_for_busy_members_too() -> Result<()> {
    let pair = Pair::new()?;
    keep_busy(&pair.bob, &pair.alice, &pair.alice_busy)?;
    let left = Instant::now();
    pair.bob.changes().leave_workspace()?;

    let alice = pair.alice.changes();
    assert!(
        wait_until(PATIENCE, || {
            alice.workspace_state().unwrap().active_members().len() == 1
        }),
        "Alice never learned that Bob left"
    );
    // Both hang up once the news is read, without waiting for a timeout.
    assert!(wait_until(PATIENCE, || {
        alice.online_peers().is_empty() && pair.bob.changes().online_peers().is_empty()
    }));
    assert!(left.elapsed() < BUSY * 2 + Duration::from_millis(900));
    pair.close();
    Ok(())
}
