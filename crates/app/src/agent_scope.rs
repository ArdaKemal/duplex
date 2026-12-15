//! The Agent Chat system prompt: what the active project contains.
//!
//! Built on the background executor from a [`Scope`] snapshot so file I/O
//! never blocks the UI thread. Contents are read only from the project's own
//! directory through [`safe_join`], and binary files are skipped.

use crate::agent_tools::Scope;
use duplex_files::safe_join;
use std::io::Read;
use std::path::Path;

/// Total bytes of file content the prompt may carry.
const CONTENT_BUDGET: usize = 64 * 1024;
/// Bytes of one file's content the prompt may carry.
const PER_FILE_BUDGET: usize = 8 * 1024;
/// How many file paths the list shows before summarising the rest.
const MAX_LISTED: usize = 200;

/// Builds the system prompt for the snapshotted project, or the workspace when
/// no project is selected.
pub fn system_prompt(scope: &Scope) -> String {
    let mut prompt = format!(
        "You are the Duplex coding assistant for the \"{}\" project.\n\
         Use the project file list, contents below, and the `list_files` and `read_file` tools\n\
         to inspect files as needed. If the answer is not in the project files, say so instead\n\
         of guessing.\n",
        scope.name
    );

    if !scope.has_project {
        prompt.push_str("\nNo project is selected, so only the workspace itself is known.");
        return prompt;
    }
    append_list(&mut prompt, &scope.files);
    if let Some(root_dir) = scope.root_dir.as_deref() {
        append_contents(&mut prompt, &scope.files, Path::new(root_dir), CONTENT_BUDGET);
    }
    prompt
}

/// Lists the project's files with their sizes.
fn append_list(prompt: &mut String, files: &[(String, u64)]) {
    prompt.push_str("\nFiles:\n");
    for (path, size) in files.iter().take(MAX_LISTED) {
        prompt.push_str(&format!("- {path} ({size} bytes)\n"));
    }
    if files.len() > MAX_LISTED {
        prompt.push_str(&format!("- … {} more files\n", files.len() - MAX_LISTED));
    }
}

/// Decodes a UTF-8 prefix, tolerating a single incomplete trailing character
/// caused by capping reads at `PER_FILE_BUDGET`.
fn utf8_prefix(raw: &[u8]) -> Option<&str> {
    match std::str::from_utf8(raw) {
        Ok(s) => Some(s),
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&raw[..e.valid_up_to()]).ok(),
        Err(_) => None,
    }
}

/// Adds file contents, capped by the per-file and total budgets. Binary
/// files and unreadable paths are skipped silently.
fn append_contents(prompt: &mut String, files: &[(String, u64)], root: &Path, mut budget: usize) {
    let mut included = String::new();
    for (rel_path, _) in files {
        if budget == 0 {
            break;
        }
        let Ok(path) = safe_join(root, rel_path) else {
            continue;
        };
        let Ok(handle) = std::fs::File::open(&path) else {
            continue;
        };
        let mut raw = Vec::new();
        if handle
            .take(PER_FILE_BUDGET as u64)
            .read_to_end(&mut raw)
            .is_err()
        {
            continue;
        }
        if raw.contains(&0) {
            continue;
        }
        let Some(text) = utf8_prefix(&raw) else {
            continue;
        };
        let take = text.floor_char_boundary(text.len().min(budget));
        if text[..take].trim().is_empty() {
            continue;
        }
        included.push_str(&format!("\n--- {} ---\n{}\n", rel_path, &text[..take]));
        budget -= take;
    }
    if !included.is_empty() {
        prompt.push_str("\nContents:\n");
        prompt.push_str(&included);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_carry_text_and_skip_binary() {
        let dir = std::env::temp_dir().join(format!(
            "duplex-scope-test-{}-contents",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), b"fn main() {}").unwrap();
        std::fs::write(dir.join("blob.bin"), &[0u8; 64]).unwrap();

        let files = vec![("main.rs".into(), 12), ("blob.bin".into(), 64)];
        let mut prompt = String::new();
        append_contents(&mut prompt, &files, &dir, CONTENT_BUDGET);
        assert!(prompt.contains("fn main() {}"));
        assert!(!prompt.contains("blob.bin"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multibyte_utf8_at_budget_boundary_does_not_panic() {
        let dir = std::env::temp_dir().join(format!(
            "duplex-scope-test-{}-utf8",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Each '—' is 3 bytes in UTF-8; a 5-byte budget lands mid-character.
        std::fs::write(dir.join("notes.md"), "ab——cd".as_bytes()).unwrap();

        let files = vec![("notes.md".into(), 10)];
        let mut prompt = String::new();
        append_contents(&mut prompt, &files, &dir, 4);
        assert!(prompt.contains("ab"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_escaping_the_root_are_skipped() {
        let dir = std::env::temp_dir().join(format!(
            "duplex-scope-test-{}-escape",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let files = vec![("../outside.txt".into(), 10)];
        let mut prompt = String::new();
        append_contents(&mut prompt, &files, &dir, CONTENT_BUDGET);
        assert!(prompt.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
