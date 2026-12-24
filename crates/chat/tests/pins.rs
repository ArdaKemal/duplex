//! What is pinned to the board, on one computer and between several.

use anyhow::Result;
use duplex_chat::*;
use duplex_core::*;

fn catch_up(source: &Chat, target: &mut Chat) -> Result<()> {
    while let Some(change) = source.next_change(target.cursor(source.peer())?)? {
        // As it goes over the wire.
        let frame = serde_json::to_vec(&change)?;
        target.apply(source.peer(), serde_json::from_slice(&frame)?)?;
    }
    Ok(())
}

fn note(text: &str) -> PinItem {
    PinItem::Note(text.into())
}

fn texts(db: &Chat, project: Option<ProjectId>) -> Vec<String> {
    let pins = db.pins().unwrap().into_iter();
    pins.filter(|p| p.project == project)
        .map(|p| match p.item {
            PinItem::Note(text) => text,
            item => format!("{item:?}"),
        })
        .collect()
}

#[test]
fn pins_have_a_scope_an_order_and_a_reason() -> Result<()> {
    let mut db = Chat::open(":memory:")?;
    db.create_project("Engine")?;
    let engine = db.projects()?[0].id;
    let first = db.create_pin(None, note("one"), "  because  ")?;
    db.create_pin(None, note("two"), "")?;
    let third = db.create_pin(None, note("three"), "")?;
    db.create_pin(Some(engine), note("inside"), "")?;
    assert_eq!(texts(&db, None), ["three", "two", "one"]);
    assert_eq!(texts(&db, Some(engine)), ["inside"]);
    assert_eq!(db.pins()?.iter().find(|p| p.id == first).unwrap().why, "because");

    // Pinning the same thing again does not add another one.
    assert_eq!(db.create_pin(None, note("one"), "again")?, first);

    assert!(db.move_pin(third, first)?);
    assert_eq!(texts(&db, None), ["two", "one", "three"]);
    assert!(db.move_pin(third, first)?);
    assert_eq!(texts(&db, None), ["two", "three", "one"]);
    assert!(!db.move_pin(third, third)?);

    assert!(db.edit_pin(first, Some("uno"), "")?);
    assert!(!db.edit_pin(first, Some("uno"), "")?);
    assert!(db.remove_pin(third)?);
    assert!(!db.remove_pin(third)?);
    assert!(matches!(db.edit_pin(third, None, "late"), Err(Error::Unpinned)));
    assert_eq!(texts(&db, None), ["two", "uno"]);

    db.delete_project(engine)?;
    assert!(texts(&db, Some(engine)).is_empty());
    Ok(())
}

#[test]
fn what_cannot_be_pinned_is_refused() -> Result<()> {
    let mut db = Chat::open(":memory:")?;
    assert!(matches!(db.create_pin(None, note("  "), ""), Err(Error::Empty)));
    let long = "x".repeat(MAX_NOTE_BYTES + 1);
    assert!(matches!(db.create_pin(None, note(&long), ""), Err(Error::TooLarge)));
    let why = "x".repeat(MAX_WHY_BYTES + 1);
    assert!(matches!(db.create_pin(None, note("a"), &why), Err(Error::TooLarge)));
    // Only a project has files of its own.
    let file = PinItem::ProjectFile("src/lib.rs".into());
    assert!(db.create_pin(None, file, "").is_err());
    assert!(db.pins()?.is_empty());
    assert!(db.next_change(1)?.is_none(), "nothing may be announced");
    Ok(())
}

#[test]
fn a_crowded_place_makes_room() -> Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    for i in 0..3 {
        a.create_pin(None, note(&i.to_string()), "")?;
    }
    // Every move halves the room between the same two neighbors.
    for _ in 0..80 {
        let ids: Vec<_> = a.pins()?.iter().map(|p| p.id).collect();
        a.move_pin(ids[2], ids[1])?;
    }
    assert_eq!(texts(&a, None), ["2", "1", "0"]);
    catch_up(&a, &mut b)?;
    assert_eq!(texts(&b, None), texts(&a, None));
    Ok(())
}

#[test]
fn everyone_ends_up_with_the_same_board() -> Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    a.create_project("Engine")?;
    let on_a = a.projects()?[0].id;
    let id = a.create_pin(Some(on_a), note("draft"), "")?;
    a.rename_project(on_a, "Motor")?;
    a.create_pin(Some(on_a), PinItem::ProjectFile("src/lib.rs".into()), "start here")?;
    catch_up(&a, &mut b)?;
    let on_b = b.project_by_name("Motor")?.unwrap().id;
    let pins = b.pins()?;
    assert_eq!(pins.len(), 2);
    assert!(pins.iter().all(|p| p.project == Some(on_b) && p.author == a.peer()));
    assert_eq!(pins[0].why, "start here");

    // Someone else's edit keeps who pinned it.
    b.edit_pin(id, Some("from b"), "")?;
    catch_up(&b, &mut a)?;
    let pin = a.pins()?.into_iter().find(|p| p.id == id).unwrap();
    assert_eq!((pin.item, pin.author), (note("from b"), a.peer()));

    // At the same time: the later edit wins on both sides.
    a.edit_pin(id, Some("earlier"), "")?;
    std::thread::sleep(std::time::Duration::from_millis(5));
    b.edit_pin(id, Some("later"), "")?;
    catch_up(&a, &mut b)?;
    catch_up(&b, &mut a)?;
    assert_eq!(texts(&a, Some(on_a)), texts(&b, Some(on_b)));
    assert!(texts(&a, Some(on_a)).contains(&"later".to_owned()));

    // Unpinning is final, even against a later edit by someone who did not know.
    a.remove_pin(id)?;
    std::thread::sleep(std::time::Duration::from_millis(5));
    b.edit_pin(id, Some("too late"), "")?;
    catch_up(&a, &mut b)?;
    catch_up(&b, &mut a)?;
    assert_eq!(a.pins()?.len(), 1);
    assert_eq!(b.pins()?.len(), 1);
    Ok(())
}

#[test]
fn authors_go_by_the_id_that_others_know() -> Result<()> {
    let public = PeerId::generate();
    let mut a = Chat::open(":memory:")?.known_as(public);
    let mut b = Chat::open(":memory:")?;
    a.create_pin(None, note("mine"), "")?;
    while let Some(change) = a.next_change(b.cursor(public)?)? {
        b.apply(public, change)?;
    }
    assert_eq!(b.pins()?[0].author, public);
    assert_eq!(a.pins()?[0].author, a.peer());
    let id = b.pins()?[0].id;
    b.edit_pin(id, None, "good point")?;
    catch_up(&b, &mut a)?;
    assert_eq!(a.pins()?[0].author, a.peer());
    assert_eq!(a.pins()?[0].why, "good point");
    Ok(())
}

#[test]
fn removed_text_leaves_the_journal() -> Result<()> {
    let mut a = Chat::open(":memory:")?;
    let id = a.create_pin(None, note("secret"), "password")?;
    a.edit_pin(id, Some("public"), "")?;
    let journal = |a: &Chat| -> Result<String> {
        let (mut all, mut after) = (String::new(), 0);
        while let Some(change) = a.next_change(after)? {
            after = change.revision;
            all.push_str(&serde_json::to_string(&change)?);
        }
        Ok(all)
    };
    assert!(!journal(&a)?.contains("secret"));
    assert!(journal(&a)?.contains("public"));
    a.remove_pin(id)?;
    assert!(!journal(&a)?.contains("public"));
    Ok(())
}

#[test]
fn a_pinned_message_reads_as_the_message_does_now() -> Result<()> {
    let mut a = Chat::open(":memory:")?;
    let mut b = Chat::open(":memory:")?;
    let channel = a.channels()?[0].id;
    let message = a.send(channel, "we ship on friday", None, &[])?;
    a.create_pin(None, PinItem::Message(message.0), "")?;
    catch_up(&a, &mut b)?;
    let pinned = b.pins()?.remove(0).message.unwrap();
    assert_eq!(pinned.body, "we ship on friday");
    assert_eq!(pinned.channel, b.channels()?[0].id);
    a.edit(message, "we ship on monday")?;
    assert_eq!(a.pins()?[0].message.as_ref().unwrap().body, "we ship on monday");
    a.delete(message)?;
    assert!(a.pins()?[0].message.is_none());
    Ok(())
}

#[test]
fn pinned_content_is_shared_until_it_is_unpinned() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("duplex-pins-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let mut a = Chat::open(dir.join("a.db"))?;
    let (hash, size) = a.files.import_reader(b"results".as_slice())?;
    assert!(a.open_shared_content(hash).is_err());
    let item = PinItem::File {
        name: "bench.csv".into(),
        size,
        hash: *hash.as_bytes(),
    };
    let id = a.create_pin(None, item, "baseline")?;
    assert!(a.open_shared_content(hash).is_ok());
    assert_eq!(a.referenced_blobs()?.len(), 1);
    a.remove_pin(id)?;
    assert!(a.open_shared_content(hash).is_err());
    assert!(a.referenced_blobs()?.is_empty());
    drop(a);
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}
