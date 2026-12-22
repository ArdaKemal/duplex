use anyhow::Result;
use duplex_chat::Chat;
use duplex_core::Uuid;
use duplex_governance::{Action, Ledger};
use duplex_sync::{Identity, Node, Runtime};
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
    ledger.append(
        alice.signer(),
        Action::PublishInvite {
            invite_id: [0; 16],
            code_hash: [0; 32],
            expires_at: None,
            max_uses: None,
        },
    )?;
    for id in [&bob, &carol] {
        ledger.append(
            alice.signer(),
            Action::AcceptMember {
                member: id.public_key(),
                display_name: "Member".into(),
                device_name: "Desktop".into(),
                invite_id: [0; 16],
            },
        )?;
    }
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
    let a = bind("a.db", alice)?;
    let b = bind("b.db", bob)?;
    let c = bind("c.db", carol)?;
    let connect = |from: &Arc<Node>, to: &Arc<Node>| -> Result<()> {
        let addr = to.address()?;
        let pin = to.changes().local_public_key().unwrap().pin();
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
    assert!(
        wait_until(wait, || dest.cursor(alice_id).unwrap() == middle.cursor(alice_id).unwrap()),
        "direct cursor {} did not catch up to indirect cursor {}",
        dest.cursor(alice_id).unwrap(),
        middle.cursor(alice_id).unwrap()
    );
    b.close();
    c.close();
    drop((source, middle, dest));
    let _ = fs::remove_dir_all(root);
    Ok(())
}
