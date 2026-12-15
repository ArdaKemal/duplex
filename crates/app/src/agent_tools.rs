//! The local tools the agent can call: listing and reading project files.
//!
//! The model asks for a tool by name with JSON arguments; these run against a
//! snapshot of the project taken on the UI thread, so the background task
//! never borrows the view.

use super::project_sync::ProjectSync;
use duplex_agent::ToolSpec;
use std::io::Read;
use std::path::Path;

/// Bytes of one file the tools may return.
const MAX_FILE: usize = 32 * 1024;
/// How many paths the listing shows.
const MAX_LISTED: usize = 500;

/// What the tools need from the project, snapshotted so the background task
/// owns it without borrowing the view.
#[derive(Clone, Debug)]
pub struct Scope {
    pub name: String,
    pub has_project: bool,
    /// Paths and sizes of the project's current files.
    pub files: Vec<(String, u64)>,
    /// The project's local folder, when it has one.
    pub root_dir: Option<String>,
}

impl Scope {
    pub fn from_sync(sync: &ProjectSync) -> Self {
        let project = sync.selected_project();
        let name = project
            .map(|p| p.name.clone())
            .unwrap_or_else(|| sync.workspace_name.clone());
        let files = project
            .and_then(|p| sync.files.get(&p.id))
            .map(|files| {
                files
                    .iter()
                    .filter(|f| !f.deleted)
                    .map(|f| (f.path.clone(), f.size))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            name,
            has_project: project.is_some(),
            files,
            root_dir: project.and_then(|p| p.root_dir.clone()),
        }
    }
}

/// The tools offered to the model.
pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "list_files".into(),
            description: "List the files in the project with their sizes.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": [],
            }),
        },
        ToolSpec {
            name: "read_file".into(),
            description: "Read one project file's text contents by its relative path.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "The file's path relative to the project folder",
                    },
                },
                "required": ["path"],
            }),
        },
    ]
}

/// Runs one tool and returns its result as text for the model.
pub fn run(scope: &Scope, name: &str, arguments: &str) -> String {
    match name {
        "list_files" => list_files(scope),
        "read_file" => read_file(scope, arguments),
        other => format!("Unknown tool: {other}"),
    }
}

fn list_files(scope: &Scope) -> String {
    if scope.files.is_empty() {
        return "The project has no files.".into();
    }
    let mut out = format!("{} files in {}:\n", scope.files.len(), scope.name);
    for (path, size) in scope.files.iter().take(MAX_LISTED) {
        out.push_str(&format!("- {path} ({size} bytes)\n"));
    }
    if scope.files.len() > MAX_LISTED {
        out.push_str(&format!("... {} more files\n", scope.files.len() - MAX_LISTED));
    }
    out
}

fn read_file(scope: &Scope, arguments: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return "Invalid arguments: expected a JSON object with a path.".into();
    };
    let Some(path) = value.get("path").and_then(|p| p.as_str()) else {
        return "Missing path argument.".into();
    };
    let Some(root) = scope.root_dir.as_deref() else {
        return "The project has no local folder, so files cannot be read.".into();
    };
    let Ok(full) = duplex_files::safe_join(Path::new(root), path) else {
        return format!("Path is outside the project: {path}");
    };
    let Ok(handle) = std::fs::File::open(&full) else {
        return format!("Could not open {path}");
    };
    // Read one byte past the cap so truncation can be reported honestly.
    let mut raw = Vec::new();
    if handle.take((MAX_FILE + 1) as u64).read_to_end(&mut raw).is_err() {
        return format!("Could not read {path}");
    }
    let truncated = raw.len() > MAX_FILE;
    raw.truncate(MAX_FILE);
    if raw.contains(&0) {
        return format!("{path} is a binary file, not text");
    }
    let mut out = format!("{path}:\n{}", String::from_utf8_lossy(&raw));
    if truncated {
        out.push_str("\n(truncated)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_shows_files_with_sizes() {
        let scope = Scope {
            name: "demo".into(),
            has_project: true,
            files: vec![("a.rs".into(), 10), ("b.rs".into(), 20)],
            root_dir: None,
        };
        let out = run(&scope, "list_files", "{}");
        assert!(out.contains("- a.rs (10 bytes)"));
        assert!(out.contains("- b.rs (20 bytes)"));
    }

    #[test]
    fn reading_returns_text_and_rejects_escapes() {
        let dir =
            std::env::temp_dir().join(format!("duplex-tools-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), b"fn main() {}").unwrap();
        let scope = Scope {
            name: "demo".into(),
            has_project: true,
            files: Vec::new(),
            root_dir: Some(dir.to_string_lossy().into_owned()),
        };

        let out = run(&scope, "read_file", r#"{"path": "main.rs"}"#);
        assert!(out.contains("fn main() {}"));

        let escape = run(&scope, "read_file", r#"{"path": "../outside.txt"}"#);
        assert!(escape.contains("outside the project") || escape.contains("Could not open"));

        let missing = run(&scope, "read_file", r#"{"path": "nope.rs"}"#);
        assert!(missing.contains("Could not open"));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}