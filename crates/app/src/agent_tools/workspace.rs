//! Workspace overview (projects + peers) and cross-project/offline change summaries.

use super::{
    FileSnapshot, ProjectSnapshot, Runner, Scope, clip_chars, format_ts_short, local_tz, opt_i64,
    opt_str, opt_u32,
};
use duplex_agent::ToolSpec;
use duplex_core::ChannelId;
use std::collections::HashMap;

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "get_workspace_info".into(),
            description: "Workspace overview, projects (files, bytes, remote, conflicts), and peers.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": [],
            }),
        },
        ToolSpec {
            name: "get_project_changes".into(),
            description: "Recent file changes, deletions, and renames (pass project=\"*\" for all projects).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "since": { "type": "integer" },
                    "limit": { "type": "integer" },
                },
                "required": [],
            }),
        },
        ToolSpec {
            name: "get_changes_since_last_online".into(),
            description: "Unread chat (after last_seen_seq) and/or file changes (since last_online_at or since).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "section": { "type": "string", "enum": ["all", "chat", "files"] },
                    "project": { "type": "string" },
                    "after_seq": { "type": "integer" },
                    "since": { "type": "integer" },
                    "limit": { "type": "integer" },
                },
                "required": [],
            }),
        },
    ]
}

pub(super) fn get_workspace_info(scope: &Scope) -> String {
    let online = scope.peers.iter().filter(|p| p.online).count();
    let mut out = format!(
        "Workspace: {}\nActive project: {} (folder: {})\nlast_seen_seq: {}\n",
        scope.workspace_name,
        if scope.has_project {
            scope.name.as_str()
        } else {
            "(none)"
        },
        scope.root_dir.as_deref().unwrap_or("none"),
        scope.last_seen_seq,
    );
    if let Some(ts) = scope.last_online_at {
        out.push_str(&format!(
            "last_online_at: {} ({}, unix={ts})\n",
            format_ts_short(ts),
            local_tz()
        ));
    }
    out.push_str(&format!("Projects ({}):\n", scope.projects.len()));
    for p in &scope.projects {
        let active = if Some(p.id) == scope.project_id { "*" } else { "" };
        out.push_str(&format!(
            "- {}{active}: {} files, {}B, {} remote, {} conflicts, {} contributors\n",
            p.name,
            p.files,
            p.bytes,
            p.remote,
            p.conflicts,
            p.contributors.len()
        ));
    }
    out.push_str(&format!("Peers ({online}/{} online):\n", scope.peers.len()));
    for p in &scope.peers {
        let status = if p.online { "online" } else { "offline" };
        let projs = if p.projects.is_empty() {
            "-".into()
        } else {
            p.projects.join(", ")
        };
        out.push_str(&format!("- {} ({status}): {projs}\n", p.name));
    }
    out
}

fn collect_file_changes<'a>(
    targets: &[&'a ProjectSnapshot],
    since: Option<i64>,
) -> Vec<(&'a str, &'a FileSnapshot)> {
    let mut entries: Vec<(&str, &FileSnapshot)> = targets
        .iter()
        .flat_map(|p| {
            p.file_entries
                .iter()
                .filter(move |f| since.is_none_or(|s| f.modified >= s))
                .map(move |f| (p.name.as_str(), f))
        })
        .collect();
    entries.sort_by(|a, b| {
        b.1.modified
            .cmp(&a.1.modified)
            .then_with(|| a.0.cmp(b.0))
            .then_with(|| a.1.path.cmp(&b.1.path))
    });
    entries
}

pub(super) fn get_project_changes(scope: &Scope, args: &serde_json::Value) -> String {
    let proj_arg = opt_str(args, "project");
    let all = proj_arg == Some("*") || (proj_arg.is_none() && !scope.has_project);
    let targets: Vec<&ProjectSnapshot> = if all {
        scope.projects.iter().collect()
    } else {
        match scope.resolve_project(proj_arg) {
            Ok(p) => vec![p],
            Err(e) => return e,
        }
    };
    if targets.is_empty() {
        return "No projects in workspace.".into();
    }

    let since = opt_i64(args, "since");
    let limit = opt_u32(args, "limit", 20, 80).max(1) as usize;
    let entries = collect_file_changes(&targets, since);
    if entries.is_empty() {
        return "No matching file changes.".into();
    }
    let multi = targets.len() > 1;
    let take = entries.len().min(limit);
    let header_scope = if multi {
        "workspace".to_owned()
    } else {
        targets[0].name.clone()
    };
    let mut out = format!(
        "{take} file change(s) in {header_scope} (tz {}):\n",
        local_tz()
    );
    for (pname, f) in entries.into_iter().take(take) {
        let state = if let Some(to) = &f.moved_to {
            format!("-> {to}")
        } else if f.deleted {
            "deleted".into()
        } else if f.conflict.is_some() {
            "conflict".into()
        } else if f.cached {
            "local".into()
        } else {
            "remote".into()
        };
        if multi {
            out.push_str(&format!(
                "- {} [{pname}] {} v{} {}B {} ({state})\n",
                format_ts_short(f.modified),
                f.path,
                f.version,
                f.size,
                scope.peer_label(f.author),
            ));
        } else {
            out.push_str(&format!(
                "- {} {} v{} {}B {} ({state})\n",
                format_ts_short(f.modified),
                f.path,
                f.version,
                f.size,
                scope.peer_label(f.author),
            ));
        }
    }
    out
}

pub(super) fn get_changes_since_last_online(
    runner: &mut Runner<'_>,
    args: &serde_json::Value,
) -> String {
    let section = opt_str(args, "section").unwrap_or("all");
    let want_chat = section != "files";
    let want_files = section != "chat";
    let limit = opt_u32(args, "limit", 20, 60).max(1);
    let after_seq = opt_i64(args, "after_seq").unwrap_or(runner.scope.last_seen_seq);
    let since = opt_i64(args, "since").or(runner.scope.last_online_at);

    let mut out = String::new();

    if want_chat {
        let scope = runner.scope;
        match runner.chat() {
            Ok(db) => match db.messages_since(after_seq, limit) {
                Ok(msgs) if msgs.is_empty() => {
                    out.push_str(&format!("Unread chat (after seq {after_seq}): none.\n"));
                }
                Ok(msgs) => {
                    let channels = db.channels().unwrap_or_default();
                    let mut grouped: HashMap<ChannelId, Vec<String>> = HashMap::new();
                    for m in &msgs {
                        let mut meta = String::new();
                        if m.attachment_count > 0 {
                            meta.push_str(&format!(" +{}file", m.attachment_count));
                        }
                        if m.image_count > 0 {
                            meta.push_str(&format!(" +{}img", m.image_count));
                        }
                        let preview = clip_chars(&m.body, 240);
                        let more = if m.body.chars().count() > 240 {
                            format!(" (use read_chat seq={} for full text)", m.seq)
                        } else {
                            String::new()
                        };
                        grouped.entry(m.channel).or_default().push(format!(
                            "  [{}] {}{meta}: {preview}{more}",
                            m.seq,
                            scope.peer_label(m.author),
                        ));
                    }
                    out.push_str(&format!(
                        "Unread chat ({} after seq {after_seq}):\n",
                        msgs.len()
                    ));
                    for ch in &channels {
                        if let Some(lines) = grouped.remove(&ch.id) {
                            out.push_str(&format!("#{} ({}):\n", ch.name, lines.len()));
                            for line in lines {
                                out.push_str(&line);
                                out.push('\n');
                            }
                        }
                    }
                    for (_, lines) in grouped {
                        out.push_str(&format!("#channel ({}):\n", lines.len()));
                        for line in lines {
                            out.push_str(&line);
                            out.push('\n');
                        }
                    }
                }
                Err(e) => out.push_str(&format!("Unread chat error: {e}\n")),
            },
            Err(e) => out.push_str(&format!("Unread chat: {e}\n")),
        }
    }

    if want_files {
        if !out.is_empty() {
            out.push('\n');
        }
        let scope = runner.scope;
        let proj_arg = opt_str(args, "project");
        let all = proj_arg == Some("*") || (proj_arg.is_none() && !scope.has_project);
        let targets: Vec<&ProjectSnapshot> = if all {
            scope.projects.iter().collect()
        } else {
            match scope.resolve_project(proj_arg) {
                Ok(p) => vec![p],
                Err(e) => {
                    out.push_str(&format!("Files: {e}\n"));
                    return out;
                }
            }
        };
        let entries = collect_file_changes(&targets, since);
        let since_note = since
            .map(|s| format!(" since {}", format_ts_short(s)))
            .unwrap_or_default();
        if entries.is_empty() {
            out.push_str(&format!("Files{since_note}: no matching changes.\n"));
        } else {
            let multi = targets.len() > 1;
            let take = entries.len().min(limit as usize);
            out.push_str(&format!("Files ({take}{since_note}, tz {}):\n", local_tz()));
            for (pname, f) in entries.into_iter().take(take) {
                if multi {
                    out.push_str(&format!(
                        "- {} [{pname}] {} v{} by {}\n",
                        format_ts_short(f.modified),
                        f.path,
                        f.version,
                        scope.peer_label(f.author)
                    ));
                } else {
                    out.push_str(&format!(
                        "- {} {} v{} by {}\n",
                        format_ts_short(f.modified),
                        f.path,
                        f.version,
                        scope.peer_label(f.author)
                    ));
                }
            }
        }
    }
    out
}
