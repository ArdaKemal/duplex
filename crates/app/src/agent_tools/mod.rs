//! Consolidated local tools for workspace-wide file, history, and chat access.
//!
//! Tools run on GPUI's background executor against a [`Scope`] snapshot taken
//! on the UI thread. [`Runner`] lazily opens a single read-only SQLite handle
//! via [`duplex_chat::Chat::open_existing`], reuses it across turns, and keeps
//! every tool page bounded to [`MAX_TOOL_OUTPUT_BYTES`] while keeping all data
//! reachable through pagination.

mod chat;
mod files;
mod pins;
mod workspace;

use super::project_sync::ProjectSync;
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use duplex_agent::ToolSpec;
use duplex_chat::Chat;
use duplex_core::{PeerId, ProjectId};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Per-call page ceiling (~3.2k tokens); all tools support pagination so no
/// content is unreachable.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 12 * 1024;

/// Metadata for one file in a snapshotted project.
#[derive(Clone, Debug)]
pub struct FileSnapshot {
    pub path: String,
    pub hash: String,
    pub size: u64,
    pub modified: i64,
    pub deleted: bool,
    pub version: u64,
    pub author: PeerId,
    pub cached: bool,
    pub stored: bool,
    pub moved_to: Option<String>,
    pub conflict: Option<ConflictSnapshot>,
}

/// Metadata for an unresolved file conflict.
#[derive(Clone, Debug)]
pub struct ConflictSnapshot {
    pub remote_hash: String,
    pub remote_size: u64,
    pub remote_author: PeerId,
    pub stored: bool,
}

/// Complete snapshot of one workspace project, enabling cross-project inspection.
#[derive(Clone, Debug)]
pub struct ProjectSnapshot {
    pub id: ProjectId,
    pub name: String,
    pub root_dir: Option<String>,
    pub files: usize,
    pub bytes: u64,
    pub conflicts: usize,
    pub remote: usize,
    pub contributors: Vec<PeerId>,
    /// Current non-deleted `(path, size)` pairs for fast listing & search.
    pub file_list: Vec<(String, u64)>,
    /// Full file metadata including deleted, moved and conflicted entries.
    pub file_entries: Vec<FileSnapshot>,
}

/// Summary of a known or connected peer.
#[derive(Clone, Debug)]
pub struct PeerSnapshot {
    pub name: String,
    pub online: bool,
    pub projects: Vec<String>,
}

/// What the tools need from the workspace, snapshotted so the background task
/// owns it without borrowing the view.
#[derive(Clone, Debug)]
pub struct Scope {
    pub workspace_name: String,
    pub name: String,
    pub has_project: bool,
    pub project_id: Option<ProjectId>,
    /// Paths and sizes of the active project's current non-deleted files.
    pub files: Vec<(String, u64)>,
    /// Full file metadata of the active project.
    pub file_entries: Vec<FileSnapshot>,
    /// The active project's local folder, when it has one.
    pub root_dir: Option<String>,
    pub projects: Vec<ProjectSnapshot>,
    /// How much is pinned to the workspace and to the active project.
    pub pins: usize,
    pub peers: Vec<PeerSnapshot>,
    pub peer_names: HashMap<PeerId, String>,
    pub last_seen_seq: i64,
    /// Previous session's Unix timestamp for "since last online" file queries.
    pub last_online_at: Option<i64>,
    /// Path to the workspace SQLite database for background chat/history reads.
    pub db_path: Option<PathBuf>,
}

impl Scope {
    pub fn from_context(
        sync: &ProjectSync,
        peer_names: HashMap<PeerId, String>,
        online_peers: HashSet<PeerId>,
        last_seen_seq: i64,
        last_online_at: Option<i64>,
        db_path: Option<PathBuf>,
    ) -> Self {
        let active_project = sync.selected_project();
        let name = active_project
            .map(|p| p.name.clone())
            .unwrap_or_else(|| sync.workspace_name.clone());

        let mut projects = Vec::with_capacity(sync.projects.len());
        let mut peer_projects: HashMap<PeerId, Vec<String>> = HashMap::new();
        for p in &sync.projects {
            let stats = sync.stats(p.id);
            let contributors = sync.contributors.get(&p.id).cloned().unwrap_or_default();
            for &cid in &contributors {
                peer_projects.entry(cid).or_default().push(p.name.clone());
            }
            let file_entries: Vec<FileSnapshot> = sync
                .files
                .get(&p.id)
                .map(|list| {
                    list.iter()
                        .map(|f| FileSnapshot {
                            path: f.path.clone(),
                            hash: f.hash.to_hex().to_string(),
                            size: f.size,
                            modified: f.modified,
                            deleted: f.deleted,
                            version: f.version,
                            author: f.author,
                            cached: f.cached,
                            stored: f.stored,
                            moved_to: f.moved_to.clone(),
                            conflict: f.conflict.as_ref().map(|c| ConflictSnapshot {
                                remote_hash: c.remote_hash.to_hex().to_string(),
                                remote_size: c.remote_size,
                                remote_author: c.remote_author,
                                stored: c.stored,
                            }),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let file_list = file_entries
                .iter()
                .filter(|f| !f.deleted)
                .map(|f| (f.path.clone(), f.size))
                .collect();
            projects.push(ProjectSnapshot {
                id: p.id,
                name: p.name.clone(),
                root_dir: p.root_dir.clone(),
                files: stats.files,
                bytes: stats.bytes,
                conflicts: stats.conflicts,
                remote: stats.remote,
                contributors,
                file_list,
                file_entries,
            });
        }

        let active_snap = active_project
            .and_then(|ap| projects.iter().find(|p| p.id == ap.id));
        let files = active_snap
            .map(|p| p.file_list.clone())
            .unwrap_or_default();
        let file_entries = active_snap
            .map(|p| p.file_entries.clone())
            .unwrap_or_default();

        let mut seen_peers = HashSet::new();
        let mut peers = Vec::new();
        for &id in sync
            .known_peers
            .iter()
            .chain(online_peers.iter())
            .chain(peer_names.keys())
        {
            if !seen_peers.insert(id) {
                continue;
            }
            let name = peer_names
                .get(&id)
                .cloned()
                .unwrap_or_else(|| short_peer_id(id));
            peers.push(PeerSnapshot {
                name,
                online: online_peers.contains(&id),
                projects: peer_projects.remove(&id).unwrap_or_default(),
            });
        }
        peers.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.cmp(&b.name)));

        Self {
            workspace_name: sync.workspace_name.clone(),
            name,
            has_project: active_project.is_some(),
            project_id: active_project.map(|p| p.id),
            files,
            file_entries,
            root_dir: active_project.and_then(|p| p.root_dir.clone()),
            projects,
            pins: sync.pins(None).len()
                + active_project.map_or(0, |p| sync.pins(Some(p.id)).len()),
            peers,
            peer_names,
            last_seen_seq,
            last_online_at,
            db_path,
        }
    }

    pub(super) fn peer_label(&self, id: PeerId) -> String {
        self.peer_names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| short_peer_id(id))
    }

    /// Resolves a project by optional name (case-insensitive), defaulting to
    /// the currently selected project.
    pub(super) fn resolve_project(&self, name: Option<&str>) -> Result<&ProjectSnapshot, String> {
        if let Some(target) = name {
            let lower = target.to_lowercase();
            return self
                .projects
                .iter()
                .find(|p| p.name.to_lowercase() == lower)
                .ok_or_else(|| format!("Project not found: {target}"));
        }
        if let Some(pid) = self.project_id
            && let Some(p) = self.projects.iter().find(|p| p.id == pid)
        {
            return Ok(p);
        }
        if self.projects.len() == 1 {
            return Ok(&self.projects[0]);
        }
        Err("No project is selected. Pass `project` (see `get_workspace_info`).".into())
    }
}

/// Concise human-readable status line shown in the UI while a tool is running.
pub fn status_label(name: &str, arguments: &str) -> String {
    let args = parse_args(arguments);
    match name {
        "list_files" => match opt_str(&args, "project") {
            Some(p) => format!("Listing files in {p}…"),
            None => "Listing files…".into(),
        },
        "read_file" => match opt_str(&args, "path") {
            Some(path) => format!("Reading {path}…"),
            None => "Reading file…".into(),
        },
        "search_files" => match opt_str(&args, "query") {
            Some(q) => format!("Searching files for \"{}\"…", clip_chars(q, 32)),
            None => "Searching files…".into(),
        },
        "get_file_info" => match opt_str(&args, "path") {
            Some(path) => format!("Inspecting {path}…"),
            None => "Inspecting file…".into(),
        },
        "get_workspace_info" => "Checking workspace…".into(),
        "get_project_changes" => match opt_str(&args, "project") {
            Some(p) => format!("Checking changes in {p}…"),
            None => "Checking project changes…".into(),
        },
        "get_changes_since_last_online" => "Checking recent updates…".into(),
        "list_channels" => "Listing channels…".into(),
        "read_chat" => match opt_str(&args, "channel") {
            Some(ch) => format!("Reading #{ch}…"),
            None => "Reading chat…".into(),
        },
        "search_chat" => match opt_str(&args, "query") {
            Some(q) => format!("Searching chat for \"{}\"…", clip_chars(q, 32)),
            None => "Searching chat…".into(),
        },
        "list_attachments" => "Listing attachments…".into(),
        "list_pins" => "Looking at the board…".into(),
        _ => format!("Running {name}…"),
    }
}

/// Executes tool calls for one request, reusing a single lazily-opened SQLite
/// handle across multiple calls and turns.
pub struct Runner<'a> {
    pub(super) scope: &'a Scope,
    chat: Option<Chat>,
}

impl<'a> Runner<'a> {
    pub fn new(scope: &'a Scope) -> Self {
        Self { scope, chat: None }
    }

    pub(super) fn chat(&mut self) -> Result<&Chat, String> {
        if self.chat.is_none() {
            let Some(path) = self.scope.db_path.as_deref() else {
                return Err("Workspace database path is unavailable.".into());
            };
            let db = Chat::open_existing(path)
                .map_err(|e| format!("Could not open workspace database: {e}"))?;
            self.chat = Some(db);
        }
        Ok(self.chat.as_ref().expect("populated above"))
    }

    /// Runs one tool and returns its capped page as text for the model.
    pub fn run(&mut self, name: &str, arguments: &str) -> String {
        let args = parse_args(arguments);
        let out = match name {
            // Workspace & history
            "get_workspace_info" => workspace::get_workspace_info(self.scope),
            "get_project_changes" => workspace::get_project_changes(self.scope, &args),
            "get_changes_since_last_online" => {
                workspace::get_changes_since_last_online(self, &args)
            }
            // Files & search
            "list_files" => files::list_files(self.scope, &args),
            "read_file" => files::read_file(self.scope, &args),
            "search_files" => files::search_files(self.scope, &args),
            "get_file_info" => files::get_file_info(self, &args),
            // Chat & attachments
            "list_channels" => chat::list_channels(self),
            "read_chat" => chat::read_chat(self, &args),
            "search_chat" => chat::search_chat(self, &args),
            "list_attachments" => chat::list_attachments(self, &args),
            "list_pins" => pins::list_pins(self, &args),
            other => format!("Unknown tool: {other}"),
        };
        cap_output(out, MAX_TOOL_OUTPUT_BYTES)
    }
}

/// Truncates a tool output cleanly at a UTF-8 char boundary when it exceeds `max_bytes`.
pub(super) fn cap_output(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    const SUFFIX: &str = "\n… (page capped; narrow query or pass offset/range)";
    let keep = text.floor_char_boundary(max_bytes.saturating_sub(SUFFIX.len()));
    text.truncate(keep);
    text.push_str(SUFFIX);
    text
}

/// Clips a single message or line snippet to `max_chars`.
pub(super) fn clip_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
    }
    out
}

pub(super) fn short_peer_id(id: PeerId) -> String {
    let text = id.0.to_string();
    format!("peer-{}", &text[..8.min(text.len())])
}

pub(super) fn short_hash(hex: &str) -> &str {
    &hex[..12.min(hex.len())]
}

pub(super) fn local_tz() -> String {
    ZonedDateTime::now().strftime("%:z").to_string()
}

/// Compact local timestamp without repeating the timezone offset on every row.
pub(super) fn format_ts_short(secs: i64) -> String {
    Timestamp::from_second(secs)
        .ok()
        .map(|dt| {
            dt.to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| secs.to_string())
}

pub(super) fn parse_args(arguments: &str) -> serde_json::Value {
    let trimmed = arguments.trim();
    if trimmed.is_empty() {
        return serde_json::json!({});
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| serde_json::json!({}))
}

pub(super) fn opt_u32(args: &serde_json::Value, key: &str, default: u32, max: u32) -> u32 {
    args.get(key)
        .and_then(|v| v.as_u64())
        .map(|n| n.min(max as u64) as u32)
        .unwrap_or(default)
}

pub(super) fn opt_i64(args: &serde_json::Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64())
}

pub(super) fn opt_bool(args: &serde_json::Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

pub(super) fn opt_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The consolidated tools offered to the model (12 total).
pub fn tool_specs() -> Vec<ToolSpec> {
    let mut specs = Vec::with_capacity(12);
    specs.extend(workspace::specs());
    specs.extend(files::specs());
    specs.extend(chat::specs());
    specs.extend(pins::specs());
    specs
}

/// Convenience one-shot helper for tests; production uses [`Runner`].
#[cfg(test)]
pub fn run(scope: &Scope, name: &str, arguments: &str) -> String {
    Runner::new(scope).run(name, arguments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use duplex_core::Uuid;

    pub(super) fn demo_scope(root_dir: Option<String>, db_path: Option<PathBuf>) -> Scope {
        let author = PeerId(Uuid::new_v4());
        let pid = ProjectId(Uuid::new_v4());
        let mut peer_names = HashMap::new();
        peer_names.insert(author, "Alice".into());
        let file_entries = vec![
            FileSnapshot {
                path: "a.rs".into(),
                hash: "aaaa111122223333".into(),
                size: 10,
                modified: 1_700_000_000,
                deleted: false,
                version: 2,
                author,
                cached: true,
                stored: true,
                moved_to: None,
                conflict: None,
            },
            FileSnapshot {
                path: "b.rs".into(),
                hash: "bbbb111122223333".into(),
                size: 20,
                modified: 1_700_000_100,
                deleted: false,
                version: 3,
                author,
                cached: false,
                stored: false,
                moved_to: None,
                conflict: Some(ConflictSnapshot {
                    remote_hash: "cccc111122223333".into(),
                    remote_size: 25,
                    remote_author: author,
                    stored: false,
                }),
            },
        ];
        let file_list = vec![("a.rs".into(), 10), ("b.rs".into(), 20)];
        Scope {
            workspace_name: "Team".into(),
            name: "demo".into(),
            has_project: true,
            project_id: Some(pid),
            files: file_list.clone(),
            file_entries: file_entries.clone(),
            root_dir: root_dir.clone(),
            projects: vec![ProjectSnapshot {
                id: pid,
                name: "demo".into(),
                root_dir,
                files: 2,
                bytes: 30,
                conflicts: 1,
                remote: 1,
                contributors: vec![author],
                file_list,
                file_entries,
            }],
            pins: 0,
            peers: vec![PeerSnapshot {
                name: "Alice".into(),
                online: true,
                projects: vec!["demo".into()],
            }],
            peer_names,
            last_seen_seq: 0,
            last_online_at: None,
            db_path,
        }
    }

    #[test]
    fn tool_specs_are_compact_for_32k_models() {
        let specs = tool_specs();
        let serialized_bytes: usize = specs
            .iter()
            .map(|s| {
                s.name.len()
                    + s.description.len()
                    + serde_json::to_string(&s.parameters).unwrap().len()
            })
            .sum();
        assert!(
            serialized_bytes < 3200,
            "tool schemas too verbose: {serialized_bytes} bytes"
        );
    }

    #[test]
    fn tool_output_cap_respects_utf8_boundaries() {
        let huge = "é".repeat(MAX_TOOL_OUTPUT_BYTES);
        let capped = cap_output(huge, MAX_TOOL_OUTPUT_BYTES);
        assert!(capped.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(capped.contains("page capped"));
    }

    #[test]
    fn cross_project_file_access_and_workspace_search() {
        let dir1 = std::env::temp_dir().join(format!("duplex-p1-{}", Uuid::new_v4()));
        let dir2 = std::env::temp_dir().join(format!("duplex-p2-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir1.join("a.rs"), "fn alpha_fn() {}\n").unwrap();
        std::fs::write(dir2.join("other.rs"), "fn cross_project_token() {}\n").unwrap();

        let mut scope = demo_scope(Some(dir1.to_string_lossy().into_owned()), None);
        scope.projects[0].file_list = vec![("a.rs".into(), 17)];
        scope.projects.push(ProjectSnapshot {
            id: ProjectId(Uuid::new_v4()),
            name: "Relay".into(),
            root_dir: Some(dir2.to_string_lossy().into_owned()),
            files: 1,
            bytes: 28,
            conflicts: 0,
            remote: 0,
            contributors: Vec::new(),
            file_list: vec![("other.rs".into(), 28)],
            file_entries: Vec::new(),
        });

        // Read a file from the non-active project by name.
        let out = run(
            &scope,
            "read_file",
            r#"{"project":"Relay","path":"other.rs"}"#,
        );
        assert!(out.contains("cross_project_token"));

        // Search across the entire workspace via project="*".
        let hits = run(
            &scope,
            "search_files",
            r#"{"project":"*","query":"cross_project_token"}"#,
        );
        assert!(hits.contains("[Relay] other.rs:1:"));

        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn list_files_and_read_chat_support_full_pagination() {
        let dir = std::env::temp_dir().join(format!("duplex-tools-page-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws.sqlite3");
        let mut db = Chat::open(&db_path).unwrap();
        let channel = db.channels().unwrap()[0].id;
        let long_msg = format!("START {} END", "z".repeat(1200));
        db.send(channel, &long_msg, None, &[]).unwrap();
        let seq = db.latest_seq().unwrap();
        drop(db);

        let mut scope = demo_scope(None, Some(db_path));
        scope.projects[0].file_list = (0..10).map(|i| (format!("f{i}.rs"), 10)).collect();
        let mut runner = Runner::new(&scope);

        let page1 = runner.run("list_files", r#"{"limit":4,"offset":0}"#);
        assert!(page1.contains("f0.rs"));
        assert!(page1.contains("offset=4"));
        let page2 = runner.run("list_files", r#"{"limit":4,"offset":4}"#);
        assert!(page2.contains("f4.rs"));
        assert!(!page2.contains("f0.rs"));

        let preview = runner.run("read_chat", r#"{"channel":"General","limit":5}"#);
        assert!(preview.contains(&format!("pass seq={seq} for full text")));

        let full = runner.run(
            "read_chat",
            &format!(r#"{{"channel":"General","seq":{seq}}}"#),
        );
        assert!(full.contains("START"));
        assert!(full.contains("END"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listing_conflicts_and_file_info() {
        let scope = demo_scope(None, None);
        let list = run(&scope, "list_files", "{}");
        assert!(list.contains("- a.rs (10B)"));
        assert!(list.contains("- b.rs (20B)"));

        let conflicts = run(&scope, "list_files", r#"{"conflicts_only":true}"#);
        assert!(conflicts.contains("b.rs"));
        assert!(conflicts.contains("Alice"));
        assert!(!conflicts.contains("a.rs"));

        let info = run(&scope, "get_file_info", r#"{"path":"b.rs"}"#);
        assert!(info.contains("v3"));
        assert!(info.contains("Alice"));
        assert!(info.contains("bbbb11112222"));
        assert!(!info.contains("bbbb111122223333"));
        assert!(info.contains("conflict"));
    }

    #[test]
    fn reading_whole_and_range_and_searching_files() {
        let dir = std::env::temp_dir().join(format!("duplex-tools-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "line1\nfn needle() {}\nline3\n").unwrap();
        let big = (1..=600)
            .map(|i| format!("let x_{i} = \"padding_value_for_line_{i}\";\n"))
            .collect::<String>();
        std::fs::write(dir.join("big.rs"), &big).unwrap();

        let mut scope = demo_scope(Some(dir.to_string_lossy().into_owned()), None);
        scope.projects[0].file_list = vec![("main.rs".into(), 27), ("big.rs".into(), big.len() as u64)];

        let out = run(&scope, "read_file", r#"{"path": "main.rs"}"#);
        assert!(out.contains("fn needle() {}"));

        let truncated = run(&scope, "read_file", r#"{"path": "big.rs"}"#);
        assert!(truncated.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(truncated.contains("page capped after line "));

        let range = run(
            &scope,
            "read_file",
            r#"{"path": "main.rs", "start_line": 2, "end_line": 2}"#,
        );
        assert!(range.contains("2: fn needle() {}"));
        assert!(!range.contains("line1"));

        let search = run(&scope, "search_files", r#"{"query": "needle"}"#);
        assert!(search.contains("main.rs:2: fn needle() {}"));

        let escape = run(&scope, "read_file", r#"{"path": "../outside.txt"}"#);
        assert!(escape.contains("Path is outside") || escape.contains("Could not open"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_info_and_status_labels() {
        let scope = demo_scope(None, None);
        let info = run(&scope, "get_workspace_info", "{}");
        assert!(info.contains("Workspace: Team"));
        assert!(info.contains("demo"));
        assert!(info.contains("Alice (online): demo"));

        assert_eq!(
            status_label("read_file", r#"{"path":"src/main.rs"}"#),
            "Reading src/main.rs…"
        );
        assert_eq!(
            status_label("read_chat", r#"{"channel":"General"}"#),
            "Reading #General…"
        );
    }

    #[test]
    fn runner_reuses_sqlite_and_respects_last_online_at() {
        let dir = std::env::temp_dir().join(format!("duplex-tools-chat-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("ws.sqlite3");
        let mut db = Chat::open(&db_path).unwrap();
        let channel = db.channels().unwrap()[0].id;
        db.send(channel, "alpha benchmark 42ms", None, &[]).unwrap();
        let seq1 = db.latest_seq().unwrap();
        let giant_body = format!("beta ready {}", "x".repeat(4000));
        db.send(channel, &giant_body, None, &[]).unwrap();
        drop(db);

        let mut scope = demo_scope(None, Some(db_path));
        scope.last_seen_seq = seq1;
        scope.last_online_at = Some(1_700_000_050); // filters out a.rs (1_700_000_000), keeps b.rs (1_700_000_100)
        let mut runner = Runner::new(&scope);

        let updates = runner.run("get_changes_since_last_online", "{}");
        assert!(updates.contains("beta ready"));
        assert!(updates.contains("b.rs"));
        assert!(!updates.contains("a.rs"));

        assert!(runner.chat.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
