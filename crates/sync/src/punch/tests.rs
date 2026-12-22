use super::{discovery::Candidates, *};
use crate::{Identity, Node, PeerRoute, Runtime};
use anyhow::Result;
use duplex_chat::Chat;
use duplex_governance::{Action, Ledger};
use duplex_storage::WorkspaceStore;
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[path = "../../tests/common/mod.rs"]
mod common;
use common::{ThreadRuntime, start_relay, wait_until};

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn demultiplexes_batched_checks_manual_and_coalesced_direct_packets() -> Result<()> {
    let paths = Paths::new(Arc::new(Async::new(UdpSocket::bind("127.0.0.1:0")?)?));
    let addr = "192.0.2.9:48500".parse()?;
    let virtual_addr = "198.18.0.1:47838".parse()?;
    let pin = blake3::hash(b"test");
    let tag = [3; 12];
    let (registration, incoming) = paths.register(pin, virtual_addr, tag);
    let packet = |kind: &[u8], body: &[u8]| [kind, &tag, body].concat();
    let check = packet(CHECK, b"check");
    let first = packet(DATA, b"long packet");
    let last = packet(DATA, b"short");
    let meta = |len| RecvMeta {
        addr,
        len,
        stride: len,
        ..Default::default()
    };
    assert!(paths.receive(&first, &mut meta(first.len())).is_none());
    registration.select(Some(addr));
    let mut spoof = meta(first.len());
    spoof.addr.set_port(48501);
    assert!(paths.receive(&first, &mut spoof).is_none());
    let mut buffers = [[0u8; 128]; 3];
    buffers[0][..check.len()].copy_from_slice(&check);
    buffers[1][..6].copy_from_slice(b"manual");
    buffers[2][..first.len()].copy_from_slice(&first);
    buffers[2][first.len()..first.len() + last.len()].copy_from_slice(&last);
    let mut bufs = buffers.each_mut().map(|buf| IoSliceMut::new(buf));
    let mut metadata = [meta(check.len()), meta(6), meta(first.len() + last.len())];
    metadata[2].stride = first.len();
    assert_eq!(paths.filter(&mut bufs, &mut metadata, 3), 2);
    assert_eq!(incoming.try_recv()?, (addr, b"check".to_vec()));
    assert_eq!(metadata[0].addr, addr);
    assert_eq!(&bufs[0][..metadata[0].len], b"manual");
    assert_eq!(metadata[1].addr, virtual_addr);
    assert_eq!(metadata[1].stride, b"long packet".len());
    assert_eq!(&bufs[1][..metadata[1].len], b"long packetshort");
    let (next, _) = paths.register(pin, virtual_addr, [4; 12]);
    next.select(Some(addr));
    drop(registration);
    assert!(paths.receive(&first, &mut meta(first.len())).is_none());
    assert_eq!(paths.direct(pin), Some(addr));
    drop(next);
    assert_eq!(paths.direct(pin), None);
    Ok(())
}

/// Two port-restricted NATs. Each outbound packet appears at the other peer
/// with a different source port. Inbound traffic is dropped until both peers
/// have sent to the other's public port. Neither private address is reachable.
fn gateways(nodes: [&Node; 2], rt: &dyn Runtime) -> Result<Arc<AtomicBool>> {
    let hosts = [nodes[0].address()?, nodes[1].address()?];
    let socket = || UdpSocket::bind("127.0.0.1:0");
    let private = [socket()?, socket()?];
    let ports = [
        Arc::new(Async::new(socket()?)?),
        Arc::new(Async::new(socket()?)?),
    ];
    let open = Arc::new([AtomicBool::new(false), AtomicBool::new(false)]);
    let blocked = Arc::new(AtomicBool::new(false));
    for i in 0..2 {
        let paths = &nodes[i].router.paths;
        assert!(wait_until(WAIT, || {
            let idle = paths.binding.lock().unwrap().is_none();
            idle && paths.local.read().unwrap().is_some()
        }));
        *paths.local.write().unwrap() = Some(Candidates {
            host: private[i].local_addr()?,
            mapped: Some(ports[i].get_ref().local_addr()?),
        });
        let incoming = ports[1 - i].clone();
        let outgoing = ports[i].clone();
        let open = open.clone();
        let blocked = blocked.clone();
        rt.spawn(Box::pin(async move {
            let mut buf = [0; 2048];
            while let Ok((n, source)) = incoming.recv_from(&mut buf).await {
                if source != hosts[i] || blocked.load(Ordering::SeqCst) {
                    continue;
                }
                open[i].store(true, Ordering::SeqCst);
                if open[1 - i].load(Ordering::SeqCst) {
                    let _ = outgoing.send_to(&buf[..n], hosts[1 - i]).await;
                }
            }
        }));
    }
    Ok(blocked)
}

#[test]
fn punches_mapped_ports_and_recovers_from_udp_loss() -> Result<()> {
    exercise_routes(false)
}

#[test]
fn blocked_udp_defers_sync_then_relays_and_upgrades() -> Result<()> {
    exercise_routes(true)
}

fn exercise_routes(start_blocked: bool) -> Result<()> {
    let root = std::env::temp_dir().join(format!("duplex-nat-{}", duplex_core::Uuid::new_v4()));
    fs::create_dir_all(&root)?;
    let rt: Arc<dyn Runtime> = Arc::new(ThreadRuntime);
    let relay = start_relay(rt.clone())?;
    let alice = Identity::load(&root.join("alice.pk8"))?;
    let bob = Identity::load(&root.join("bob.pk8"))?;
    let b_pin = bob.fingerprint();
    let (a_peer, b_peer) = (alice.public_key().peer_id(), bob.public_key().peer_id());
    // Shared ledger with both route keys bound before adoption, so relay
    // routes exist before the first connection.
    for (name, byte) in [("alice.db", 1u8), ("bob.db", 2u8)] {
        let path = root.join(name);
        Chat::open(&path)?;
        WorkspaceStore::open_existing(&path)?.rendezvous_seed([byte; 32])?;
    }
    let mut ledger = Ledger::create_genesis(
        alice.signer(),
        duplex_core::Uuid::new_v4(),
        "Team",
        "Alice",
        "Desktop",
    )?;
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
    ledger.append(
        bob.signer(),
        Action::BindRoute {
            device: bob.public_key(),
            key: crate::rendezvous::RouteKey::new([2; 32])?.public,
        },
    )?;
    ledger.append(
        alice.signer(),
        Action::BindRoute {
            device: alice.public_key(),
            key: crate::rendezvous::RouteKey::new([1; 32])?.public,
        },
    )?;
    for name in ["alice.db", "bob.db"] {
        Chat::open(root.join(name))?.adopt_workspace(&ledger, "")?;
    }
    let bind = |name, id| {
        Node::bind_with_options(
            "127.0.0.1:0".parse()?,
            id,
            Some(relay.clone()),
            None,
            root.join(name),
            rt.clone(),
            |_| {},
        )
    };
    let a = bind("alice.db", alice)?;
    let b = bind("bob.db", bob)?;
    assert!(wait_until(WAIT, || a.relay_connected() && b.relay_connected()));
    let blocked = gateways([&a, &b], rt.as_ref())?;
    blocked.store(true, Ordering::SeqCst);
    rt.spawn(Box::pin(b.clone().listen()));
    let client = a.clone();
    rt.spawn(Box::pin(async move {
        let _ = client
            .connect(client.router.virtual_addr(b_pin), b_pin)
            .await;
    }));
    let both = |route| {
        a.changes.peer_route(b_peer) == Some(route) && b.changes.peer_route(a_peer) == Some(route)
    };
    assert!(
        wait_until(WAIT, || [&a, &b].iter().all(|node| !node
            .router
            .paths
            .table
            .read()
            .unwrap()
            .sessions
            .is_empty())),
        "both peers must start ICE"
    );
    assert!(
        !wait_until(Duration::from_millis(400), || a.changes.online(b_peer)
            || b.changes.online(a_peer)),
        "workspace sync started before ICE completed or timed out"
    );
    if start_blocked {
        assert!(
            wait_until(WAIT, || both(PeerRoute::Relay)),
            "initial relay fallback failed"
        );
    } else {
        blocked.store(false, Ordering::SeqCst);
        assert!(
            wait_until(WAIT, || both(PeerRoute::Direct)),
            "failed to punch mapped ports"
        );
    }
    let session_id = || a.changes.peers.connections.read().unwrap()[&b_peer][0].stable_id();
    let initial = session_id();
    let mut db = Chat::open(&a.path)?;
    let channel = db.channels()?[0].id;
    let mut send = |body, timeout| -> Result<()> {
        let id = db.send(channel, body, None, &[])?;
        a.changes.wake();
        assert!(
            wait_until(timeout, || {
                let recipient = Chat::open(&b.path).unwrap();
                recipient
                    .history(recipient.channels().unwrap()[0].id, None, 10)
                    .unwrap()
                    .iter()
                    .any(|message| message.id == id && message.body == body)
            }),
            "sync failed for {body}"
        );
        Ok(())
    };
    if start_blocked {
        send("initial fallback", WAIT)?;
    } else {
        send("over mapped UDP", WAIT)?;
        blocked.store(true, Ordering::SeqCst);
        send("in flight when UDP fails", Duration::from_secs(15))?;
        assert!(
            wait_until(WAIT, || both(PeerRoute::Relay)),
            "lost UDP path did not fall back to the relay"
        );
        send("over relay after UDP failure", WAIT)?;
    }
    for node in [&a, &b] {
        *node.router.paths.local.write().unwrap() = Some(Candidates {
            host: node.address()?,
            mapped: None,
        });
    }
    assert!(
        wait_until(Duration::from_secs(8), || both(PeerRoute::Direct)),
        "new candidates were ignored"
    );
    send("over the new path", WAIT)?;
    assert_eq!(session_id(), initial);
    a.close();
    b.close();
    drop(db);
    let _ = fs::remove_dir_all(root);
    Ok(())
}
