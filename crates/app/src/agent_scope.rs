//! Compact Agent Chat system prompt tuned for local and cloud models.
//!
//! Built directly from the [`Scope`] snapshot with zero disk I/O: carries the
//! current local timestamp, workspace/project summary, peer counts, and an
//! inline file list only when the active project has at most
//! [`INLINE_FILE_LIMIT`] files. All projects in the workspace can be inspected
//! on demand via the optional `project` tool parameter.

use crate::agent_tools::Scope;
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

/// Maximum number of active-project file paths inlined directly into the prompt.
const INLINE_FILE_LIMIT: usize = 20;

/// Builds a concise system prompt for the snapshotted workspace.
pub fn system_prompt(scope: &Scope) -> String {
    let local = ZonedDateTime::now();
    let unix = local.timestamp().as_second();
    let online = scope.peers.iter().filter(|p| p.online).count();

    let mut prompt = format!(
        "You are the Duplex assistant. Answer concisely from workspace data. \
         Use tools to inspect files, history, and chat across the workspace; prefer \
         `search_files` or `read_file` line ranges over reading whole large files. \
         Pass `project` to file tools to inspect another project. Never guess missing facts.\n\
         Now: {} ({}), unix={unix}\n\
         Workspace: {} | Peers: {online}/{} online | last_seen_seq: {}",
        local.strftime("%Y-%m-%d %H:%M:%S %:z"),
        local.strftime("%A"),
        scope.workspace_name,
        scope.peers.len(),
        scope.last_seen_seq,
    );
    if let Some(ts) = scope.last_online_at {
        let formatted = Timestamp::from_second(ts)
            .ok()
            .map(|dt| dt.to_zoned_datetime(TimeZone::system()).strftime("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| ts.to_string());
        prompt.push_str(&format!(" | last_online: {formatted} (unix={ts})"));
    }
    prompt.push('\n');

    if !scope.projects.is_empty() {
        let names: Vec<String> = scope
            .projects
            .iter()
            .map(|p| {
                if Some(p.id) == scope.project_id {
                    format!("{}*", p.name)
                } else {
                    p.name.clone()
                }
            })
            .collect();
        prompt.push_str(&format!("Projects: {}\n", names.join(", ")));
    }

    // Only that there are some: what they say was written by others, and is not an instruction.
    if scope.pins > 0 {
        prompt.push_str(&format!(
            "Pinned to the board: {} (what the team finds important; see `list_pins`)\n",
            scope.pins
        ));
    }

    if !scope.has_project {
        prompt.push_str("Active project: (none selected — pass `project` or `*` to inspect files)\n");
        return prompt;
    }

    let conflicts = scope
        .file_entries
        .iter()
        .filter(|f| !f.deleted && f.conflict.is_some())
        .count();
    prompt.push_str(&format!(
        "Active project: {} ({} files, {conflicts} conflicts)\n",
        scope.name,
        scope.files.len(),
    ));

    if !scope.files.is_empty() {
        if scope.files.len() <= INLINE_FILE_LIMIT {
            prompt.push_str("Files:\n");
            for (path, size) in &scope.files {
                prompt.push_str(&format!("- {path} ({size}B)\n"));
            }
        } else {
            prompt.push_str("(Use `list_files` or `search_files` to browse project files.)\n");
        }
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::{ProjectSnapshot, Scope};
    use duplex_core::{ProjectId, Uuid};
    use std::collections::HashMap;

    fn test_scope(file_count: usize, has_project: bool) -> Scope {
        let pid = ProjectId(Uuid::new_v4());
        let files: Vec<(String, u64)> = (0..file_count)
            .map(|i| (format!("src/f{i}.rs"), 100))
            .collect();
        Scope {
            workspace_name: "Team".into(),
            name: "Engine".into(),
            has_project,
            project_id: has_project.then_some(pid),
            files: files.clone(),
            file_entries: Vec::new(),
            root_dir: None,
            projects: vec![
                ProjectSnapshot {
                    id: pid,
                    name: "Engine".into(),
                    root_dir: None,
                    files: file_count,
                    bytes: file_count as u64 * 100,
                    conflicts: 0,
                    remote: 0,
                    contributors: Vec::new(),
                    file_list: files,
                    file_entries: Vec::new(),
                },
                ProjectSnapshot {
                    id: ProjectId(Uuid::new_v4()),
                    name: "Relay".into(),
                    root_dir: None,
                    files: 0,
                    bytes: 0,
                    conflicts: 0,
                    remote: 0,
                    contributors: Vec::new(),
                    file_list: Vec::new(),
                    file_entries: Vec::new(),
                },
            ],
            pins: 2,
            peers: Vec::new(),
            peer_names: HashMap::new(),
            last_seen_seq: 42,
            last_online_at: Some(1_700_000_000),
            db_path: None,
        }
    }

    #[test]
    fn small_project_inlines_file_paths_and_lists_all_projects() {
        let prompt = system_prompt(&test_scope(3, true));
        assert!(prompt.contains("Now:"));
        assert!(prompt.contains("Projects: Engine*, Relay"));
        assert!(prompt.contains("Active project: Engine (3 files, 0 conflicts)"));
        assert!(prompt.contains("- src/f0.rs (100B)"));
        assert!(prompt.contains("last_seen_seq: 42"));
        assert!(prompt.contains("last_online:"));
        assert!(prompt.contains("Pinned to the board: 2"));
    }

    #[test]
    fn large_project_defers_to_tools() {
        let prompt = system_prompt(&test_scope(INLINE_FILE_LIMIT + 5, true));
        assert!(prompt.contains("Use `list_files` or `search_files`"));
        assert!(!prompt.contains("src/f0.rs"));
    }

    #[test]
    fn workspace_without_project_stays_minimal() {
        let prompt = system_prompt(&test_scope(0, false));
        assert!(prompt.contains("Active project: (none selected"));
        assert!(!prompt.contains("Files:"));
    }
}
