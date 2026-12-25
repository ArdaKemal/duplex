use super::*;
use duplex_chat::{Attachment, Chat, ChatImage};
use duplex_core::{ChannelId, PeerId, Uuid};
use duplex_governance::{Action, Ledger};
use duplex_sync::{LiveDocument, Operation, PeerActivity, Replacement, Selection, Update};
use gpui::Task;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(8);

/// Alice and Bob in one workspace. Bob listens, Alice connects to him when a test says so.
struct Pair {
    alice: Chat,
    bob: Chat,
    alice_general: ChannelId,
    bob_general: ChannelId,
    alice_node: Arc<Node>,
    bob_node: Arc<Node>,
    /// One message for every time the chat has to be shown again.
    alice_news: async_channel::Receiver<()>,
    bob_news: async_channel::Receiver<()>,
    listening: Option<Task<()>>,
    rt: Arc<GpuiRuntime>,
    _lifetime: async_channel::Sender<()>,
    executor: BackgroundExecutor,
    foreground: gpui::ForegroundExecutor,
    dir: tempfile::TempDir,
}

fn bind(
    dir: &Path,
    name: &str,
    rt: &Arc<GpuiRuntime>,
) -> Result<(Arc<Node>, async_channel::Receiver<()>)> {
    let (tx, news) = async_channel::unbounded();
    let node = Node::bind(
        "127.0.0.1:0".parse()?,
        Identity::load(&dir.join(format!("{name}.key")))?,
        dir.join(format!("{name}.db")),
        rt.clone(),
        move |update| {
            if update == Update::Chat {
                let _ = tx.try_send(());
            }
        },
    )?;
    Ok((node, news))
}

impl Pair {
    fn new() -> Result<Self> {
        let (executor, foreground) = crate::test_executors();
        let (_lifetime, stop) = async_channel::bounded(1);
        let rt = Arc::new(GpuiRuntime(executor.clone(), stop));
        let dir = tempfile::tempdir()?;
        let a = Identity::load(&dir.path().join("a.key"))?;
        let b = Identity::load(&dir.path().join("b.key"))?;
        let mut ledger =
            Ledger::create_genesis(a.signer(), Uuid::new_v4(), "Team", "Alice", "Desktop")?;
        ledger.append(
            a.signer(),
            Action::PublishInvite {
                invite_id: [0; 16],
                code_hash: [0; 32],
                expires_at: None,
                max_uses: None,
            },
        )?;
        ledger.append(
            a.signer(),
            Action::AcceptMember {
                member: b.public_key(),
                display_name: "Bob".into(),
                device_name: "Desktop".into(),
                invite_id: [0; 16],
            },
        )?;
        let mut alice = Chat::open(dir.path().join("a.db"))?;
        let mut bob = Chat::open(dir.path().join("b.db"))?;
        alice.adopt_workspace(&ledger, "")?;
        bob.adopt_workspace(&ledger, "")?;
        let (bob_node, bob_news) = bind(dir.path(), "b", &rt)?;
        let (alice_node, alice_news) = bind(dir.path(), "a", &rt)?;
        let listening = Some(executor.spawn(bob_node.clone().listen()));
        Ok(Self {
            alice_general: alice.channels()?[0].id,
            bob_general: bob.channels()?[0].id,
            alice,
            bob,
            alice_node,
            bob_node,
            alice_news,
            bob_news,
            listening,
            rt,
            _lifetime,
            executor,
            foreground,
            dir,
        })
    }

    fn connect(&self) -> Result<Task<Result<()>>> {
        let (alice, addr) = (self.alice_node.clone(), self.bob_node.address()?);
        let bob = Identity::load(&self.dir.path().join("b.key"))?.fingerprint();
        let session = async move { alice.connect(addr, bob).await };
        Ok(self.executor.spawn(session))
    }

    /// Alice as Bob knows her, once they are connected.
    fn meet(&self) -> PeerId {
        self.until("connection", || Ok(!self.bob_node.changes().online_peers().is_empty()));
        self.bob_node.changes().online_peers()[0]
    }

    fn restart_alice(&mut self) -> Result<()> {
        (self.alice_node, self.alice_news) = bind(self.dir.path(), "a", &self.rt)?;
        Ok(())
    }

    fn run<T>(&self, what: &str, work: impl Future<Output = T>) -> T {
        self.foreground
            .block_with_timeout(PATIENCE, work)
            .unwrap_or_else(|_| panic!("Timed out: {what}"))
    }

    fn until(&self, what: &str, mut done: impl FnMut() -> Result<bool>) {
        let deadline = Instant::now() + PATIENCE;
        while !done().unwrap() {
            assert!(Instant::now() < deadline, "Timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn close(mut self) {
        self.alice_node.close();
        self.bob_node.close();
        let listening = self.listening.take().unwrap();
        self.run("closing", listening);
    }
}

#[test]
fn quitting_is_noticed_right_away() -> Result<()> {
    let pair = Pair::new()?;
    let session = pair.connect()?;
    pair.meet();
    pair.run("goodbye", pair.alice_node.clone().shutdown());
    assert!(pair.run("end of session", session).is_err());
    let changes = pair.bob_node.changes();
    pair.until("offline", || Ok(changes.online_peers().is_empty()));
    pair.close();
    Ok(())
}

#[test]
fn messages_and_typing_reach_members_only() -> Result<()> {
    let mut pair = Pair::new()?;
    let key = pair.dir.path().join("a.key");
    let alice_pin = Identity::load(&key)?.fingerprint();
    assert_eq!(alice_pin, Identity::load(&key)?.fingerprint());
    let first = pair
        .alice
        .send(pair.alice_general, "before connect", None, &[])?;
    let session = pair.connect()?;
    pair.run("first message", pair.bob_news.recv())?;
    let received = pair.bob.history(pair.bob_general, None, 10)?.remove(0);
    assert_eq!(received.id, first);
    let alice = pair.meet();
    assert_eq!(received.author, alice);

    let typing = pair.bob_node.changes();
    pair.run(
        "typing",
        pair.alice_node.changes().set_typing(pair.alice_general, true),
    );
    pair.until("typing", || {
        Ok(typing.typing(pair.alice_general).contains(&alice))
    });
    pair.run(
        "typing",
        pair.alice_node.changes().set_typing(pair.alice_general, false),
    );
    pair.until("end of typing", || {
        Ok(typing.typing(pair.alice_general).is_empty())
    });

    assert!(pair.bob.edit(first, "spoof").is_err());
    pair.bob
        .send(pair.bob_general, "reply", Some(first), &[])?;
    pair.bob_node.changes().wake();
    pair.run("reply", pair.alice_news.recv())?;
    let rows = pair.alice.history(pair.alice_general, None, 10)?;
    assert_eq!(rows[0].reply, Some(first));
    pair.alice.edit(first, "after connect")?;
    pair.alice_node.changes().wake();
    pair.run("edit", pair.bob_news.recv())?;
    let rows = pair.bob.history(pair.bob_general, None, 10)?;
    assert_eq!(rows[1].body, "after connect");

    let (outsider, _) = bind(pair.dir.path(), "c", &pair.rt)?;
    let bob = Identity::load(&pair.dir.path().join("b.key"))?.fingerprint();
    let addr = pair.bob_node.address()?;
    assert!(pair.run("refusal", outsider.connect(addr, bob)).is_err());
    outsider.close();
    pair.alice_node.close();
    let _ = pair.run("end of session", session);
    pair.close();
    Ok(())
}

#[test]
fn attachments_resume_and_can_come_from_anyone_who_has_them() -> Result<()> {
    let mut pair = Pair::new()?;
    let data: Vec<u8> = (0..4_000_000).map(|i| (i % 251) as u8).collect();
    let source = pair.dir.path().join("sample.bin");
    fs::write(&source, &data)?;
    let (hash, size) = pair.alice.files.import(&source)?;
    fs::write(&source, b"changed since sharing")?;
    let message = pair.alice.send(
        pair.alice_general,
        "a file",
        None,
        &[Attachment {
            name: "sample.bin".into(),
            size,
            hash,
        }],
    )?;
    let session = pair.connect()?;
    pair.run("message", pair.bob_news.recv())?;
    let received = pair.bob.history(pair.bob_general, None, 10)?.remove(0);
    assert_eq!(received.attachments[0].hash, hash);
    let alice = pair.meet();
    let files = pair.bob_node.changes();
    pair.run("probe", files.probe_sources(&[hash]));
    assert!(files.available(alice, hash));
    assert!(
        !pair.bob.files.contains(hash, size),
        "Availability must not transfer contents"
    );

    // Alice disappears in the middle of the transfer.
    let (signal, starts) = async_channel::unbounded();
    let (store, transfers) = (pair.bob.files.clone(), files.clone());
    let node = pair.alice_node.clone();
    let download = pair.executor.spawn(async move {
        let mut stopped = false;
        transfers
            .fetch_with_progress(&store, alice, hash, size, |p| match p {
                duplex_sync::Progress::Bytes(_) if !stopped => {
                    stopped = true;
                    node.close();
                }
                duplex_sync::Progress::Started(n) => {
                    signal.try_send(n).unwrap();
                }
                _ => {}
            })
            .await
    });
    assert_eq!(pair.run("download", starts.recv())?, 0);
    let _ = pair.run("end of session", session);
    pair.restart_alice()?;
    let session = pair.connect()?;
    let offset = pair.run("resumed download", starts.recv())?;
    assert!(offset > 0 && offset < size);
    pair.run("rest of the download", download)?;
    let dest = pair.dir.path().join("saved.bin");
    pair.bob.files.save(hash, size, &dest)?;
    assert_eq!(fs::read(dest)?, data);

    let image = b"\x89PNG\r\n\x1a\nimage-data";
    let (img_hash, img_size) = pair
        .alice
        .images(pair.alice_general)
        .import_reader(image.as_slice())?;
    pair.alice.send_message(
        pair.alice_general,
        "",
        None,
        &[],
        &[ChatImage {
            format: "png".into(),
            size: img_size,
            hash: *img_hash.as_bytes(),
        }],
    )?;
    pair.alice_node.changes().wake();
    pair.until("image message", || {
        Ok(pair.bob.history(pair.bob_general, None, 10)?.len() == 2)
    });
    let images = pair.bob.images(pair.bob_general);
    assert!(!images.contains(img_hash, img_size));
    pair.run("image", files.fetch(&images, alice, img_hash, img_size))?;
    assert_eq!(fs::read(images.path(img_hash))?, image);

    // Bob has both by now, so Alice can get them from him although whoever sent them
    // is not connected.
    let replica = pair.alice_node.changes();
    let offline = PeerId::generate();
    assert!(!replica.available(offline, hash));
    pair.run("probe", replica.probe_sources(&[hash, img_hash]));
    let extra = duplex_files::Store::new(pair.dir.path().join("extra-cache"));
    for (hash, size, bytes) in [(hash, size, &data[..]), (img_hash, img_size, image)] {
        assert!(replica.available(offline, hash));
        pair.run("copy", replica.fetch_available(&extra, offline, hash, size))?;
        assert_eq!(fs::read(extra.path(hash))?, bytes);
    }

    // What is here already needs nobody, and what was deleted is not handed out anymore.
    pair.alice_node.close();
    let _ = pair.run("end of session", session);
    pair.run(
        "cached file",
        Changes::default().fetch(&pair.bob.files, alice, hash, size),
    )?;
    pair.alice.delete(message)?;
    pair.restart_alice()?;
    let _session = pair.connect()?;
    pair.until("deletion", || {
        let rows = pair.bob.history(pair.bob_general, None, 10)?;
        Ok(rows.len() == 2 && rows[1].deleted.is_some())
    });
    pair.meet();
    let fresh = duplex_files::Store::new(pair.dir.path().join("empty"));
    assert!(
        pair.run("refusal", files.fetch(&fresh, alice, hash, size))
            .is_err()
    );
    pair.close();
    Ok(())
}

#[test]
fn project_files_stay_lazy_and_renames_are_followed() -> Result<()> {
    let mut pair = Pair::new()?;
    let _session = pair.connect()?;
    let alice = pair.meet();
    let folder = pair.dir.path().join("proj_a");
    fs::create_dir(&folder)?;
    let text = "fn hello() {\n    println!(\"v1\");\n}\n";
    fs::write(folder.join("main.rs"), text)?;
    pair.alice.set_workspace_name("Acme Corp")?;
    pair.alice.create_project_with_badge("Renderer", "Core")?;
    let shared = pair.alice.project_by_name("Renderer")?.unwrap().id;
    pair.alice
        .set_project_dir(shared, Some(&folder.to_string_lossy()))?;
    let scan = || duplex_files::scan_directory(&folder, &duplex_files::IgnoreRules::default());
    assert_eq!(pair.alice.sync_local_scan(shared, &scan()?)?, 1);
    pair.alice_node.changes().wake();
    pair.until("project metadata", || {
        let Some(p) = pair.bob.project_by_name("Renderer")? else {
            return Ok(false);
        };
        Ok(pair.bob.workspace_name()? == "Acme Corp"
            && p.badge == "Core"
            && pair.bob.project_files(p.id)?.len() == 1)
    });
    let project = pair.bob.project_by_name("Renderer")?.unwrap();
    let file = pair.bob.project_files(project.id)?.remove(0);
    assert_eq!(file.path, "main.rs");
    assert!(!file.cached, "Contents must stay lazy until requested");

    // Comes straight from the folder that Alice linked.
    let files = pair.bob_node.changes();
    pair.run(
        "project file",
        files.fetch(&pair.bob.files, alice, file.hash, file.size),
    )?;
    assert_eq!(fs::read_to_string(pair.bob.files.path(file.hash))?, text);

    // A renamed file is renamed on the other side as well, without fetching it again.
    let copy = std::path::PathBuf::from(project.root_dir.unwrap());
    duplex_files::apply_atomic_bytes(&copy, "main.rs", text.as_bytes(), file.hash, None, false)?;
    pair.bob.mark_file_synced(project.id, "main.rs", file.hash)?;
    fs::create_dir(folder.join("src"))?;
    fs::rename(folder.join("main.rs"), folder.join("src/lib.rs"))?;
    assert_eq!(pair.alice.sync_local_scan(shared, &scan()?)?, 1);
    pair.alice_node.changes().wake();
    pair.until("rename", || {
        let files = pair.bob.project_files(project.id)?;
        Ok(files.iter().any(|f| f.path == "src/lib.rs" && f.cached))
    });
    assert!(!copy.join("main.rs").exists());
    assert_eq!(fs::read_to_string(copy.join("src/lib.rs"))?, text);
    pair.close();
    Ok(())
}

#[test]
fn live_edits_reach_only_those_who_have_the_file_open() -> Result<()> {
    let pair = Pair::new()?;
    let _session = pair.connect()?;
    let alice = pair.meet();
    let (sender, receiver) = (pair.alice_node.changes(), pair.bob_node.changes());
    pair.until("connection", || Ok(!sender.online_peers().is_empty()));
    let bob = sender.online_peers()[0];
    pair.run(
        "activity",
        sender.set_activity(PeerActivity {
            project: Some("Renderer".into()),
            open_file: None,
        }),
    );
    pair.until("project presence", || {
        Ok(receiver.project_peers("Renderer").contains(&alice))
    });

    let text = "fn hello() {\n    println!(\"v1\");\n}\n";
    let mut ours = LiveDocument::new(text)?;
    let mut theirs = LiveDocument::new(text)?;
    let change = ours.edit(&[Replacement {
        range: 0..0,
        insert: "// café\n".into(),
    }])?;
    let position = Selection { anchor: 3, head: 8 };
    let edit = ours.frame("Renderer", "main.rs", change, position);
    assert_eq!(pair.run("edit", sender.send_live_edit(&edit)), 0);
    assert!(receiver.drain_live_edits().is_empty());

    pair.run(
        "activity",
        receiver.set_activity(PeerActivity {
            project: Some("Renderer".into()),
            open_file: Some(("Renderer".into(), "main.rs".into())),
        }),
    );
    pair.until("open file", || {
        Ok(!sender.file_peers("Renderer", "main.rs").is_empty())
    });
    let receive = || {
        let mut edits = Vec::new();
        pair.until("live edit", || {
            edits = receiver.drain_live_edits();
            Ok(!edits.is_empty())
        });
        assert_eq!(edits.len(), 1);
        let incoming = edits.remove(0);
        assert_eq!(incoming.peer, alice);
        incoming.edit
    };
    assert_eq!(pair.run("edit", sender.send_live_edit(&edit)), 1);
    let received = receive();
    assert_eq!(received, edit);
    let change = theirs.receive(&received)?;
    assert_eq!(theirs.value(), ours.value());
    assert_eq!(theirs.resolve(&change.cursor.unwrap()), Some(position));

    let moved = Selection { anchor: 9, head: 9 };
    let cursor = ours.frame("Renderer", "main.rs", Operation::Cursor, moved);
    assert!(pair.run("cursor", sender.send_live_edit_to(bob, &cursor)));
    let cursor = theirs.receive(&receive())?;
    assert!(cursor.edits.is_empty());
    assert_eq!(theirs.resolve(&cursor.cursor.unwrap()), Some(moved));
    let other = ours.frame("Renderer", "unopened", Operation::Cursor, moved);
    assert!(!pair.run("cursor", sender.send_live_edit_to(bob, &other)));
    pair.close();
    Ok(())
}
