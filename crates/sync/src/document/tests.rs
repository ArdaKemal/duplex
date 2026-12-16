use super::*;

fn frame(doc: &mut LiveDocument, op: Operation, at: usize) -> LiveEdit {
    let frame = doc.frame("Game", "src/main.rs", op, Selection { head: at, anchor: at });
    let wire = postcard::to_allocvec(&frame).unwrap();
    postcard::from_bytes(&wire).unwrap()
}

fn edit(doc: &mut LiveDocument, range: Range<usize>, insert: &str) -> LiveEdit {
    let end = range.start + insert.len();
    let operation = doc.edit(&[Replacement { range, insert: insert.into() }]).unwrap();
    frame(doc, operation, end)
}

fn receive(doc: &mut LiveDocument, update: &LiveEdit) -> Received {
    let mut visible = doc.value();
    let received = doc.receive(update).unwrap();
    for change in &received.edits {
        visible.replace_range(change.range.clone(), &change.insert);
    }
    assert_eq!(visible, doc.value());
    received
}

fn sync(source: &mut LiveDocument, target: &mut LiveDocument) {
    let request = target.sync();
    let want = frame(target, request, 0);
    let reply = receive(source, &want).reply.unwrap();
    receive(target, &frame(source, reply, 0));
}

#[test]
fn concurrent_unicode_edits_merge_and_anchor_the_selection() {
    let mut a = LiveDocument::new("A🐈Z").unwrap();
    let mut b = LiveDocument::new("A🐈Z").unwrap();
    let sel = a.anchors(Selection { anchor: 5, head: 1 }).unwrap();
    let left = edit(&mut a, 5..5, "α");
    let right = edit(&mut b, 0..0, "前");
    let cursor = receive(&mut a, &right).cursor.unwrap();
    receive(&mut b, &left);
    assert_eq!(a.value(), "前A🐈αZ");
    assert_eq!(a.value(), b.value());
    assert_eq!(a.resolve(&cursor).unwrap().head, 3);
    assert_eq!(a.resolve(&sel), Some(Selection { anchor: 8, head: 4 }));
    assert!(receive(&mut b, &left).edits.is_empty());
}

#[test]
fn missing_update_recovers_and_replay_is_idempotent() {
    let mut a = LiveDocument::new("").unwrap();
    let mut b = LiveDocument::new("").unwrap();
    let missed = edit(&mut a, 0..0, "one");
    let later = edit(&mut a, 3..3, " two");
    let request = receive(&mut b, &later).reply.unwrap();
    let reply = receive(&mut a, &frame(&mut b, request, 0)).reply.unwrap();
    receive(&mut b, &frame(&mut a, reply, 0));
    assert_eq!(b.value(), "one two");
    assert!(receive(&mut b, &missed).edits.is_empty());
    edit(&mut a, 0..4, "");
    sync(&mut a, &mut b);
    assert_eq!(b.value(), "two");
}

#[test]
fn simultaneous_edits_at_same_offset_and_local_only_undo_redo() {
    let mut a = LiveDocument::new("!").unwrap();
    let mut b = LiveDocument::new("!").unwrap();
    let left = edit(&mut a, 0..0, "A");
    let right = edit(&mut b, 0..0, "B");
    receive(&mut a, &right);
    receive(&mut b, &left);
    let merged = a.value();
    assert!(merged == "AB!" || merged == "BA!");
    assert_eq!(b.value(), merged);
    let (_, op) = a.history(false).unwrap();
    receive(&mut b, &frame(&mut a, op, 0));
    assert_eq!(a.value(), "B!");
    assert_eq!(a.value(), b.value());
    let (_, op) = a.history(true).unwrap();
    receive(&mut b, &frame(&mut a, op, 0));
    assert_eq!(a.value(), merged);
    assert_eq!(a.value(), b.value());
}

#[test]
fn join_after_save_protects_unrelated_and_modified_buffers() {
    let mut a = LiveDocument::new("original").unwrap();
    edit(&mut a, 0..8, "saved");
    a.saved(*blake3::hash(b"saved").as_bytes());
    edit(&mut a, 5..5, " plus typing");
    let mut b = LiveDocument::new("saved").unwrap();
    let sync = b.sync();
    let want = frame(&mut b, sync, 1);
    let join = receive(&mut a, &want).reply.unwrap();
    let answer = frame(&mut a, join, 0);
    let mut c = LiveDocument::new("saved").unwrap();
    edit(&mut c, 0..0, "mine ");
    assert!(c.receive(&answer).is_err());
    assert_eq!(c.value(), "mine saved");
    assert!(receive(&mut b, &answer).joined);
    assert_eq!(b.value(), a.value());
    let extra = edit(&mut b, 0..0, "X");
    receive(&mut a, &extra);
    assert_eq!(b.value(), a.value());
    let mut unrelated = LiveDocument::new("different").unwrap();
    assert!(unrelated.receive(&extra).is_err());
    assert_eq!(unrelated.value(), "different");
}

#[test]
fn larger_than_old_editor_limit_uses_small_wire_updates() {
    let initial = "x".repeat(2 * 1024 * 1024 + 1);
    let mut a = LiveDocument::new(&initial).unwrap();
    let mut b = LiveDocument::new(&initial).unwrap();
    let update = edit(&mut a, initial.len()..initial.len(), "!");
    assert!(postcard::to_allocvec(&update).unwrap().len() < 256);
    receive(&mut b, &update);
    assert_eq!(a.value(), b.value());
}
