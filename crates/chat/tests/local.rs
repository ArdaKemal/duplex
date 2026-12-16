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
    let extra = db.create_channel(channels[1].project, "Build")?;
    db.create_channel(None, "Build")?;
    assert!(db.create_channel(None, " build ").is_err());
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
    let ch = a.create_channel(a.channels()?[1].project, "Bench")?;
    let parent = a.send(ch, "report", None, &[file("results")])?;
    catch_up(&a, &mut b)?;
    let reply = b.send(b.channels()?[2].id, "received", Some(parent), &[])?;
    catch_up(&b, &mut c)?;
    let channel = c.channels()?[2].id;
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
