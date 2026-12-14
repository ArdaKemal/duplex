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
