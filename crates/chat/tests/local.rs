use duplex_chat::*;
use duplex_core::*;

fn file(name: &str) -> Attachment {
    Attachment {
        name: name.into(),
        size: 3,
        hash: blake3::hash(b"abc"),
    }
}

#[test]
fn reopen_history() -> Result<()> {
    let path = std::env::temp_dir().join(format!("duplex-{}.db", Uuid::new_v4()));
    let mut db = Chat::open(&path)?;
    let identity = (db.workspace(), db.peer());
    let main = db.channels()?[0].id;
    let first = db.send(main, "hello", None, &[file("a")])?;
    let second = db.send(main, "reply", Some(first), &[file("b")])?;
    db.edit(second, "updated")?;
    db.delete(first)?;
    assert!(db.edit(first, "restore").is_err());
    drop(db);
    let db = Chat::open(&path)?;
    assert_eq!(identity, (db.workspace(), db.peer()));
    assert_eq!(db.channels()?.len(), 1);
    let recent = db.history(main, None, 1)?;
    let m = &recent[0];
    assert_eq!(m.author, identity.1);
    assert_eq!(m.reply, Some(first));
    assert_eq!(m.body, "updated");
    assert!(m.edited.is_some());
    assert_eq!(m.attachments, [file("b")]);
    let older = db.history(main, Some(m.seq), 10)?;
    assert_eq!(older.len(), 1);
    assert!(
        older[0].deleted.is_some() && older[0].attachments.is_empty() && older[0].body.is_empty()
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
    Ok(())
}

#[test]
fn scopes_and_rollback() -> Result<()> {
    let mut db = Chat::open(":memory:")?;
    let project = db.create_project("Tools")?;
    assert!(db.create_project("tools").is_err());
    let channels = db.channels()?;
    assert_eq!(channels.len(), 2);
    assert!(channels.iter().all(|c| c.is_default));
    let extra = db.create_channel("Build")?;
    assert!(db.create_channel(" build ").is_err());
    let id = db.send(project, "", None, &[file("bench")])?;
    assert!(db.send(extra, "wrong", Some(id), &[]).is_err());
    assert!(
        db.send(extra, "partial", None, &[file("ok"), file("")])
            .is_err()
    );
    assert!(db.send(extra, " ", None, &[]).is_err());
    assert!(db.history(extra, None, 10)?.is_empty());
    Ok(())
}

fn catch_up(source: &Chat, target: &mut Chat) -> Result<()> {
    while let Some(change) = source.next_change(target.cursor(source.peer())?)? {
        target.apply(source.peer(), change)?;
    }
    Ok(())
}

#[test]
fn independent_peer_streams_resolve_replies_and_metadata() -> Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    let mut c = Chat::open(":memory:")?;
    a.create_project("Engine")?;
    let ch = a.create_channel("Bench")?;
    let parent = a.send(ch, "report", None, &[file("results")])?;
    catch_up(&a, &mut b)?;
    let reply = b.send(b.channels()?[1].id, "received", Some(parent), &[])?;
    catch_up(&b, &mut c)?;
    let channel = c.channels()?[1].id;
    assert_eq!(c.history(channel, None, 10)?[0].id, reply);
    catch_up(&a, &mut c)?;
    let rows = c.history(channel, None, 10)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].attachments, [file("results")]);
    assert_eq!(rows[1].reply, Some(parent));
    assert!(!c.apply(a.peer(), a.next_change(0)?.unwrap())?);
    assert!(c.delete(parent).is_err());
    Ok(())
}

#[test]
fn gaps_do_not_advance_cursor() -> Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    a.send(a.channels()?[0].id, "message", None, &[])?;
    assert!(b.apply(a.peer(), a.next_change(1)?.unwrap()).is_err());
    assert_eq!(b.cursor(a.peer())?, 0);
    catch_up(&a, &mut b)?;
    assert_eq!(b.cursor(a.peer())?, 2);
    Ok(())
}

#[test]
fn chat_images_metadata_replication_and_delete() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("duplex-img-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let mut a = Chat::open(dir.join("a.db"))?;
    let mut b = Chat::open(dir.join("b.db"))?;
    let ca = a.channels()?[0].id;
    let cb = b.channels()?[0].id;
    let payload = b"fake-png-bytes";
    let (hash, size) = a.images(ca).import_reader(payload.as_slice()).unwrap();
    let image = ChatImage {
        format: "png".into(),
        size,
        hash: *hash.as_bytes(),
    };
    let bad = ChatImage {
        format: "../png".into(),
        size,
        hash: *hash.as_bytes(),
    };
    assert!(a.send_message(ca, "", None, &[], &[bad]).is_err());
    let id = a.send_message(ca, "", None, &[], std::slice::from_ref(&image))?;
    let (store, shared_size) = a.shared_content(hash)?;
    assert_eq!(shared_size, size);
    assert!(store.contains(hash, size));
    assert!(store.path(hash).starts_with(dir.join("a.chat")));

    catch_up(&a, &mut b)?;
    let remote = b.history(cb, None, 10)?;
    assert_eq!(remote.len(), 1);
    assert_eq!(remote[0].images, [image]);
    assert!(!b.images(cb).contains(hash, size));
    assert!(b.open_shared_content(hash).is_err());
    b.images(cb).import_reader(payload.as_slice()).unwrap();
    assert!(b.open_shared_content(hash).is_ok());

    a.delete(id)?;
    assert!(a.shared_content(hash).is_err());
    catch_up(&a, &mut b)?;
    assert!(b.history(cb, None, 10)?[0].images.is_empty());
    assert!(b.open_shared_content(hash).is_err());

    drop((a, b));
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn workspace_badges_and_project_file_metadata_replication_and_conflicts() -> Result<()> {
    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let mut a = Chat::open(dir.join("a.db"))?;
    let mut b = Chat::open(dir.join("b.db"))?;

    a.set_workspace_name("Acme Engineering")?;
    a.create_project_with_badge("Engine", "Core")?;
    let proj_a = a.projects()?.into_iter().find(|p| p.name == "Engine").unwrap();
    let dir_a = proj_a.root_dir.as_deref().expect("Project folder must be auto-created on creation");
    assert!(std::path::Path::new(dir_a).is_dir());
    let h1 = blake3::hash(b"initial code");
    assert!(a.record_local_file(proj_a.id, "src/lib.rs", h1, 12, 100, false)?);
    // Recording identical state produces no duplicate change
    assert!(!a.record_local_file(proj_a.id, "src/lib.rs", h1, 12, 100, false)?);

    catch_up(&a, &mut b)?;
    assert_eq!(b.workspace_name()?, "Acme Engineering");
    let proj_b = b.projects()?.into_iter().find(|p| p.name == "Engine").unwrap();
    let dir_b = proj_b.root_dir.as_deref().expect("Project folder must be auto-created on replication");
    assert!(std::path::Path::new(dir_b).is_dir());
    assert_eq!(proj_b.badge, "Core");
    let files_b = b.project_files(proj_b.id)?;
    assert_eq!(files_b.len(), 1);
    assert_eq!(files_b[0].path, "src/lib.rs");
    assert_eq!(files_b[0].hash, h1);
    assert!(!files_b[0].cached); // Lazy: metadata synced, content not downloaded yet

    // Both peers diverge concurrently on src/lib.rs
    let h_b = blake3::hash(b"peer b edit");
    let h_a = blake3::hash(b"peer a edit");
    b.record_local_file(proj_b.id, "src/lib.rs", h_b, 11, 200, false)?;
    a.record_local_file(proj_a.id, "src/lib.rs", h_a, 11, 201, false)?;

    catch_up(&a, &mut b)?;
    let files_b = b.project_files(proj_b.id)?;
    assert_eq!(files_b[0].hash, h_b); // Local version preserved, never silently overwritten
    let conflict = files_b[0].conflict.as_ref().expect("Conflict must be recorded");
    assert_eq!(conflict.remote_hash, h_a);

    drop((a, b));
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn concurrent_renames_settle_on_one_name() -> anyhow::Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    let mut c = Chat::open(":memory:")?;
    a.create_project("Engine")?;
    catch_up(&a, &mut b)?;
    let engine = |chat: &Chat| chat.project_by_name("Engine").map(Option::unwrap);
    // Projects travel by name, so each has its own id for it.
    let (on_a, on_b) = (engine(&a)?.id, engine(&b)?.id);
    // Neither has heard of the other's rename yet.
    a.set_workspace_name("Atlas")?;
    a.set_project_badge(on_a, "Red")?;
    b.set_workspace_name("Borealis")?;
    b.set_project_badge(on_b, "Blue")?;
    // Each hears them in another order.
    catch_up(&a, &mut b)?;
    catch_up(&b, &mut a)?;
    catch_up(&b, &mut c)?;
    catch_up(&a, &mut c)?;
    let (name, badge) = (a.workspace_name()?, engine(&a)?.badge);
    assert!(["Atlas", "Borealis"].contains(&name.as_str()));
    for chat in [&b, &c] {
        assert_eq!(chat.workspace_name()?, name);
        assert_eq!(engine(chat)?.badge, badge);
    }

    // A rename that follows the others wins, whatever it says.
    c.set_workspace_name("Aa")?;
    catch_up(&c, &mut a)?;
    catch_up(&c, &mut b)?;
    for chat in [&a, &b, &c] {
        assert_eq!(chat.workspace_name()?, "Aa");
    }
    Ok(())
}

#[test]
fn project_rename_replicates_to_peers() -> anyhow::Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    let engine = a.create_project("Engine")?;
    catch_up(&a, &mut b)?;
    let on_b = b.project_by_name("Engine")?.unwrap();
    assert_eq!(
        b.channels()?.iter().find(|c| c.project == Some(on_b.id)).unwrap().name,
        "Engine"
    );

    // Renaming to a taken name, an empty name, or a missing project fails.
    a.create_project("Tools")?;
    let motor_id = a.project_by_name("Engine")?.unwrap().id;
    assert!(a.rename_project(motor_id, "Tools").is_err());
    assert!(a.rename_project(motor_id, "  ").is_err());
    assert!(a.rename_project(ProjectId::generate(), "Motor").is_err());

    a.rename_project(motor_id, "Motor")?;
    catch_up(&a, &mut b)?;
    assert!(b.project_by_name("Engine")?.is_none());
    let renamed = b.project_by_name("Motor")?.unwrap();
    assert_eq!(renamed.id, on_b.id);
    let default = b.channels()?.into_iter().find(|c| c.project == Some(renamed.id) && c.is_default).unwrap();
    assert_eq!(default.name, "Motor");

    // Messages sent under the new name land in the renamed project.
    let sent = a.send(engine, "after rename", None, &[])?;
    catch_up(&a, &mut b)?;
    assert_eq!(b.history(default.id, None, 10)?[0].id, sent);

    // A rename that follows an earlier one wins on every peer.
    b.rename_project(renamed.id, "Turbine")?;
    catch_up(&b, &mut a)?;
    assert!(a.project_by_name("Motor")?.is_none());
    assert!(a.project_by_name("Turbine")?.is_some());
    Ok(())
}

#[test]
fn channel_rename_replicates_to_peers() -> anyhow::Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    let announcements = a.create_channel("announcements")?;
    let before = a.send(announcements, "before rename", None, &[])?;
    catch_up(&a, &mut b)?;
    let on_b = b
        .channels()?
        .into_iter()
        .find(|c| c.project.is_none() && !c.is_default)
        .unwrap();

    // A taken or empty name, the workspace default and a project's channel
    // cannot be renamed this way.
    a.create_channel("random")?;
    assert!(a.rename_channel(announcements, "random").is_err());
    assert!(a.rename_channel(announcements, "  ").is_err());
    let general = a
        .channels()?
        .into_iter()
        .find(|c| c.project.is_none() && c.is_default)
        .unwrap()
        .id;
    assert!(a.rename_channel(general, "lobby").is_err());
    let engine = a.create_project("Engine")?;
    assert!(a.rename_channel(engine, "Motor").is_err());

    a.rename_channel(announcements, "news")?;
    catch_up(&a, &mut b)?;
    assert!(b.channels()?.iter().all(|c| c.name != "announcements"));
    let renamed = b.channels()?.into_iter().find(|c| c.name == "news").unwrap();
    assert_eq!(renamed.id, on_b.id);
    // History from before the rename stays in the renamed channel.
    assert!(b
        .history(renamed.id, None, 10)?
        .iter()
        .any(|m| m.id == before));

    // Messages sent under the new name land in the same channel.
    let after = a.send(announcements, "after rename", None, &[])?;
    catch_up(&a, &mut b)?;
    assert_eq!(b.history(renamed.id, None, 10)?[0].id, after);

    // A rename that follows an earlier one wins on every peer.
    b.rename_channel(renamed.id, "updates")?;
    catch_up(&b, &mut a)?;
    assert_eq!(
        a.channels()?
            .into_iter()
            .find(|c| c.id == announcements)
            .unwrap()
            .name,
        "updates"
    );
    Ok(())
}

#[test]
fn channel_delete_replicates_to_peers() -> anyhow::Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    let announcements = a.create_channel("announcements")?;
    let before = a.send(announcements, "before delete", None, &[])?;
    catch_up(&a, &mut b)?;
    let on_b = b
        .channels()?
        .into_iter()
        .find(|c| c.project.is_none() && !c.is_default)
        .unwrap();

    // The workspace default and a project's channel cannot be deleted this way.
    let general = a
        .channels()?
        .into_iter()
        .find(|c| c.project.is_none() && c.is_default)
        .unwrap()
        .id;
    assert!(a.delete_channel(general).is_err());
    let engine = a.create_project("Engine")?;
    assert!(a.delete_channel(engine).is_err());

    // Rename then delete: the peer resolves both by name and drops the listing.
    a.rename_channel(announcements, "news")?;
    catch_up(&a, &mut b)?;
    assert!(a.delete_channel(announcements)?);
    assert!(!a.delete_channel(announcements)?);
    assert!(a.rename_channel(announcements, "updates").is_err());
    assert!(a.channels()?.iter().all(|c| c.name != "news"));
    catch_up(&a, &mut b)?;
    assert!(b
        .channels()?
        .iter()
        .all(|c| c.name != "announcements" && c.name != "news"));
    // The row and its history stay in the journal, so older changes still apply.
    assert_eq!(b.history(on_b.id, None, 10)?[0].id, before);
    Ok(())
}

#[test]
fn projects_never_share_a_folder() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("duplex-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let mut a = Chat::open(dir.join("a.db"))?;
    let mut b = Chat::open(dir.join("b.db"))?;
    // Nobody knows what this folder holds, so no project takes it over.
    std::fs::create_dir_all(dir.join("a.projects").join("Notes"))?;
    // Different names that folders cannot hold or tell apart.
    let names = [
        "a:b", "a/b", "a-b", "Docs", "Docs.", "Über", "über", "CON", "project", "Notes",
    ];
    for name in names {
        a.create_project(name)?;
    }
    catch_up(&a, &mut b)?;
    for chat in [&a, &b] {
        let folders: Vec<String> = chat
            .projects()?
            .into_iter()
            .map(|p| p.root_dir.unwrap())
            .collect();
        assert_eq!(folders.len(), names.len());
        // The path as it is on disk, so names only count as different where they are.
        let distinct: std::collections::HashSet<_> = folders
            .iter()
            .map(|f| std::fs::canonicalize(f).unwrap())
            .collect();
        assert_eq!(distinct.len(), folders.len(), "{folders:?}");
        assert!(folders.iter().all(|f| std::path::Path::new(f).is_dir()));
    }
    let notes = a.project_by_name("Notes")?.unwrap().root_dir.unwrap();
    assert!(notes.ends_with("Notes (2)"), "{notes}");
    drop((a, b));
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn projects_that_shared_a_folder_are_separated() -> anyhow::Result<()> {
    use duplex_files::{IgnoreRules, scan_directory};
    let dir = std::env::temp_dir().join(format!("duplex-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let path = dir.join("a.db");
    let mut a = Chat::open(&path)?;
    a.create_project("a:b")?;
    a.create_project("a/b")?;
    let shared = a.project_by_name("a:b")?.unwrap().root_dir.unwrap();
    let second = a.project_by_name("a/b")?.unwrap().id;
    let in_use = |sent: Result<()>| matches!(sent, Err(Error::FolderInUse));
    assert!(in_use(a.set_project_dir(second, Some(&shared))));
    // The same folder under another spelling, where the file system ignores case.
    let upper = shared.to_uppercase();
    if std::path::Path::new(&upper).is_dir() {
        assert!(in_use(a.set_project_dir(second, Some(&upper))));
    }
    // What earlier versions did with these names.
    a.connection().execute(
        "UPDATE project_settings SET root_dir=? WHERE project=?",
        rusqlite::params![shared, second.0],
    )?;
    std::fs::write(std::path::Path::new(&shared).join("x.txt"), "x")?;
    let scan = scan_directory(shared.as_ref(), &IgnoreRules::default())?;
    assert_eq!(a.sync_local_scan(second, &scan)?, 1);
    drop(a);

    let mut a = Chat::open(&path)?;
    // The older project keeps the folder.
    assert_eq!(a.project_by_name("a:b")?.unwrap().root_dir.unwrap(), shared);
    let moved = a.project_by_name("a/b")?.unwrap().root_dir.unwrap();
    assert_ne!(moved.to_lowercase(), shared.to_lowercase());
    // Its new folder is empty, which deletes nothing for anyone.
    let scan = scan_directory(moved.as_ref(), &IgnoreRules::default())?;
    assert_eq!(a.sync_local_scan(second, &scan)?, 0);
    let files = a.project_files(second)?;
    assert!(files.len() == 1 && !files[0].deleted && !files[0].cached);
    drop(a);
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn oversized_messages_are_refused() -> anyhow::Result<()> {
    let mut a = Chat::open(":memory:")?;
    let channel = a.channels()?[0].id;
    let too_large = |sent: Result<MessageId>| matches!(sent, Err(Error::TooLarge));
    assert!(too_large(a.send(
        channel,
        &"a".repeat(duplex_chat::MAX_BODY_BYTES + 1),
        None,
        &[]
    )));
    let many: Vec<Attachment> = (0..=duplex_chat::MAX_ATTACHMENTS)
        .map(|n| file(&format!("file-{n}.txt")))
        .collect();
    assert!(too_large(a.send(channel, "", None, &many)));
    assert!(a.history(channel, None, 10)?.is_empty());

    let id = a.send(channel, "ok", None, &[])?;
    assert!(matches!(
        a.edit(id, &"b".repeat(duplex_chat::MAX_BODY_BYTES + 1)),
        Err(Error::TooLarge)
    ));
    Ok(())
}
