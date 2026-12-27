use anyhow::Result;
use duplex_chat::Chat;
use duplex_core::{PeerId, Uuid};
use duplex_governance::{Action, Ledger};
use duplex_sync::{
    Identity, IncomingScreenFrame, Node, Runtime, ScreenOut, ScreenOutEvent, VoiceControl,
};
use std::{
    fs,
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
mod common;
use common::{ThreadRuntime, wait_until};

const CALL: [u8; 16] = [7; 16];
const WAIT: Duration = Duration::from_secs(8);

/// Forwards between two addresses like a link that takes `bits` per second from the dialer,
/// holds 64 KB and drops what does not fit. Returns where to dial.
fn slow_link(to: SocketAddr, bits: usize) -> Result<SocketAddr> {
    let (near, far) = (UdpSocket::bind("127.0.0.1:0")?, UdpSocket::bind("127.0.0.1:0")?);
    let addr = near.local_addr()?;
    let (back, back_near) = (far.try_clone()?, near.try_clone()?);
    let dialer: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    let from = dialer.clone();
    let queued = Arc::new(AtomicUsize::new(0));
    let (send, packets) = mpsc::channel::<(Instant, Vec<u8>)>();
    let waiting = queued.clone();
    std::thread::spawn(move || {
        let mut buf = [0; 2048];
        loop {
            // Windows reports a peer that closed its socket as an error here.
            let Ok((n, addr)) = near.recv_from(&mut buf) else {
                continue;
            };
            *from.lock().unwrap() = Some(addr);
            if waiting.load(Ordering::SeqCst) + n <= 64 * 1024 {
                waiting.fetch_add(n, Ordering::SeqCst);
                if send.send((Instant::now(), buf[..n].to_vec())).is_err() {
                    return;
                }
            }
        }
    });
    std::thread::spawn(move || {
        let mut free = Instant::now();
        for (arrived, packet) in packets {
            // Not from now on: sleeping too long, as busy machines do, must not slow the link.
            free = free.max(arrived)
                + Duration::from_secs_f64(packet.len() as f64 * 8. / bits as f64);
            std::thread::sleep(free.saturating_duration_since(Instant::now()));
            queued.fetch_sub(packet.len(), Ordering::SeqCst);
            let _ = far.send_to(&packet, to);
        }
    });
    std::thread::spawn(move || {
        let mut buf = [0; 2048];
        loop {
            if let Ok(n) = back.recv(&mut buf)
                && let Some(dialer) = *dialer.lock().unwrap()
            {
                let _ = back_near.send_to(&buf[..n], dialer);
            }
        }
    });
    Ok(addr)
}

/// Alice and Bob, connected directly.
struct Pair {
    root: PathBuf,
    alice: Arc<Node>,
    bob: Arc<Node>,
    alice_id: PeerId,
    bob_id: PeerId,
}

impl Pair {
    fn connect() -> Result<Self> {
        Self::connect_over(Ok)
    }

    /// Alice dials what `link` makes of Bob's address.
    fn connect_over(link: impl FnOnce(SocketAddr) -> Result<SocketAddr>) -> Result<Self> {
        let root = std::env::temp_dir().join(format!("duplex-screen-{}", Uuid::new_v4()));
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
        let (alice_id, bob_id) = (alice.public_key().peer_id(), bob.public_key().peer_id());
        let bind = |name: &str, identity| -> Result<Arc<Node>> {
            let path = root.join(name);
            Chat::open(&path)?.adopt_workspace(&ledger, "")?;
            let node = Node::bind("127.0.0.1:0".parse()?, identity, path, rt.clone(), |_| {})?;
            rt.spawn(Box::pin(node.clone().listen()));
            Ok(node)
        };
        let (alice, bob) = (bind("a.db", alice)?, bind("b.db", bob)?);
        let (addr, pin) = (
            link(bob.address()?)?,
            bob.changes().local_public_key().unwrap().pin(),
        );
        let dialer = alice.clone();
        rt.spawn(Box::pin(async move {
            let _ = dialer.connect(addr, pin).await;
        }));
        assert!(
            wait_until(WAIT, || alice.changes().online(bob_id)
                && bob.changes().online(alice_id)),
            "never connected"
        );
        Ok(Self {
            root,
            alice,
            bob,
            alice_id,
            bob_id,
        })
    }

    /// Everything of Alice's screen that reaches Bob.
    fn watch(&self) -> Arc<Mutex<Vec<IncomingScreenFrame>>> {
        let frames: Arc<Mutex<Vec<IncomingScreenFrame>>> = Arc::default();
        let sink = frames.clone();
        self.bob
            .changes()
            .set_screen_frame_sink(Some(Arc::new(move |frame| {
                sink.lock().unwrap().push(frame);
            })));
        frames
    }

    fn share(&self) -> (ScreenOut, Arc<Mutex<Vec<ScreenOutEvent>>>) {
        let events: Arc<Mutex<Vec<ScreenOutEvent>>> = Arc::default();
        let log = events.clone();
        let out = self
            .alice
            .changes()
            .screen_out(CALL, Arc::new(move |event| log.lock().unwrap().push(event)));
        (out, events)
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        self.alice.close();
        self.bob.close();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn payload(seq: u32, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u32 ^ seq) as u8).collect()
}

fn seqs(frames: &Mutex<Vec<IncomingScreenFrame>>) -> Vec<u32> {
    let mut seqs: Vec<u32> = frames.lock().unwrap().iter().map(|f| f.seq).collect();
    seqs.sort_unstable();
    seqs
}

#[test]
fn a_viewer_gets_whole_frames_from_a_keyframe_on_until_they_stop() -> Result<()> {
    let pair = Pair::connect()?;
    let frames = pair.watch();
    let (out, events) = pair.share();
    out.send(0, true, payload(0, 10).into());
    out.set_viewers(vec![pair.bob_id]);
    // Of no use without the keyframe before it, which nobody watched.
    out.send(1, false, payload(1, 10).into());
    assert!(
        wait_until(WAIT, || events
            .lock()
            .unwrap()
            .contains(&ScreenOutEvent::NeedsKeyframe)),
        "a viewer who waits asks for a keyframe"
    );
    assert!(seqs(&frames).is_empty());

    // The keyframe takes far more than one flow control window.
    let sizes = [3_000_000, 900, 40_000, 1];
    for (seq, len) in (2..).zip(sizes) {
        out.send(seq, seq == 2, payload(seq, len).into());
        std::thread::sleep(Duration::from_millis(20));
    }
    // Call control gets through while frames are on their way.
    let watch = VoiceControl::Watch {
        call: CALL,
        on: true,
    };
    futures_lite::future::block_on(
        pair.alice.changes().send_voice_control(pair.bob_id, &watch),
    )?;
    assert!(wait_until(WAIT, || {
        let controls = pair.bob.changes().take_voice_controls();
        controls.iter().any(|c| c.control == watch)
    }));
    assert!(wait_until(WAIT, || seqs(&frames) == [2, 3, 4, 5]));
    for frame in frames.lock().unwrap().drain(..) {
        assert_eq!((frame.peer, frame.call), (pair.alice_id, CALL));
        assert_eq!(frame.keyframe, frame.seq == 2);
        let len = sizes[frame.seq as usize - 2];
        assert!(frame.payload == payload(frame.seq, len), "{} changed", frame.seq);
    }

    out.set_viewers(Vec::new());
    out.send(6, true, payload(6, 10).into());
    std::thread::sleep(Duration::from_millis(300));
    assert!(seqs(&frames).is_empty());

    // Watching again starts over from the next keyframe.
    out.set_viewers(vec![pair.bob_id]);
    out.send(7, false, payload(7, 10).into());
    out.send(8, true, payload(8, 10).into());
    out.send(9, false, payload(9, 10).into());
    assert!(wait_until(WAIT, || seqs(&frames) == [8, 9]));
    Ok(())
}

#[test]
fn frames_nobody_wants_are_refused_and_a_gap_waits_for_a_keyframe() -> Result<()> {
    let pair = Pair::connect()?;
    let (out, events) = pair.share();
    out.set_viewers(vec![pair.bob_id]);
    // Bob has no sink: he does not watch.
    out.send(0, true, payload(0, 500_000).into());
    let asked = || events.lock().unwrap().len();
    assert!(wait_until(WAIT, || asked() > 0));

    let frames = pair.watch();
    out.send(1, false, payload(1, 10).into());
    out.send(2, true, payload(2, 10).into());
    assert!(wait_until(WAIT, || seqs(&frames) == [2]));
    // 3 went missing on the way here, so 4 cannot be shown.
    let before = asked();
    out.send(4, false, payload(4, 10).into());
    assert!(wait_until(WAIT, || asked() > before));
    out.send(5, true, payload(5, 10).into());
    assert!(wait_until(WAIT, || seqs(&frames) == [2, 5]));
    Ok(())
}

#[test]
fn a_slow_connection_lowers_the_bitrate_and_voice_still_gets_through() -> Result<()> {
    const LINK: usize = 3_000_000;
    let pair = Pair::connect_over(|bob| slow_link(bob, LINK))?;
    let frames = pair.watch();
    let voice: Arc<Mutex<Vec<(u32, Instant)>>> = Arc::default();
    let heard = voice.clone();
    pair.bob
        .changes()
        .set_voice_frame_sink(Some(Arc::new(move |frame| {
            heard.lock().unwrap().push((frame.seq, Instant::now()));
        })));
    let (out, events) = pair.share();
    out.set_viewers(vec![pair.bob_id]);

    // An encoder that would like 9 Mbit/s at 30 fps, next to a voice frame every 20 ms.
    let (mut limit, mut wants_keyframe, mut seq) = (None, true, 0);
    let mut spoken = Vec::new();
    let start = Instant::now();
    for tick in 0..1000u32 {
        let due = start + Duration::from_millis(10) * tick;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        for event in events.lock().unwrap().drain(..) {
            match event {
                ScreenOutEvent::NeedsKeyframe => wants_keyframe = true,
                ScreenOutEvent::BitrateLimit(l) => limit = l,
            }
        }
        if tick.is_multiple_of(2) {
            spoken.push(Instant::now());
            let _ = pair.alice.changes().send_voice_frame(
                pair.bob_id,
                CALL,
                spoken.len() as u32 - 1,
                &[1; 120],
            );
        }
        if tick.is_multiple_of(3) {
            let bits = limit.unwrap_or(9_000_000).min(9_000_000) as usize;
            let len = bits / 8 / 33 * if wants_keyframe { 5 } else { 1 };
            out.send(seq, wants_keyframe, vec![1; len].into());
            wants_keyframe = false;
            seq += 1;
        }
    }
    std::thread::sleep(Duration::from_millis(500));

    let limit = limit.expect("a limit") as usize;
    let seen = frames.lock().unwrap().len();
    let voice = voice.lock().unwrap();
    let mut delays: Vec<Duration> = voice
        .iter()
        .map(|&(seq, at)| at - spoken[seq as usize])
        .collect();
    delays.sort_unstable();
    let delay = |percent: usize| delays[(delays.len() - 1) * percent / 100];
    println!(
        "limit {limit}, {seen} of {seq} frames, voice {} of {}, delay {:?} / {:?} / {:?}",
        voice.len(),
        spoken.len(),
        delay(50),
        delay(95),
        delay(100)
    );
    assert!((LINK / 5..LINK * 5 / 4).contains(&limit), "{limit}");
    assert!(seen > seq as usize / 3, "{seen} of {seq} frames");
    assert!(voice.len() > spoken.len() * 9 / 10, "{} heard", voice.len());
    assert!(delay(95) < Duration::from_millis(400), "{:?}", delay(95));
    Ok(())
}

/// A file takes whatever the screen leaves over, instead of holding it up until it is done.
#[test]
fn a_file_on_its_way_does_not_stop_the_screen() -> Result<()> {
    let pair = Pair::connect_over(|bob| slow_link(bob, 6_000_000))?;
    let folder = pair.root.join("project");
    fs::create_dir(&folder)?;
    let big = payload(1, 40_000_000);
    fs::write(folder.join("big.bin"), &big)?;
    let mut chat = Chat::open(pair.root.join("a.db"))?;
    chat.create_project_with_badge("Renderer", "Core")?;
    let project = chat.project_by_name("Renderer")?.unwrap().id;
    chat.set_project_dir(project, Some(&folder.to_string_lossy()))?;
    let scan = duplex_files::scan_directory(&folder, &duplex_files::IgnoreRules::default())?;
    chat.sync_local_scan(project, &scan)?;

    let store = duplex_files::Store::new(pair.root.join("fetched"));
    let (hash, size) = (duplex_files::hash_bytes(&big), big.len() as u64);
    let (changes, alice) = (pair.bob.changes(), pair.alice_id);
    let started = Arc::new(AtomicUsize::new(0));
    let seen = started.clone();
    ThreadRuntime.spawn(Box::pin(async move {
        let progress = |p| {
            if let duplex_sync::Progress::Started(_) = p {
                seen.store(1, Ordering::SeqCst);
            }
        };
        let _ = changes
            .fetch_with_progress(&store, alice, hash, size, progress)
            .await;
    }));
    assert!(wait_until(WAIT, || started.load(Ordering::SeqCst) == 1));
    std::thread::sleep(Duration::from_secs(1));

    let frames = pair.watch();
    let (out, _events) = pair.share();
    out.set_viewers(vec![pair.bob_id]);
    // About 1.6 Mbit/s of screen.
    const FRAMES: u32 = 90;
    for seq in 0..FRAMES {
        out.send(seq, seq % 30 == 0, vec![1; 6_000].into());
        std::thread::sleep(Duration::from_millis(33));
    }
    std::thread::sleep(Duration::from_millis(500));
    let seen = frames.lock().unwrap().len();
    println!("{seen} of {FRAMES} frames next to a file");
    assert!(seen > FRAMES as usize * 3 / 4, "{seen} of {FRAMES} frames");
    Ok(())
}
