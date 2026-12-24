//! What the team pinned to the board, and why.

use super::{ProjectSnapshot, Runner, clip_chars, format_ts_short, opt_str, opt_u32};
use duplex_agent::ToolSpec;
use duplex_chat::{Pin, PinItem};

const TEXT_CHARS: usize = 800;

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "list_pins".into(),
        description: "Notes, files, images and messages pinned to the board, with why (pass project=\"*\" for all).".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "project": { "type": "string" },
                "offset": { "type": "integer" },
            },
            "required": [],
        }),
    }]
}

/// The path a pinned file goes by now, and whether it still exists.
fn current<'a>(project: Option<&'a ProjectSnapshot>, path: &'a str) -> (&'a str, bool) {
    let mut path = path;
    // Names can go round in circles.
    for _ in 0..16 {
        let entry = project.and_then(|p| p.file_entries.iter().find(|f| f.path == path));
        match entry {
            Some(file) if !file.deleted => return (path, true),
            Some(file) => match &file.moved_to {
                Some(to) => path = to,
                None => return (path, false),
            },
            None => return (path, false),
        }
    }
    (path, false)
}

pub(super) fn list_pins(runner: &mut Runner<'_>, args: &serde_json::Value) -> String {
    let scope = runner.scope;
    // The workspace's own pins concern every project.
    let only = match opt_str(args, "project") {
        Some("*") => None,
        None if !scope.has_project => None,
        name => match scope.resolve_project(name) {
            Ok(project) => Some(project.id),
            Err(e) => return e,
        },
    };
    let db = match runner.chat() {
        Ok(db) => db,
        Err(e) => return e,
    };
    let (pins, channels) = match db.pins().and_then(|pins| Ok((pins, db.channels()?))) {
        Ok(found) => found,
        Err(e) => return format!("Could not read pins: {e}"),
    };
    let pins: Vec<Pin> = pins
        .into_iter()
        .filter(|pin| pin.project.is_none() || only.is_none() || pin.project == only)
        .collect();
    let offset = opt_u32(args, "offset", 0, u32::MAX) as usize;
    if pins.is_empty() {
        return "Nothing is pinned.".into();
    }
    let mut out = format!("{} pin(s):\n", pins.len());
    for (i, pin) in pins.iter().enumerate().skip(offset) {
        let project = pin.project.and_then(|id| scope.projects.iter().find(|p| p.id == id));
        let what = match &pin.item {
            PinItem::Note(text) => format!("note: {}", clip_chars(text, TEXT_CHARS)),
            PinItem::Image { name, .. } => format!("image: {name}"),
            PinItem::File { name, size, .. } => format!("file: {name} ({size}B)"),
            PinItem::ProjectFile(path) => match current(project, path) {
                (path, true) => format!("project file: {path}"),
                (path, false) => format!("project file: {path} (deleted)"),
            },
            PinItem::Message(_) => match &pin.message {
                Some(message) => {
                    let channel = channels.iter().find(|c| c.id == message.channel);
                    format!(
                        "message by {} in #{} (seq={}): {}",
                        scope.peer_label(message.author),
                        channel.map_or("channel", |c| c.name.as_str()),
                        message.seq,
                        clip_chars(&message.body, TEXT_CHARS),
                    )
                }
                None => "message (deleted or not received yet)".into(),
            },
        };
        let mut line = format!(
            "- [{}] {} | pinned by {} {}",
            project.map_or("workspace", |p| p.name.as_str()),
            what.replace('\n', "\n  "),
            scope.peer_label(pin.author),
            format_ts_short(pin.created),
        );
        if !pin.why.is_empty() {
            line.push_str(&format!(" | why: {}", pin.why));
        }
        line.push('\n');
        if out.len() + line.len() > super::MAX_TOOL_OUTPUT_BYTES - 64 {
            out.push_str(&format!("… more; pass offset={i}\n"));
            break;
        }
        out.push_str(&line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{run, tests::demo_scope};
    use duplex_chat::{Chat, PinItem};
    use duplex_core::Uuid;

    #[test]
    fn pins_are_listed_with_their_reasons_and_in_pages() {
        let dir = std::env::temp_dir().join(format!("duplex-tools-pins-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ws.sqlite3");
        let mut db = Chat::open(&path).unwrap();
        db.create_project("demo").unwrap();
        db.create_project("Relay").unwrap();
        let project = db.project_by_name("demo").unwrap().unwrap().id;
        let other = db.project_by_name("Relay").unwrap().unwrap().id;
        let channel = db.channels().unwrap()[0].id;
        let mut scope = demo_scope(None, Some(path));
        scope.project_id = Some(project);
        scope.projects[0].id = project;
        assert_eq!(run(&scope, "list_pins", "{}"), "Nothing is pinned.");

        let message = db.send(channel, "ship on friday", None, &[]).unwrap();
        db.create_pin(None, PinItem::Message(message.0), "deadline").unwrap();
        db.create_pin(Some(project), PinItem::ProjectFile("a.rs".into()), "start here").unwrap();
        db.create_pin(Some(other), PinItem::Note("elsewhere".into()), "").unwrap();
        let mine = run(&scope, "list_pins", "{}");
        assert!(mine.contains("project file: a.rs |"), "{mine}");
        assert!(mine.contains("why: start here"));
        assert!(mine.contains("ship on friday") && mine.contains("why: deadline"));
        assert!(!mine.contains("elsewhere"));
        assert!(run(&scope, "list_pins", r#"{"project":"*"}"#).contains("elsewhere"));

        for i in 0..40 {
            let text = format!("n{i} {}", "x".repeat(700));
            db.create_pin(None, PinItem::Note(text), "").unwrap();
        }
        let (mut seen, mut offset) = (0, 0);
        loop {
            let page = run(&scope, "list_pins", &format!(r#"{{"offset":{offset}}}"#));
            seen += page.matches("\n- [").count();
            match page.split_once("pass offset=") {
                Some((_, next)) => offset = next.trim().parse().unwrap(),
                None => break,
            }
        }
        assert_eq!(seen, 42);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
