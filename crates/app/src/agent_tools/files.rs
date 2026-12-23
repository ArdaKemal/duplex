//! Workspace-wide project file tools: pageable listing (including conflicts),
//! reading (whole or line range with no irreversible clipping), substring search,
//! and metadata + base revision history.

use super::{
    ProjectSnapshot, Runner, Scope, clip_chars, format_ts_short, local_tz, opt_bool, opt_str,
    opt_u32, short_hash,
};
use duplex_agent::ToolSpec;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// Page size for one `read_file` call, leaving headroom inside
/// [`super::MAX_TOOL_OUTPUT_BYTES`] for the header and continuation hint.
const MAX_FILE: usize = super::MAX_TOOL_OUTPUT_BYTES - 256;
/// Maximum bytes scanned when seeking a line range.
const MAX_RANGE_SCAN: u64 = 4 * 1024 * 1024;
/// Bytes of one file `search_files` scans.
const MAX_SEARCH_FILE: u64 = 512 * 1024;
/// Default page size for `list_files`.
const DEFAULT_LIST_PAGE: u32 = 150;
/// Maximum paths per `list_files` page.
const MAX_LIST_PAGE: u32 = 300;
/// Maximum matches `search_files` returns per call.
const MAX_MATCHES: u32 = 50;
/// Maximum lines per ranged `read_file` call.
const MAX_RANGE_LINES: usize = 200;

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "list_files".into(),
            description: "List project files with sizes (supports project, prefix, offset, conflicts_only).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "prefix": { "type": "string" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "conflicts_only": { "type": "boolean" },
                },
                "required": [],
            }),
        },
        ToolSpec {
            name: "read_file".into(),
            description: "Read project text file, or 1-based line range (pageable via start_line/end_line/char_offset).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "path": { "type": "string" },
                    "start_line": { "type": "integer" },
                    "end_line": { "type": "integer" },
                    "char_offset": { "type": "integer" },
                },
                "required": ["path"],
            }),
        },
        ToolSpec {
            name: "search_files".into(),
            description: "Substring search across project text files (pass project=\"*\" for all projects).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "project": { "type": "string" },
                    "case_sensitive": { "type": "boolean" },
                    "limit": { "type": "integer" },
                },
                "required": ["query"],
            }),
        },
        ToolSpec {
            name: "get_file_info".into(),
            description: "File metadata (size, hash, version, author, cache/conflict) and optional base revisions.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "path": { "type": "string" },
                    "history": { "type": "boolean" },
                    "limit": { "type": "integer" },
                },
                "required": ["path"],
            }),
        },
    ]
}

pub(super) fn list_files(scope: &Scope, args: &serde_json::Value) -> String {
    let project = match scope.resolve_project(opt_str(args, "project")) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let prefix = opt_str(args, "prefix");
    let offset = opt_u32(args, "offset", 0, 100_000) as usize;
    let limit = opt_u32(args, "limit", DEFAULT_LIST_PAGE, MAX_LIST_PAGE).max(1) as usize;

    if opt_bool(args, "conflicts_only") {
        let conflicts: Vec<_> = project
            .file_entries
            .iter()
            .filter(|f| {
                !f.deleted
                    && f.conflict.is_some()
                    && prefix.is_none_or(|p| f.path.starts_with(p))
            })
            .collect();
        if conflicts.is_empty() {
            return format!("No unresolved conflicts in {}.", project.name);
        }
        let page: Vec<_> = conflicts.iter().skip(offset).take(limit).collect();
        let mut out = format!("{} conflict(s) in {}:\n", conflicts.len(), project.name);
        for f in &page {
            let c = f.conflict.as_ref().expect("filtered above");
            out.push_str(&format!(
                "- {} (local {}B by {}, remote {}B by {}, stored={})\n",
                f.path,
                f.size,
                scope.peer_label(f.author),
                c.remote_size,
                scope.peer_label(c.remote_author),
                if c.stored { "yes" } else { "no" }
            ));
        }
        let next = offset + page.len();
        if next < conflicts.len() {
            out.push_str(&format!(
                "... {} more (pass offset={next})\n",
                conflicts.len() - next
            ));
        }
        return out;
    }

    let matched: Vec<_> = project
        .file_list
        .iter()
        .filter(|(p, _)| prefix.is_none_or(|pre| p.starts_with(pre)))
        .collect();
    if matched.is_empty() {
        return format!("No matching files in {}.", project.name);
    }
    let page: Vec<_> = matched.iter().skip(offset).take(limit).collect();
    if page.is_empty() {
        return format!(
            "Offset {offset} is past the end ({} total files in {}).",
            matched.len(),
            project.name
        );
    }
    let mut out = format!(
        "{} file(s) in {} (showing {}-{}):\n",
        matched.len(),
        project.name,
        offset + 1,
        offset + page.len()
    );
    for (path, size) in &page {
        out.push_str(&format!("- {path} ({size}B)\n"));
    }
    let next = offset + page.len();
    if next < matched.len() {
        out.push_str(&format!(
            "... {} more (pass offset={next} or prefix)\n",
            matched.len() - next
        ));
    }
    out
}

/// Decodes a UTF-8 prefix cleanly, dropping only an incomplete trailing byte
/// sequence caused by capping reads at a byte boundary.
fn decode_utf8_prefix(raw: &[u8]) -> std::borrow::Cow<'_, str> {
    match std::str::from_utf8(raw) {
        Ok(s) => std::borrow::Cow::Borrowed(s),
        Err(e) if e.error_len().is_none() => {
            std::borrow::Cow::Borrowed(std::str::from_utf8(&raw[..e.valid_up_to()]).unwrap_or(""))
        }
        Err(_) => String::from_utf8_lossy(raw),
    }
}

pub(super) fn read_file(scope: &Scope, args: &serde_json::Value) -> String {
    let Some(path) = opt_str(args, "path") else {
        return "Missing path argument.".into();
    };
    let project = match scope.resolve_project(opt_str(args, "project")) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let Some(root) = project.root_dir.as_deref() else {
        return format!(
            "Project {} has no local folder, so files cannot be read.",
            project.name
        );
    };
    let Ok(full) = duplex_files::safe_join(Path::new(root), path) else {
        return format!("Path is outside {}: {path}", project.name);
    };
    let Ok(handle) = std::fs::File::open(&full) else {
        return format!("Could not open {path} in {}", project.name);
    };

    let start_opt = args.get("start_line").and_then(|v| v.as_u64());
    let end_opt = args.get("end_line").and_then(|v| v.as_u64());
    let char_offset = args.get("char_offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    if start_opt.is_some() || end_opt.is_some() || char_offset > 0 {
        return read_range(path, handle, start_opt, end_opt, char_offset);
    }

    let mut raw = Vec::new();
    if handle.take((MAX_FILE + 1) as u64).read_to_end(&mut raw).is_err() {
        return format!("Could not read {path}");
    }
    let truncated = raw.len() > MAX_FILE;
    raw.truncate(MAX_FILE);
    if raw.contains(&0) {
        return format!("{path} is a binary file, not text");
    }
    let body = decode_utf8_prefix(&raw);
    let mut out = format!("{path}:\n{body}");
    if truncated {
        let lines_shown = body.bytes().filter(|&b| b == b'\n').count().max(1);
        out.push_str(&format!(
            "\n(page capped after line {lines_shown}; pass start_line={} to continue)",
            lines_shown + 1
        ));
    }
    out
}

fn read_range(
    path: &str,
    handle: std::fs::File,
    start_opt: Option<u64>,
    end_opt: Option<u64>,
    char_offset: usize,
) -> String {
    let start = start_opt.unwrap_or(1).max(1) as usize;
    let max_end = start.saturating_add(MAX_RANGE_LINES - 1);
    let target_end = end_opt
        .map(|n| (n as usize).min(max_end))
        .unwrap_or(max_end);
    if target_end < start {
        return "Invalid range: end_line is before start_line.".into();
    }

    let mut reader = BufReader::new(handle.take(MAX_RANGE_SCAN));
    let mut buf = Vec::new();
    let mut line_no = 0usize;
    let mut body = String::new();
    let mut last_included = 0usize;
    let mut hit_byte_cap = false;
    let mut partial_line_next_offset: Option<(usize, usize)> = None;

    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if buf.contains(&0) {
                    return format!("{path} is a binary file, not text");
                }
                line_no += 1;
                if line_no >= start && line_no <= target_end {
                    let text = String::from_utf8_lossy(&buf);
                    let trimmed = text.trim_end_matches(['\r', '\n']);
                    let slice = if line_no == start && char_offset > 0 {
                        let byte_start = trimmed
                            .char_indices()
                            .nth(char_offset)
                            .map(|(i, _)| i)
                            .unwrap_or(trimmed.len());
                        &trimmed[byte_start..]
                    } else {
                        trimmed
                    };
                    let remaining = MAX_FILE.saturating_sub(body.len());
                    if slice.len() + 16 > remaining && !body.is_empty() {
                        hit_byte_cap = true;
                        break;
                    }
                    if slice.len() + 16 > remaining {
                        let take_bytes = slice.floor_char_boundary(remaining.saturating_sub(16));
                        let chunk = &slice[..take_bytes];
                        let chars_taken = chunk.chars().count();
                        let base_offset = if line_no == start { char_offset } else { 0 };
                        body.push_str(&format!("{line_no}: {chunk}\n"));
                        last_included = line_no;
                        partial_line_next_offset = Some((line_no, base_offset + chars_taken));
                        break;
                    }
                    body.push_str(&format!("{line_no}: {slice}\n"));
                    last_included = line_no;
                }
                if line_no >= target_end {
                    break;
                }
            }
            Err(_) => return format!("Could not read {path}"),
        }
    }

    if line_no == 0 {
        return format!("{path} is empty.");
    }
    if last_included == 0 {
        return format!("{path} ended at line {line_no} (before start_line {start}).");
    }
    let mut out = format!("{path} (lines {start}-{last_included}):\n{body}");
    if let Some((ln, next_off)) = partial_line_next_offset {
        out.push_str(&format!(
            "(long line capped; pass start_line={ln}, end_line={ln}, char_offset={next_off} for more)"
        ));
    } else if hit_byte_cap {
        out.push_str(&format!(
            "(page capped at line {last_included}; pass start_line={} to continue)",
            last_included + 1
        ));
    }
    out
}

pub(super) fn search_files(scope: &Scope, args: &serde_json::Value) -> String {
    let Some(query) = opt_str(args, "query") else {
        return "Missing query argument.".into();
    };
    let proj_arg = opt_str(args, "project");
    let search_all = proj_arg == Some("*") || (proj_arg.is_none() && !scope.has_project);
    let targets: Vec<&ProjectSnapshot> = if search_all {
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

    let case_sensitive = opt_bool(args, "case_sensitive");
    let limit = opt_u32(args, "limit", 25, MAX_MATCHES).max(1) as usize;
    let needle = if case_sensitive {
        query.to_owned()
    } else {
        query.to_lowercase()
    };
    let multi = targets.len() > 1;

    let mut matches = Vec::new();
    for project in &targets {
        if matches.len() >= limit {
            break;
        }
        let Some(root) = project.root_dir.as_deref() else {
            continue;
        };
        let root_path = Path::new(root);
        for (rel_path, size) in &project.file_list {
            if matches.len() >= limit {
                break;
            }
            if *size > MAX_SEARCH_FILE {
                continue;
            }
            let Ok(full) = duplex_files::safe_join(root_path, rel_path) else {
                continue;
            };
            let Ok(raw) = std::fs::read(&full) else {
                continue;
            };
            if raw.contains(&0) {
                continue;
            }
            let text = String::from_utf8_lossy(&raw);
            for (idx, line) in text.lines().enumerate() {
                let found = if case_sensitive {
                    line.contains(&needle)
                } else {
                    line.to_lowercase().contains(&needle)
                };
                if found {
                    let snippet = clip_chars(line.trim(), 140);
                    if multi {
                        matches.push(format!("[{}] {rel_path}:{}: {snippet}", project.name, idx + 1));
                    } else {
                        matches.push(format!("{rel_path}:{}: {snippet}", idx + 1));
                    }
                    if matches.len() >= limit {
                        break;
                    }
                }
            }
        }
    }

    if matches.is_empty() {
        return if multi {
            format!("No matches for \"{query}\" across workspace projects.")
        } else {
            format!("No matches for \"{query}\" in {}.", targets[0].name)
        };
    }
    let mut out = format!("{} match(es) for \"{query}\":\n", matches.len());
    for line in matches {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

pub(super) fn get_file_info(runner: &mut Runner<'_>, args: &serde_json::Value) -> String {
    let scope = runner.scope;
    let Some(path) = opt_str(args, "path") else {
        return "Missing path argument.".into();
    };
    let project = match scope.resolve_project(opt_str(args, "project")) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let normalized = path.replace('\\', "/");
    let entry = project
        .file_entries
        .iter()
        .find(|f| f.path == path || f.path.replace('\\', "/") == normalized);

    let mut out = String::new();
    if let Some(e) = entry {
        let state = if e.deleted {
            "deleted"
        } else if e.cached {
            "local"
        } else if e.stored {
            "cached"
        } else {
            "remote"
        };
        out.push_str(&format!(
            "{} | v{} | {}B | hash={} | by {} | {} ({}) | {state}",
            e.path,
            e.version,
            e.size,
            short_hash(&e.hash),
            scope.peer_label(e.author),
            format_ts_short(e.modified),
            local_tz(),
        ));
        if let Some(to) = &e.moved_to {
            out.push_str(&format!(" | moved_to={to}"));
        }
        if let Some(c) = &e.conflict {
            out.push_str(&format!(
                " | conflict(remote={}B hash={} by {} stored={})",
                c.remote_size,
                short_hash(&c.remote_hash),
                scope.peer_label(c.remote_author),
                if c.stored { "yes" } else { "no" },
            ));
        }
        out.push('\n');
    } else if !opt_bool(args, "history") {
        return format!("No metadata found for {path} in {}.", project.name);
    }

    if opt_bool(args, "history") {
        let project_id = project.id;
        let limit = opt_u32(args, "limit", 10, 50).max(1);
        match runner.chat() {
            Ok(db) => match db.file_bases(project_id, path, limit) {
                Ok(bases) if !bases.is_empty() => {
                    out.push_str(&format!("Base revisions ({}):\n", bases.len()));
                    for b in bases {
                        let hex = b.hash.to_hex();
                        out.push_str(&format!(
                            "- #{} {}B hash={} clock={}\n",
                            b.id,
                            b.size,
                            short_hash(hex.as_str()),
                            b.clock
                        ));
                    }
                }
                Ok(_) => out.push_str("No recorded base revisions.\n"),
                Err(e) => out.push_str(&format!("Could not query file_bases: {e}\n")),
            },
            Err(e) => out.push_str(&format!("{e}\n")),
        }
    }
    out
}
