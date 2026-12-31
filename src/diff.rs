//! The lines of a change of a file, as they are shown. Independent of GPUI.

use similar::{ChangeTag, TextDiff};

/// How many unchanged lines show on each side of a change.
const AROUND: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    Kept(String),
    Removed(String),
    Added(String),
    /// Unchanged lines left out between two changes.
    Gap,
}

/// The change from `old`, which is `None` for a new file, to `new`.
pub fn lines(old: Option<&str>, new: &str) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(old.unwrap_or_default(), new);
    let mut lines = Vec::new();
    for hunk in diff.grouped_ops(AROUND) {
        if !lines.is_empty() {
            lines.push(DiffLine::Gap);
        }
        for change in hunk.iter().flat_map(|op| diff.iter_changes(op)) {
            let text = change.value().trim_end_matches(['\r', '\n']).to_owned();
            lines.push(match change.tag() {
                ChangeTag::Equal => DiffLine::Kept(text),
                ChangeTag::Delete => DiffLine::Removed(text),
                ChangeTag::Insert => DiffLine::Added(text),
            });
        }
    }
    lines
}
