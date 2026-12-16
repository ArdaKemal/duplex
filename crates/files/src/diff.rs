//! Content-only comparison, independent of the database and UI.
use diffy::Line;

/// Keep the working set of the line comparison bounded. Other files still
/// support all three whole-file choices.
pub const MAX_DIFF_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LINES: usize = 100_000;

#[derive(Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub local: Option<usize>,
    pub remote: Option<usize>,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Merge {
    Clean(String),
    Overlap,
    NoBase,
    Binary,
    TooLarge,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Comparison {
    pub lines: Vec<DiffLine>,
    pub merge: Merge,
}

fn text(bytes: &[u8]) -> Result<&str, Merge> {
    if bytes.len() as u64 > MAX_DIFF_BYTES {
        return Err(Merge::TooLarge);
    }
    if bytes.contains(&0) {
        return Err(Merge::Binary);
    }
    let s = std::str::from_utf8(bytes).map_err(|_| Merge::Binary)?;
    if s.lines().take(MAX_LINES + 1).count() > MAX_LINES {
        return Err(Merge::TooLarge);
    }
    Ok(s)
}

pub fn merge(base: Option<&[u8]>, local: &[u8], remote: &[u8]) -> Merge {
    let Some(base) = base else { return Merge::NoBase };
    let inputs = [base, local, remote].map(text);
    let [Ok(base), Ok(local), Ok(remote)] = inputs else {
        return inputs.into_iter().find_map(Result::err).unwrap();
    };
    match diffy::merge(base, local, remote) {
        Ok(result) => Merge::Clean(result),
        Err(_) => Merge::Overlap,
    }
}

pub fn compare(base: Option<&[u8]>, local: &[u8], remote: &[u8]) -> Comparison {
    let mut lines = Vec::new();
    let inputs = [local, remote].map(text);
    let [Ok(a), Ok(b)] = inputs else {
        return Comparison { lines, merge: inputs.into_iter().find_map(Result::err).unwrap() };
    };
    let patch = diffy::create_patch(a, b);
    for hunk in patch.hunks() {
        let (mut old, mut new) = (hunk.old_range().start(), hunk.new_range().start());
        lines.push(DiffLine {
            local: None,
            remote: None,
            text: format!("@@ -{},{} +{},{} @@", old, hunk.old_range().len(), new, hunk.new_range().len()),
        });
        for line in hunk.lines() {
            let (left, right, value) = match *line {
                Line::Context(s) => (true, true, s),
                Line::Delete(s) => (true, false, s),
                Line::Insert(s) => (false, true, s),
            };
            let mut content = value.trim_end_matches('\n').to_string();
            if content.ends_with('\r') {
                content.pop();
                content.push_str("  [CRLF]");
            } else if !value.ends_with('\n') {
                content.push_str("  [no newline]");
            }
            lines.push(DiffLine {
                local: left.then_some(old),
                remote: right.then_some(new),
                text: content,
            });
            old += usize::from(left);
            new += usize::from(right);
        }
    }
    Comparison { lines, merge: merge(base, local, remote) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_merge_preserves_both_edits_and_line_endings() {
        let diff = compare(Some(b"a\r\nb\r\nc"), b"A\r\nb\r\nc", b"a\r\nb\r\nC");
        assert_eq!(diff.merge, Merge::Clean("A\r\nb\r\nC".into()));
        assert_eq!(diff.lines[1].local, Some(1));
        assert_eq!(diff.lines[1].remote, None);
        assert_eq!(diff.lines.last().unwrap().remote, Some(3));
    }

    #[test]
    fn no_guessing_or_writing_conflict_markers() {
        assert_eq!(merge(Some(b"a\n"), b"b\n", b"c\n"), Merge::Overlap);
        assert_eq!(merge(None, b"a\n", b"b\n"), Merge::NoBase);
        assert_eq!(compare(None, b"one\0", b"two").merge, Merge::Binary);
        assert_eq!(compare(None, &[0xff], b"ok").merge, Merge::Binary);
    }
}
