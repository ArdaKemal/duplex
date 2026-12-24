//! The order of the projects, which everyone shares.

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

fn exchange(a: &mut Chat, b: &mut Chat) -> Result<()> {
    catch_up(a, b)?;
    catch_up(b, a)
}

fn names(db: &Chat) -> Vec<String> {
    db.projects().unwrap().into_iter().map(|p| p.name).collect()
}

fn id(db: &Chat, name: &str) -> ProjectId {
    db.projects().unwrap().iter().find(|p| p.name == name).unwrap().id
}

fn put(db: &mut Chat, name: &str, place: &str) -> Result<bool> {
    let (project, place) = (id(db, name), id(db, place));
    Ok(db.move_project(project, place)?)
}

fn pair() -> Result<(Chat, Chat)> {
    let (mut a, mut b) = (Chat::open(":memory:")?, Chat::open(":memory:")?);
    for name in ["Beta", "alpha", "Delta", "Gamma"] {
        a.create_project(name)?;
    }
    exchange(&mut a, &mut b)?;
    Ok((a, b))
}

#[test]
fn projects_go_where_they_are_put_and_new_ones_come_last() -> Result<()> {
    let mut db = pair()?.0;
    assert_eq!(names(&db), ["alpha", "Beta", "Delta", "Gamma"]);
    assert!(put(&mut db, "Gamma", "alpha")?);
    assert_eq!(names(&db), ["Gamma", "alpha", "Beta", "Delta"]);
    assert!(put(&mut db, "Gamma", "Beta")?);
    assert_eq!(names(&db), ["alpha", "Beta", "Gamma", "Delta"]);
    assert!(put(&mut db, "alpha", "Delta")?);
    assert_eq!(names(&db), ["Beta", "Gamma", "Delta", "alpha"]);
    assert!(!put(&mut db, "alpha", "alpha")?);

    db.create_project("Aaa")?;
    assert_eq!(names(&db), ["Beta", "Gamma", "Delta", "alpha", "Aaa"]);
    assert!(put(&mut db, "Aaa", "Gamma")?);
    assert_eq!(names(&db), ["Beta", "Aaa", "Gamma", "Delta", "alpha"]);

    let (gone, beta) = (id(&db, "Gamma"), id(&db, "Beta"));
    db.delete_project(gone)?;
    assert!(!db.move_project(gone, beta)?);
    assert!(put(&mut db, "alpha", "Beta")?);
    assert_eq!(names(&db), ["alpha", "Beta", "Aaa", "Delta"]);
    Ok(())
}

#[test]
fn once_everything_has_a_position_a_move_is_one_change() -> Result<()> {
    let (mut a, mut b) = pair()?;
    put(&mut a, "Gamma", "alpha")?;
    exchange(&mut a, &mut b)?;
    let seen = b.cursor(a.peer())?;
    put(&mut a, "Delta", "alpha")?;
    exchange(&mut a, &mut b)?;
    assert_eq!(b.cursor(a.peer())?, seen + 1);
    assert_eq!(names(&b), ["Gamma", "Delta", "alpha", "Beta"]);
    Ok(())
}

#[test]
fn moves_at_the_same_time_end_in_one_order() -> Result<()> {
    let (mut a, mut b) = pair()?;
    // Both are the first to move anything.
    put(&mut a, "Gamma", "alpha")?;
    put(&mut b, "Delta", "alpha")?;
    exchange(&mut a, &mut b)?;
    assert_eq!(names(&a), names(&b));

    // The same project goes to two places. The later move wins.
    let order = names(&a);
    put(&mut a, &order[0], &order[1])?;
    std::thread::sleep(std::time::Duration::from_millis(5));
    put(&mut b, &order[0], &order[3])?;
    exchange(&mut a, &mut b)?;
    assert_eq!(names(&a), names(&b));
    assert_eq!(names(&a)[3], order[0]);

    // Two projects end up in the same place.
    let order = names(&a);
    put(&mut a, &order[2], &order[1])?;
    put(&mut b, &order[3], &order[1])?;
    exchange(&mut a, &mut b)?;
    assert_eq!(names(&a), names(&b));
    assert_eq!(names(&a)[0], order[0]);
    assert_eq!(names(&a)[3], order[1]);
    Ok(())
}

#[test]
fn a_move_and_a_rename_do_not_undo_each_other() -> Result<()> {
    let (mut a, mut b) = pair()?;
    put(&mut a, "Gamma", "alpha")?;
    let renamed = id(&b, "Gamma");
    b.rename_project(renamed, "Omega")?;
    exchange(&mut a, &mut b)?;
    assert_eq!(names(&a), ["Omega", "alpha", "Beta", "Delta"]);
    assert_eq!(names(&b), names(&a));

    // And when both come from one person, whoever hears of it later sees the same.
    put(&mut a, "Omega", "Beta")?;
    let mut c = Chat::open(":memory:")?;
    catch_up(&a, &mut c)?;
    assert_eq!(names(&c), names(&a));
    assert_eq!(names(&c), ["alpha", "Beta", "Omega", "Delta"]);
    Ok(())
}
