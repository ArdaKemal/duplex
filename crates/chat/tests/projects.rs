//! Project files on several computers, each with a real folder and a database of its own.

use duplex_chat::*;
use duplex_core::*;
use duplex_files::{
    ApplyOutcome, IgnoreRules, SuppressedWrites, WatchEvent, apply_atomic_from_store, hash_bytes,
    observe, replace_trash, scan_directory,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

struct Computer {
    /// What the others call it. Only the computer itself knows its `chat.peer()`.
    id: PeerId,
    dir: PathBuf,
    root: PathBuf,
    project: ProjectId,
    chat: Chat,
}

/// Opens `count` computers that already share an empty project.
fn team(count: usize) -> Vec<Computer> {
    replace_trash(|path| panic!("only the app uses the recycle bin: {}", path.display()));
    let dir = std::env::temp_dir().join(format!("duplex-{}", Uuid::new_v4()));
    let mut chats: Vec<(PeerId, Chat)> = (0..count)
        .map(|i| {
            fs::create_dir_all(dir.join(i.to_string())).unwrap();
            let id = PeerId::generate();
            let chat = Chat::open(dir.join(i.to_string()).join("a.db")).unwrap();
            (id, chat.known_as(id))
        })
        .collect();
    chats[0].1.create_project("Engine").unwrap();
    let ((id, first), rest) = chats.split_first_mut().unwrap();
    for (_, chat) in rest {
        deliver(*id, first, chat, usize::MAX);
    }
    chats
        .into_iter()
        .enumerate()
        .map(|(i, (id, chat))| {
            let project = chat.project_by_name("Engine").unwrap().unwrap();
            Computer {
                id,
                dir: dir.join(i.to_string()),
                root: project.root_dir.unwrap().into(),
                project: project.id,
                chat,
            }
        })
        .collect()
}

/// Brings up to `limit` changes from one database to another.
fn deliver(id: PeerId, from: &Chat, to: &mut Chat, limit: usize) {
    for _ in 0..limit {
        let cursor = to.cursor(id).unwrap();
        let Some(change) = from.next_change(cursor).unwrap() else {
            break;
        };
        // As it goes over the wire.
        let frame = serde_json::to_vec(&change).unwrap();
        to.apply(id, serde_json::from_slice(&frame).unwrap())
            .unwrap();
    }
}

fn send(team: &mut [Computer], from: usize, to: usize, limit: usize) {
    let [from, to] = team.get_disjoint_mut([from, to]).unwrap();
    deliver(from.id, &from.chat, &mut to.chat, limit);
}

/// The one that `viewer` means by `peer`.
fn whois(team: &[Computer], viewer: usize, peer: PeerId) -> &Computer {
    if team[viewer].chat.peer() == peer {
        return &team[viewer];
    }
    team.iter().find(|computer| computer.id == peer).unwrap()
}

/// Connects everyone with everyone until nobody has anything left to say.
fn sync(team: &mut [Computer]) {
    for _ in 0..8 {
        for from in 0..team.len() {
            for to in (0..team.len()).filter(|to| *to != from) {
                send(team, from, to, usize::MAX);
            }
        }
    }
}

fn changed(path: &str) -> WatchEvent {
    WatchEvent::Changed(path.into())
}

fn renamed(from: &str, to: &str) -> WatchEvent {
    WatchEvent::Renamed {
        from: from.into(),
        to: to.into(),
    }
}

impl Computer {
    fn scan(&mut self) -> usize {
        let scan = scan_directory(&self.root, &IgnoreRules::default()).unwrap();
        self.chat.sync_local_scan(self.project, &scan).unwrap()
    }

    /// Ignores a file and looks through the project, which only takes it off the list.
    fn unlist(&mut self, path: &str) {
        let rules = IgnoreRules::new(&[path.to_owned()]).unwrap();
        let scan = scan_directory(&self.root, &rules).unwrap();
        assert_eq!(self.chat.sync_local_scan(self.project, &scan).unwrap(), 1);
    }

    /// What the app does with watch events.
    fn notice(&mut self, events: impl IntoIterator<Item = WatchEvent>) -> Recorded {
        let observed = observe(
            &self.root,
            &IgnoreRules::default(),
            &SuppressedWrites::default(),
            events,
        );
        let mut recorded = self.chat.record_observed(self.project, &observed).unwrap();
        let unknown = std::mem::take(&mut recorded.unknown);
        if !unknown.is_empty() {
            recorded.published += self
                .notice(unknown.into_iter().map(WatchEvent::Changed))
                .published;
        }
        recorded
    }

    fn write(&mut self, path: &str, text: &str) {
        let full = self.root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
        self.notice([changed(path)]);
    }

    /// Deletes a file as the app does.
    fn remove(&mut self, path: &str) {
        fs::remove_file(self.root.join(path)).unwrap();
        let hash = self.entry(path).unwrap().hash;
        self.chat
            .delete_project_file(self.project, path, hash)
            .unwrap();
        assert_eq!(self.notice([changed(path)]).published, 0);
    }

    /// Something other than Duplex deletes a file.
    fn lose(&mut self, path: &str) {
        fs::remove_file(self.root.join(path)).unwrap();
        assert_eq!(self.notice([changed(path)]).published, 0);
    }

    fn rename(&mut self, from: &str, to: &str) -> Recorded {
        self.move_on_disk(from, to);
        self.notice([changed(from), renamed(from, to)])
    }

    fn move_on_disk(&self, from: &str, to: &str) {
        let dest = self.root.join(to);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::rename(self.root.join(from), dest).unwrap();
    }

    fn entry(&self, path: &str) -> Option<ProjectFile> {
        self.chat
            .project_files(self.project)
            .unwrap()
            .into_iter()
            .find(|f| f.path == path)
    }

    fn current(&self) -> Vec<ProjectFile> {
        let mut files = self.chat.project_files(self.project).unwrap();
        files.retain(|f| !f.deleted);
        files
    }

    fn listed(&self) -> BTreeMap<String, String> {
        self.current()
            .into_iter()
            .map(|f| (f.path, f.hash.to_hex().to_string()))
            .collect()
    }

    fn conflicts(&self) -> Vec<String> {
        self.current()
            .into_iter()
            .filter(|f| f.conflict.is_some())
            .map(|f| f.path)
            .collect()
    }

    fn on_disk(&self) -> BTreeMap<String, String> {
        scan_directory(&self.root, &IgnoreRules::default())
            .unwrap()
            .files
            .into_iter()
            .map(|f| (f.path, f.hash.to_hex().to_string()))
            .collect()
    }

    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    /// Puts content into the store, as a finished download does.
    fn receive(&mut self, text: &str) {
        self.chat.files.import_reader(text.as_bytes()).unwrap();
    }

    /// Fetches one file, given its content. Returns false when the copy here has other changes.
    fn fetch(&mut self, path: &str, text: &str) -> bool {
        let file = self.entry(path).unwrap();
        assert_eq!(file.hash, hash_bytes(text.as_bytes()), "{path}");
        self.receive(text);
        let outcome = apply_atomic_from_store(
            &self.root,
            path,
            &self.chat.files,
            file.hash,
            file.size,
            file.base_hash,
            false,
        )
        .unwrap();
        if let ApplyOutcome::Conflict { .. } = outcome {
            self.notice([changed(path)]);
            return false;
        }
        self.chat
            .mark_file_synced(self.project, path, file.hash)
            .unwrap();
        true
    }

    fn resolve(&mut self, path: &str, choice: Resolution) -> bool {
        self.chat
            .resolve_conflict(self.project, path, choice)
            .unwrap()
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        // The database may still be open here, so leftovers are left to the system.
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn clean_merge_records_both_parents_and_converges() {
    let mut peers = team(2);
    let base = "a\nb\nc\n";
    peers[0].write("src/a", base);
    sync(&mut peers);
    assert!(peers[1].fetch("src/a", base));
    let (ours, theirs) = ("A\nb\nc\n", "a\nb\nC\n");
    peers[0].write("src/a", ours);
    peers[1].write("src/a", theirs);
    sync(&mut peers);
    peers[0].receive(theirs);
    let review = peers[0].entry("src/a").unwrap();
    let diff = peers[0].chat.compare_conflict(&review).unwrap();
    assert!(matches!(diff.merge, duplex_files::diff::Merge::Clean(_)));
    assert!(peers[0].chat.auto_merge(&review).unwrap());
    assert_eq!(peers[0].text("src/a"), "A\nb\nC\n");
    assert!(peers[0].chat.auto_merge(&review).is_err());
    sync(&mut peers);
    assert!(peers.iter().all(|peer| peer.conflicts().is_empty()));
    assert!(peers[1].fetch("src/a", "A\nb\nC\n"));
    assert_eq!(peers[0].listed(), peers[1].listed());
}

#[test]
fn overlapping_edits_and_stale_review_do_not_replace_files() {
    let mut peers = team(2);
    peers[0].write("a", "one");
    sync(&mut peers);
    assert!(peers[1].fetch("a", "one"));
    peers[0].write("a", "two");
    peers[1].write("a", "three");
    sync(&mut peers);
    peers[0].receive("three");
    let file = peers[0].entry("a").unwrap();
    assert!(!peers[0].chat.auto_merge(&file).unwrap());
    assert_eq!(peers[0].text("a"), "two");
    assert_eq!(peers[0].conflicts(), ["a"]);
    fs::write(peers[0].root.join("a"), "unseen").unwrap();
    assert!(peers[0].chat.resolve_reviewed(&file, Resolution::Remote).is_err());
    assert_eq!(peers[0].text("a"), "unseen");
    peers[0].write("a", "new");
    assert!(peers[0].chat.resolve_reviewed(&file, Resolution::Both).is_err());
    assert_eq!(peers[0].text("a"), "new");
}

fn hash(text: &str) -> String {
    hash_bytes(text.as_bytes()).to_hex().to_string()
}

fn files(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter()
        .map(|(path, text)| ((*path).to_owned(), hash(text)))
        .collect()
}

fn assert_agreed(team: &[Computer], expected: &[(&str, &str)]) {
    for computer in team {
        assert_eq!(computer.listed(), files(expected));
        assert!(computer.conflicts().is_empty());
    }
}

/// Two computers that both changed `a.txt`, so both show a conflict.
fn disagreement() -> Vec<Computer> {
    let mut team = team(2);
    team[0].write("a.txt", "start");
    sync(&mut team);
    team[1].fetch("a.txt", "start");
    team[0].write("a.txt", "zero");
    team[1].write("a.txt", "one");
    sync(&mut team);
    for (computer, text) in team.iter().zip(["zero", "one"]) {
        assert_eq!(computer.conflicts(), ["a.txt"]);
        assert_eq!(computer.text("a.txt"), text);
    }
    team
}

#[test]
fn keeping_the_local_version_asks_the_other_side() {
    let mut team = disagreement();
    assert!(team[0].resolve("a.txt", Resolution::Local));
    assert!(team[0].conflicts().is_empty());
    sync(&mut team);
    // Nothing of theirs was replaced, and they can still see that there is a choice to make.
    assert_eq!(team[1].conflicts(), ["a.txt"]);
    assert_eq!(team[1].text("a.txt"), "one");

    team[1].receive("zero");
    assert!(team[1].resolve("a.txt", Resolution::Remote));
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "zero")]);
    assert_eq!(team[1].text("a.txt"), "zero");
    // Nothing is left to settle a second time.
    assert!(!team[1].resolve("a.txt", Resolution::Remote));
}

#[test]
fn disagreeing_again_never_looks_settled() {
    let mut team = disagreement();
    for side in [0, 1, 0, 1] {
        team[side].resolve("a.txt", Resolution::Local);
        sync(&mut team);
        assert_eq!(team[1 - side].conflicts(), ["a.txt"]);
    }
    team[0].receive("one");
    team[0].resolve("a.txt", Resolution::Remote);
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one")]);
}

#[test]
fn taking_their_version_settles_it_for_both() {
    let mut team = disagreement();
    team[0].receive("one");
    team[0].resolve("a.txt", Resolution::Remote);
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one")]);
    assert_eq!(team[0].text("a.txt"), "one");
}

#[test]
fn keeping_both_versions_settles_it_for_both() {
    let mut team = disagreement();
    let copy = format!("a.conflict-{}.txt", &team[0].chat.peer().0.to_string()[..8]);
    team[0].receive("one");
    team[0].resolve("a.txt", Resolution::Both);
    assert_eq!(team[0].text("a.txt"), "one");
    assert_eq!(team[0].text(&copy), "zero");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one"), (&copy, "zero")]);
    assert_eq!(team[1].text("a.txt"), "one");
}

#[test]
fn both_sides_keeping_both_at_once_stays_visible_and_settles() {
    let mut team = disagreement();
    team[0].receive("one");
    team[1].receive("zero");
    team[0].resolve("a.txt", Resolution::Both);
    team[1].resolve("a.txt", Resolution::Both);
    sync(&mut team);
    // They swapped. Both contents exist on both sides, and the name is still in question.
    assert_eq!(team[0].conflicts(), ["a.txt"]);
    assert_eq!(team[1].conflicts(), ["a.txt"]);
    assert!(team[0].resolve("a.txt", Resolution::Both));
    sync(&mut team);
    assert_eq!(team[0].listed(), team[1].listed());
    assert!(team[0].conflicts().is_empty() && team[1].conflicts().is_empty());
    let contents: BTreeSet<String> = team[0].listed().into_values().collect();
    assert_eq!(contents, BTreeSet::from([hash("zero"), hash("one")]));
    // Keeping both again reuses the copy that is already there.
    assert_eq!(team[0].listed().len(), 3);
}

#[test]
fn looking_at_the_disk_never_settles_a_conflict() {
    let mut team = disagreement();
    for computer in &mut team {
        computer.scan();
        computer.notice([changed("a.txt")]);
        assert_eq!(computer.conflicts(), ["a.txt"]);
    }
    team[0].write("a.txt", "zero, edited");
    assert_eq!(team[0].conflicts(), ["a.txt"]);
    sync(&mut team);
    team[1].receive("zero, edited");
    team[1].resolve("a.txt", Resolution::Remote);
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "zero, edited")]);
}

#[test]
fn deleting_one_side_of_a_conflict_leaves_the_other() {
    let mut team = disagreement();
    team[0].remove("a.txt");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one")]);
    assert_eq!(team[1].text("a.txt"), "one");
}

#[test]
fn an_edit_outlives_a_deletion_that_had_not_seen_it() {
    let mut team = team(2);
    team[0].write("a.txt", "start");
    sync(&mut team);
    team[1].fetch("a.txt", "start");
    team[0].remove("a.txt");
    team[1].write("a.txt", "edited");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "edited")]);
}

#[test]
fn a_renamed_file_is_renamed_for_everyone() {
    let mut team = team(3);
    team[0].write("docs/a.txt", "text");
    sync(&mut team);
    // One of them has the file, the other only knows about it.
    team[1].fetch("docs/a.txt", "text");

    assert_eq!(team[0].rename("docs/a.txt", "notes/b.txt").published, 1);
    sync(&mut team);
    assert_agreed(&team, &[("notes/b.txt", "text")]);
    assert_eq!(team[1].text("notes/b.txt"), "text");
    assert!(!team[1].root.join("docs").exists());
    assert!(team[1].entry("notes/b.txt").unwrap().cached);
    assert!(!team[2].entry("notes/b.txt").unwrap().cached);
    for (viewer, computer) in team.iter().enumerate() {
        let old = computer.entry("docs/a.txt").unwrap();
        assert!(old.deleted);
        assert_eq!(old.moved_to.as_deref(), Some("notes/b.txt"));
        // Whoever wrote it is still the one to ask for it.
        let author = computer.entry("notes/b.txt").unwrap().author;
        assert_eq!(whois(&team, viewer, author).id, team[0].id);
    }

    // Their own watchers report the same rename, which must not travel any further.
    for computer in &mut team[1..] {
        let echo = [changed("docs/a.txt"), renamed("docs/a.txt", "notes/b.txt")];
        assert_eq!(computer.notice(echo).published, 0);
        assert_eq!(computer.scan(), 0);
    }
    // And it keeps working under the new name, from either side.
    team[1].write("notes/b.txt", "more");
    team[1].rename("notes/b.txt", "c.txt");
    sync(&mut team);
    assert!(team[0].root.join("c.txt").exists());
    assert_eq!(team[2].listed(), files(&[("c.txt", "more")]));
}

#[test]
fn a_renamed_folder_moves_what_is_in_it() {
    let mut team = team(2);
    for (path, text) in [
        ("docs/a.txt", "a"),
        ("docs/deep/b.txt", "b"),
        ("docs-old.txt", "c"),
    ] {
        team[0].write(path, text);
    }
    sync(&mut team);
    team[1].fetch("docs/a.txt", "a");
    // Added at the same time, so it is not part of the rename.
    team[1].write("docs/new.txt", "new");
    team[0].rename("docs", "text");
    sync(&mut team);
    assert_agreed(
        &team,
        &[
            ("docs-old.txt", "c"),
            ("docs/new.txt", "new"),
            ("text/a.txt", "a"),
            ("text/deep/b.txt", "b"),
        ],
    );
    assert_eq!(team[1].text("text/a.txt"), "a");
    assert_eq!(team[1].text("docs/new.txt"), "new");

    // Renamed by someone who has only some of its files.
    team[1].rename("text", "words");
    sync(&mut team);
    assert_eq!(team[0].text("words/deep/b.txt"), "b");
    assert!(!team[0].root.join("text").exists());
    assert_eq!(team[0].listed(), team[1].listed());
}

#[test]
fn a_rename_never_replaces_another_file() {
    let mut team = team(2);
    team[0].write("a.txt", "a");
    sync(&mut team);
    team[1].fetch("a.txt", "a");
    team[1].write("b.txt", "mine");
    team[0].rename("a.txt", "b.txt");
    sync(&mut team);
    assert_eq!(team[1].text("b.txt"), "mine");
    assert_eq!(team[1].conflicts(), ["b.txt"]);
    // The copy under the old name stays on disk, but is not brought back.
    assert_eq!(team[1].text("a.txt"), "a");
    assert_eq!(team[1].scan(), 0);

    team[1].receive("a");
    team[1].resolve("b.txt", Resolution::Both);
    sync(&mut team);
    assert_eq!(team[0].listed(), team[1].listed());
    let contents: BTreeSet<String> = team[0].listed().into_values().collect();
    assert_eq!(contents, BTreeSet::from([hash("a"), hash("mine")]));
}

#[test]
fn a_rename_keeps_edits_made_at_the_same_time() {
    let mut team = team(2);
    team[0].write("a.txt", "a");
    sync(&mut team);
    team[1].fetch("a.txt", "a");
    // Neither knew of what the other did.
    team[1].write("a.txt", "edited");
    team[0].rename("a.txt", "b.txt");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "edited"), ("b.txt", "a")]);

    // Not noticed yet when the rename arrives, so it moves along and is recorded there.
    team[0].fetch("a.txt", "edited");
    fs::write(team[1].root.join("a.txt"), "edited twice").unwrap();
    team[0].rename("a.txt", "c.txt");
    send(&mut team, 0, 1, usize::MAX);
    team[1].notice([changed("a.txt"), renamed("a.txt", "c.txt")]);
    sync(&mut team);
    assert_eq!(team[0].listed()["c.txt"], hash("edited twice"));
    assert!(!team[0].listed().contains_key("a.txt"));
    assert_eq!(team[1].text("c.txt"), "edited twice");
}

#[test]
fn renaming_one_side_of_a_conflict_keeps_both() {
    let mut team = disagreement();
    team[0].rename("a.txt", "b.txt");
    // Moving it out of the way is a decision, so nobody is asked again.
    assert!(team[0].conflicts().is_empty());
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one"), ("b.txt", "zero")]);
    assert_eq!(team[0].text("b.txt"), "zero");
    assert_eq!(team[1].text("a.txt"), "one");
}

#[test]
fn building_on_someone_elses_version_is_not_a_conflict() {
    let mut team = team(3);
    team[0].write("a.txt", "one");
    sync(&mut team);
    team[1].fetch("a.txt", "one");
    team[1].write("a.txt", "two");
    send(&mut team, 1, 2, usize::MAX);
    team[2].fetch("a.txt", "two");
    team[2].write("a.txt", "three");
    // The first one hears about the last edit before the one it builds on.
    send(&mut team, 2, 0, usize::MAX);
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "three")]);
    // Their disks still hold what they had until they fetch it.
    assert_eq!(team[0].text("a.txt"), "one");
    assert_eq!(team[1].text("a.txt"), "two");
}

#[test]
fn deleting_the_version_that_was_kept_leaves_the_other_one() {
    let mut team = disagreement();
    assert!(team[0].resolve("a.txt", Resolution::Local));
    team[0].remove("a.txt");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one")]);
}

#[test]
fn a_deleted_file_is_removed_from_every_disk() {
    let mut team = team(3);
    team[0].write("docs/deep/a.txt", "a");
    team[0].write("docs/b.txt", "b");
    sync(&mut team);
    for peer in &mut team[1..] {
        peer.fetch("docs/deep/a.txt", "a");
        peer.fetch("docs/b.txt", "b");
    }
    // Whoever deletes it need not be who wrote it.
    team[1].remove("docs/deep/a.txt");
    sync(&mut team);
    assert_agreed(&team, &[("docs/b.txt", "b")]);
    for computer in &mut team {
        assert_eq!(computer.on_disk(), files(&[("docs/b.txt", "b")]));
        assert_eq!(computer.notice([changed("docs/deep/a.txt")]).published, 0);
        assert_eq!(computer.scan(), 0);
    }
    // Folders left empty go as well.
    assert!(!team[2].root.join("docs/deep").exists());

    // The same content can come back later.
    team[0].write("docs/deep/a.txt", "a");
    sync(&mut team);
    assert_agreed(&team, &[("docs/b.txt", "b"), ("docs/deep/a.txt", "a")]);
}

#[test]
fn a_file_that_got_lost_can_be_fetched_again() {
    let both = [("docs/a.txt", "a"), ("docs/b.txt", "b")];
    for scanned in [false, true] {
        let mut team = team(2);
        for (path, text) in both {
            team[0].write(path, text);
            sync(&mut team);
            team[1].fetch(path, text);
        }
        // Whoever wrote it can lose it like anyone else, and so can a whole folder.
        for who in [0, 1] {
            if scanned {
                fs::remove_dir_all(team[who].root.join("docs")).unwrap();
                assert_eq!(team[who].scan(), 0);
            } else {
                team[who].lose("docs/a.txt");
                team[who].lose("docs/b.txt");
            }
            sync(&mut team);
            assert_agreed(&team, &both);
            assert_eq!(team[1 - who].on_disk(), files(&both));
            for (path, text) in both {
                assert!(!team[who].entry(path).unwrap().cached);
                assert!(team[who].fetch(path, text));
                assert!(team[who].entry(path).unwrap().cached);
            }
            assert_eq!(team[who].scan(), 0);
        }
        // It can still be deleted by someone who lost it.
        team[1].lose("docs/a.txt");
        let (project, file) = (team[1].project, team[1].entry("docs/a.txt").unwrap());
        assert!(team[1].chat.delete_project_file(project, "docs/a.txt", file.hash).unwrap());
        sync(&mut team);
        assert_agreed(&team, &both[1..]);
        assert!(!team[0].root.join("docs/a.txt").exists());
    }
}

#[test]
fn a_rename_into_the_place_of_a_lost_file_can_be_settled() {
    for (choice, kept) in [(Resolution::Local, "mine"), (Resolution::Remote, "theirs")] {
        let mut team = team(2);
        team[1].write("b.txt", "theirs");
        sync(&mut team);
        team[0].fetch("b.txt", "theirs");
        team[0].write("a.txt", "mine");
        team[0].lose("a.txt");
        team[1].rename("b.txt", "a.txt");
        sync(&mut team);
        assert_eq!(team[0].text("a.txt"), "theirs");
        assert_eq!(team[0].conflicts(), ["a.txt"]);
        team[0].receive("theirs");
        assert!(team[0].resolve("a.txt", choice));
        sync(&mut team);
        assert!(team[0].conflicts().is_empty());
        assert_eq!(team[0].listed(), files(&[("a.txt", kept)]));
        assert!(team[0].fetch("a.txt", kept));
        assert_eq!(team[0].text("a.txt"), kept);
    }
}

#[test]
fn a_conflict_over_an_outdated_copy_can_be_settled() {
    for (choice, kept) in [(Resolution::Local, "two"), (Resolution::Remote, "theirs")] {
        let mut team = team(3);
        team[0].write("b.txt", "one");
        sync(&mut team);
        team[1].fetch("b.txt", "one");
        team[0].write("b.txt", "two");
        send(&mut team, 0, 1, usize::MAX);
        // Without having fetched the newer version.
        team[1].rename("b.txt", "a.txt");
        team[2].write("a.txt", "theirs");
        sync(&mut team);
        assert_eq!(team[1].conflicts(), ["a.txt"]);
        assert_eq!(team[1].text("a.txt"), "one");
        team[1].receive("theirs");
        // Edits that Duplex has not seen yet are never replaced.
        fs::write(team[1].root.join("a.txt"), "unseen").unwrap();
        let project = team[1].project;
        assert!(team[1].chat.resolve_conflict(project, "a.txt", choice).is_err());
        fs::write(team[1].root.join("a.txt"), "one").unwrap();
        assert!(team[1].resolve("a.txt", choice));
        assert_eq!(team[1].listed()["a.txt"], hash(kept));
    }
}

#[test]
fn writing_a_lost_file_again_is_an_edit() {
    let mut team = team(2);
    team[0].write("a.txt", "one");
    sync(&mut team);
    team[1].fetch("a.txt", "one");
    // Switching between branches looks like this.
    team[1].lose("a.txt");
    team[1].write("a.txt", "two");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "two")]);
    // But it does not replace what was written in the meantime.
    team[0].fetch("a.txt", "two");
    team[1].lose("a.txt");
    team[0].write("a.txt", "three");
    sync(&mut team);
    team[1].write("a.txt", "four");
    sync(&mut team);
    assert!(team.iter().all(|computer| computer.conflicts() == ["a.txt"]));
}

#[test]
fn a_conflict_can_be_settled_without_the_lost_version() {
    let mut team = disagreement();
    team[0].lose("a.txt");
    sync(&mut team);
    assert_eq!(team[1].text("a.txt"), "one");
    team[0].receive("one");
    assert!(team[0].resolve("a.txt", Resolution::Remote));
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "one")]);
    assert_eq!(team[0].text("a.txt"), "one");
}

#[test]
fn deleting_from_the_list_needs_no_copy_of_the_file() {
    for outdated in [false, true] {
        let mut team = team(3);
        team[0].write("a.txt", "one");
        sync(&mut team);
        if outdated {
            team[1].fetch("a.txt", "one");
            team[0].write("a.txt", "two");
            sync(&mut team);
        }
        let file = team[1].entry("a.txt").unwrap();
        assert!(!file.cached);
        if outdated {
            fs::remove_file(team[1].root.join("a.txt")).unwrap();
        }
        let project = team[1].project;
        let published = team[1]
            .chat
            .record_local_file(project, "a.txt", file.hash, file.size, file.modified, true)
            .unwrap();
        assert!(published);
        sync(&mut team);
        assert_agreed(&team, &[]);
        assert!(team.iter().all(|computer| computer.on_disk().is_empty()));
    }
}

#[test]
fn a_deletion_spares_edits_it_had_not_seen() {
    let mut team = team(2);
    team[0].write("a.txt", "a");
    sync(&mut team);
    team[1].fetch("a.txt", "a");
    // Not even noticed here yet.
    fs::write(team[1].root.join("a.txt"), "edited").unwrap();
    team[0].remove("a.txt");
    sync(&mut team);
    assert_eq!(team[1].text("a.txt"), "edited");
    team[1].notice([changed("a.txt")]);
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "edited")]);
}

#[test]
fn ignoring_a_file_removes_it_from_no_disk() {
    let mut team = team(2);
    team[0].write("a.txt", "a");
    team[0].write("b.txt", "b");
    sync(&mut team);
    team[1].fetch("a.txt", "a");
    team[0].unlist("a.txt");
    sync(&mut team);
    assert_agreed(&team, &[("b.txt", "b")]);
    assert_eq!(team[0].text("a.txt"), "a");
    assert_eq!(team[1].text("a.txt"), "a");
    assert_eq!(team[1].scan(), 0);
}

#[test]
fn an_emptied_project_folder_empties_no_other() {
    let mut team = team(2);
    team[0].write("a.txt", "a");
    sync(&mut team);
    team[1].fetch("a.txt", "a");
    // Made again after it went missing, or a drive that is not mounted.
    fs::remove_file(team[0].root.join("a.txt")).unwrap();
    team[0].scan();
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "a")]);
    assert_eq!(team[1].text("a.txt"), "a");
}

#[test]
#[cfg(windows)]
fn a_deletion_waits_until_the_file_is_no_longer_in_use() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let mut team = team(2);
    team[0].write("a.txt", "a");
    team[0].write("b.txt", "b");
    sync(&mut team);
    team[1].fetch("a.txt", "a");
    let path = team[1].root.join("a.txt");
    let open = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .unwrap();
    team[0].remove("a.txt");
    sync(&mut team);
    assert_eq!(team[1].text("a.txt"), "a");
    drop(open);
    assert_eq!(team[1].scan(), 0);
    assert!(!path.exists());
    sync(&mut team);
    assert_agreed(&team, &[("b.txt", "b")]);
}

#[test]
fn a_leftover_copy_does_not_count_for_a_later_file() {
    for scanned in [false, true] {
        let mut team = team(2);
        team[0].write("a.txt", "a");
        sync(&mut team);
        team[1].fetch("a.txt", "a");
        team[0].unlist("a.txt");
        sync(&mut team);
        // Still on this disk, though nobody lists it, until it gets another name.
        if scanned {
            team[1].move_on_disk("a.txt", "b.txt");
            team[1].scan();
        } else {
            team[1].rename("a.txt", "b.txt");
        }
        sync(&mut team);
        team[0].write("a.txt", "a");
        sync(&mut team);
        assert!(!team[1].entry("a.txt").unwrap().cached);
        assert_eq!(team[1].scan(), 0);
        assert_agreed(&team, &[("a.txt", "a"), ("b.txt", "a")]);
    }
}

#[test]
fn renaming_a_folder_does_not_bring_back_what_was_deleted_from_it() {
    let mut team = team(2);
    team[0].write("docs/a.txt", "a");
    team[0].write("docs/b.txt", "b");
    sync(&mut team);
    team[1].fetch("docs/a.txt", "a");
    team[1].fetch("docs/b.txt", "b");
    team[0].unlist("docs/a.txt");
    fs::remove_file(team[0].root.join("docs/a.txt")).unwrap();
    sync(&mut team);
    team[1].rename("docs", "text");
    assert_eq!(team[1].scan(), 0);
    sync(&mut team);
    assert_agreed(&team, &[("text/b.txt", "b")]);
    // The only file in there was taken off the list, and nothing else is known about the folder.
    team[0].unlist("text/b.txt");
    sync(&mut team);
    team[1].rename("text", "more");
    assert_eq!(team[1].scan(), 0);
    assert_agreed(&team, &[]);
    // It is still a file like any other once something is done with it.
    team[1].write("more/b.txt", "new");
    sync(&mut team);
    assert_agreed(&team, &[("more/b.txt", "new")]);
}

#[test]
fn losing_an_outdated_copy_keeps_the_newer_version() {
    let mut team = team(2);
    team[0].write("a.txt", "one");
    sync(&mut team);
    team[1].fetch("a.txt", "one");
    team[0].write("a.txt", "two");
    sync(&mut team);
    team[1].lose("a.txt");
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "two")]);
    assert!(!team[1].entry("a.txt").unwrap().cached);
    team[1].fetch("a.txt", "two");
    team[1].remove("a.txt");
    sync(&mut team);
    assert_agreed(&team, &[]);
}

#[test]
fn only_the_casing_of_a_name_can_change() {
    let mut team = team(2);
    team[0].write("docs/readme.md", "text");
    sync(&mut team);
    team[1].fetch("docs/readme.md", "text");
    team[0].rename("docs", "Docs");
    team[0].rename("Docs/readme.md", "Docs/README.md");
    sync(&mut team);
    assert_agreed(&team, &[("Docs/README.md", "text")]);
    for computer in &mut team {
        assert_eq!(
            computer.on_disk().into_keys().collect::<Vec<_>>(),
            ["Docs/README.md"]
        );
        assert_eq!(computer.scan(), 0);
    }
}

#[test]
fn changes_made_while_closed_are_found_by_a_scan() {
    let mut team = team(2);
    for (path, text) in [
        ("edited.txt", "old"),
        ("deleted.txt", "gone"),
        ("here/a.txt", "a"),
        ("here/b.txt", "b"),
        ("empty/__init__.py", ""),
    ] {
        team[0].write(path, text);
        sync(&mut team);
        team[1].fetch(path, text);
    }
    let root = team[0].root.clone();
    fs::write(root.join("edited.txt"), "new").unwrap();
    fs::write(root.join("created.txt"), "created").unwrap();
    fs::write(root.join("blank.txt"), "").unwrap();
    fs::remove_file(root.join("deleted.txt")).unwrap();
    fs::remove_file(root.join("empty/__init__.py")).unwrap();
    team[0].move_on_disk("here", "there");
    team[0].scan();
    assert_eq!(team[0].scan(), 0);
    let old = team[0].entry("here/a.txt").unwrap();
    assert_eq!(old.moved_to.as_deref(), Some("there/a.txt"));
    // Two empty files have nothing in common but that.
    assert!(
        team[0]
            .entry("empty/__init__.py")
            .unwrap()
            .moved_to
            .is_none()
    );

    sync(&mut team);
    assert_agreed(
        &team,
        &[
            ("blank.txt", ""),
            ("created.txt", "created"),
            ("deleted.txt", "gone"),
            ("edited.txt", "new"),
            ("empty/__init__.py", ""),
            ("there/a.txt", "a"),
            ("there/b.txt", "b"),
        ],
    );
    assert_eq!(team[1].text("there/a.txt"), "a");
}

#[test]
fn a_scan_does_not_undo_what_peers_did() {
    let mut team = team(2);
    team[0].write("deleted.txt", "gone");
    team[0].write("edited.txt", "old");
    sync(&mut team);
    team[1].fetch("deleted.txt", "gone");
    team[1].fetch("edited.txt", "old");
    team[0].remove("deleted.txt");
    team[0].write("edited.txt", "new");
    sync(&mut team);
    // Neither change has reached this disk, and neither is a change of its own.
    assert_eq!(team[1].scan(), 0);
    team[1].notice([changed("edited.txt"), changed("deleted.txt")]);
    sync(&mut team);
    assert_agreed(&team, &[("edited.txt", "new")]);
    // An older copy is not up to date just because the new content is around.
    team[1].receive("new");
    assert!(!team[1].entry("edited.txt").unwrap().cached);
    team[1].fetch("edited.txt", "new");
    assert!(team[1].entry("edited.txt").unwrap().cached);

    // Editing the outdated copy is a conflict, seen right here.
    team[0].write("edited.txt", "newer");
    sync(&mut team);
    team[1].write("edited.txt", "mine");
    assert_eq!(team[1].conflicts(), ["edited.txt"]);
    // Writing a deleted file again does bring it back.
    team[1].write("deleted.txt", "back");
    sync(&mut team);
    assert_eq!(team[0].listed()["deleted.txt"], hash("back"));
}

#[test]
fn a_missing_project_folder_deletes_nothing() {
    let mut team = team(2);
    team[0].write("a.txt", "a");
    sync(&mut team);
    fs::remove_dir_all(&team[0].root).unwrap();
    team[0].notice([changed("a.txt")]);
    // Opening the database makes the folder again.
    team[0].chat = Chat::open(team[0].dir.join("a.db")).unwrap();
    assert!(team[0].root.is_dir());
    assert_eq!(team[0].scan(), 0);
    sync(&mut team);
    assert_agreed(&team, &[("a.txt", "a")]);
    assert!(!team[0].entry("a.txt").unwrap().cached);
}

#[test]
#[cfg(windows)]
fn a_file_that_cannot_be_read_is_not_deleted() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut team = team(1);
    team[0].write("busy.txt", "text");
    let path = team[0].root.join("busy.txt");
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert_eq!(team[0].scan(), 0);
    assert_eq!(team[0].notice([changed("busy.txt")]).published, 0);
    assert_eq!(team[0].listed(), files(&[("busy.txt", "text")]));
    drop(lock);
}

#[test]
fn older_versions_arriving_late_change_nothing() {
    let mut team = team(3);
    team[0].write("docs/a.txt", "a");
    sync(&mut team);
    team[1].fetch("docs/a.txt", "a");
    team[1].write("docs/a.txt", "edited");
    send(&mut team, 1, 0, usize::MAX);
    team[0].receive("edited");
    team[0].resolve("docs/a.txt", Resolution::Remote);
    // The last computer hears about the new name before the edit made under the old one.
    team[0].rename("docs", "text");
    send(&mut team, 0, 2, usize::MAX);
    assert_eq!(team[2].listed(), files(&[("text/a.txt", "edited")]));
    send(&mut team, 1, 2, usize::MAX);
    assert_eq!(team[2].listed(), files(&[("text/a.txt", "edited")]));
    sync(&mut team);
    assert_agreed(&team, &[("text/a.txt", "edited")]);
}

#[test]
fn renaming_what_was_never_fetched_keeps_its_source() {
    let mut team = team(3);
    team[0].write("docs/here.txt", "here");
    team[1].write("docs/far.txt", "far");
    send(&mut team, 1, 0, usize::MAX);
    // Its own files move on disk, the other one only in name.
    team[0].rename("docs", "text");
    send(&mut team, 0, 2, usize::MAX);
    sync(&mut team);
    assert_agreed(&team, &[("text/far.txt", "far"), ("text/here.txt", "here")]);
    assert_eq!(team[1].text("text/far.txt"), "far");
    for (viewer, computer) in team.iter().enumerate() {
        let author = computer.entry("text/far.txt").unwrap().author;
        assert_eq!(whois(&team, viewer, author).id, team[1].id);
    }
}

/// Small and repeatable, which is all these tests need.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

/// Whatever people do, and in whatever order the changes arrive, everyone ends up with the
/// same list, every listed file exists somewhere, and no one's disk differs unnoticed.
#[test]
fn everyone_ends_up_with_the_same_files() {
    const NAMES: [&str; 6] = [
        "a.txt",
        "b.txt",
        "docs/a.txt",
        "docs/c.txt",
        "text/a.txt",
        "d",
    ];
    const CHOICES: [Resolution; 3] = [Resolution::Remote, Resolution::Both, Resolution::Local];
    const FOLDERS: [&str; 4] = ["docs", "text", "more", "docs/deep"];
    // More than enough to look for something in particular: DUPLEX_SEEDS=5000
    let seeds = std::env::var("DUPLEX_SEEDS")
        .ok()
        .and_then(|n| n.parse().ok());
    let first = std::env::var("DUPLEX_FIRST")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    for seed in first..=seeds.unwrap_or(60u64) {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut team = team(2 + seed as usize % 2);
        let mut texts: BTreeMap<String, String> = BTreeMap::new();
        let mut log = Vec::new();
        for step in 0..40 {
            let who = dice.roll(team.len());
            let name = NAMES[dice.roll(NAMES.len())];
            let root = team[who].root.clone();
            match dice.roll(14) {
                0..=2 if !root.join(name).exists() || root.join(name).is_file() => {
                    let text = format!("{seed}-{step}");
                    let parent = root.join(name).parent().unwrap().to_path_buf();
                    if parent.is_file() {
                        continue;
                    }
                    texts.insert(hash(&text), text.clone());
                    log.push(format!("{who} writes {name}: {text}"));
                    team[who].write(name, &text);
                }
                3 if root.join(name).is_file()
                    && team[who].listed().contains_key(name) =>
                {
                    log.push(format!("{who} removes {name}"));
                    team[who].remove(name);
                }
                13 if root.join(name).is_file() => {
                    log.push(format!("{who} loses {name}"));
                    team[who].lose(name);
                }
                4 | 5 => {
                    let to = NAMES[dice.roll(NAMES.len())];
                    if root.join(name).is_file() && !root.join(to).exists() {
                        log.push(format!("{who} renames {name} to {to}"));
                        team[who].rename(name, to);
                    }
                }
                6 => {
                    let (from, to) = (
                        FOLDERS[dice.roll(FOLDERS.len())],
                        FOLDERS[dice.roll(FOLDERS.len())],
                    );
                    if root.join(from).is_dir()
                        && !root.join(to).exists()
                        && !to.starts_with(&format!("{from}/"))
                    {
                        log.push(format!("{who} renames folder {from} to {to}"));
                        team[who].rename(from, to);
                    }
                }
                7 => {
                    // With the app closed, so only a scan finds it.
                    let to = NAMES[dice.roll(NAMES.len())];
                    if root.join(name).is_file() && !root.join(to).exists() {
                        log.push(format!("{who} renames {name} to {to} while closed"));
                        team[who].move_on_disk(name, to);
                        team[who].scan();
                    }
                }
                8 | 9 => {
                    let files = team[who].current();
                    if let Some(file) = files.get(dice.roll(files.len().max(1)))
                        && !file.cached
                    {
                        log.push(format!("{who} fetches {}", file.path));
                        team[who].fetch(&file.path, &texts[&file.hash.to_hex().to_string()]);
                    }
                }
                10 => {
                    let open = team[who].conflicts();
                    if let Some(path) = open.get(dice.roll(open.len().max(1))) {
                        let theirs = team[who].entry(path).unwrap().conflict.unwrap().remote_hash;
                        let text = texts[&theirs.to_hex().to_string()].clone();
                        team[who].receive(&text);
                        let choice = CHOICES[dice.roll(3)];
                        log.push(format!("{who} settles {path}: {choice:?}"));
                        team[who].resolve(path, choice);
                    }
                }
                _ => {
                    let to = dice.roll(team.len());
                    if to != who {
                        let limit = 1 + dice.roll(4);
                        log.push(format!("{limit} changes from {who} to {to}"));
                        send(&mut team, who, to, limit);
                        // What their own watcher and the next start see must not matter.
                        team[to].scan();
                    }
                }
            }
        }
        sync(&mut team);
        for _ in 0..40 {
            let Some((who, path)) = team
                .iter()
                .enumerate()
                .find_map(|(i, c)| Some((i, c.conflicts().into_iter().next()?)))
            else {
                break;
            };
            let conflict = team[who].entry(&path).unwrap().conflict.unwrap();
            let theirs = conflict.remote_hash;
            // A choice between two versions needs both of them.
            let author = whois(&team, who, conflict.remote_author);
            let offered = author.chat.open_shared_content(theirs).is_ok();
            assert!(
                offered,
                "seed {seed}: {who} cannot get {path}\n  {}",
                log.join("\n  ")
            );
            let text = texts[&theirs.to_hex().to_string()].clone();
            team[who].receive(&text);
            let choice = CHOICES[dice.roll(3)];
            log.push(format!("{who} settles {path}: {choice:?}"));
            team[who].resolve(&path, choice);
            sync(&mut team);
        }
        let story = || log.join("\n  ");
        for computer in &mut team {
            assert!(
                computer.conflicts().is_empty(),
                "seed {seed}\n  {}",
                story()
            );
            assert_eq!(computer.scan(), 0, "seed {seed}\n  {}", story());
        }
        let expected = team[0].listed();
        for (i, computer) in team.iter().enumerate() {
            assert_eq!(
                computer.listed(),
                expected,
                "seed {seed}, {i}\n  {}",
                story()
            );
            for file in computer.current() {
                // Shown as up to date only if it is.
                if file.cached && file.base_hash.is_some() {
                    let text = &texts[&file.hash.to_hex().to_string()];
                    assert_eq!(
                        &computer.text(&file.path),
                        text,
                        "seed {seed}\n  {}",
                        story()
                    );
                }
            }
        }
        for (viewer, computer) in team.iter().enumerate() {
            for file in computer.current() {
                let author = whois(&team, viewer, file.author);
                let offered = author.chat.open_shared_content(file.hash).is_ok();
                assert!(
                    offered,
                    "seed {seed}: nobody has {}\n  {}",
                    file.path,
                    story()
                );
            }
        }
    }
}

#[test]
fn deleting_a_project_hides_it_for_everyone() {
    let mut team = team(2);
    team[0].write("notes.txt", "hello");
    sync(&mut team);
    assert_eq!(team[1].current().len(), 1);

    let project = team[0].project;
    assert!(team[0].chat.delete_project(project).unwrap());
    // Deleting again changes nothing and announces nothing new.
    assert!(!team[0].chat.delete_project(project).unwrap());
    sync(&mut team);

    for computer in &team {
        assert!(computer.chat.projects().unwrap().is_empty());
        assert!(
            computer
                .chat
                .channels()
                .unwrap()
                .iter()
                .all(|c| c.project.is_none())
        );
    }
    // The folder and its files stay on disk.
    assert!(team[0].root.join("notes.txt").is_file());
}

#[test]
fn a_deleted_project_stays_deleted_when_a_peer_keeps_working() {
    let mut team = team(2);
    team[0].write("notes.txt", "hello");
    sync(&mut team);
    let project = team[0].project;
    team[0].chat.delete_project(project).unwrap();

    // This peer has not heard yet: it edits files, rebadges the project and
    // posts in the project's channel.
    team[1].write("later.txt", "after");
    let peer_project = team[1].project;
    team[1]
        .chat
        .set_project_badge(peer_project, "New badge")
        .unwrap();
    let default = team[1]
        .chat
        .channels()
        .unwrap()
        .into_iter()
        .find(|c| c.project == Some(team[1].project) && c.is_default)
        .unwrap()
        .id;
    team[1]
        .chat
        .send_message(default, "still here?", None, &[], &[])
        .unwrap();

    sync(&mut team);
    for _ in 0..2 {
        for computer in &team {
            assert!(computer.chat.projects().unwrap().is_empty());
            assert!(
                computer
                    .chat
                    .channels()
                    .unwrap()
                    .iter()
                    .all(|c| c.project.is_none())
            );
        }
        sync(&mut team);
    }
}

#[test]
fn recreating_a_deleted_project_revives_it_for_everyone() {
    let mut team = team(2);
    team[0].write("notes.txt", "hello");
    sync(&mut team);
    let default_before = team[0]
        .chat
        .channels()
        .unwrap()
        .into_iter()
        .find(|c| c.project == Some(team[0].project) && c.is_default)
        .unwrap()
        .id;
    let project = team[0].project;
    team[0].chat.delete_project(project).unwrap();
    sync(&mut team);
    assert!(team[1].chat.projects().unwrap().is_empty());

    let revived = team[0].chat.create_project("Engine").unwrap();
    assert_eq!(revived, default_before);
    assert_eq!(team[0].chat.projects().unwrap().len(), 1);
    sync(&mut team);

    for computer in &team {
        assert_eq!(computer.chat.projects().unwrap().len(), 1);
        assert!(
            computer
                .chat
                .channels()
                .unwrap()
                .iter()
                .any(|c| c.project.is_some() && c.is_default)
        );
    }
    // The retained history comes back with it.
    assert!(team[1].current().iter().any(|f| f.path == "notes.txt"));
}
