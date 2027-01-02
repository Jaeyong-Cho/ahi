//! What `/` and `@` in the prompt complete to. Independent of GPUI.

use std::ops::Range;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `/` and the name of a command of the Agent, at the start of the prompt.
    Command,
    /// `@` and a file of the Space, anywhere in the prompt.
    File,
}

/// The `/` or `@` word that the cursor is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    /// Bytes of the prompt that a choice replaces: the word, from its sign to its end.
    pub range: Range<usize>,
    /// The part of the word between its sign and the cursor.
    pub query: String,
}

/// The command of ahi itself that lists past conversations.
pub const RESUME: &str = "resume";

/// The commands of ahi that open a new Session in place of this one. Both do the same.
pub const CLEAR: &str = "clear";
pub const NEW: &str = "new";

/// The command of ahi that closes the Session.
pub const EXIT: &str = "exit";

/// The commands of ahi itself. An Agent's of the same name gives way to them.
pub const OWN: [&str; 4] = [RESUME, CLEAR, NEW, EXIT];

/// The most files the walk takes: an app started from Finder sits in `/`.
const MOST_FILES: usize = 20_000;

/// The token at `cursor`, a byte offset into `text`.
pub fn token(text: &str, cursor: usize) -> Option<Token> {
    let start = text[..cursor]
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, c)| at + c.len_utf8());
    let kind = match text[start..cursor].chars().next()? {
        '/' if start == 0 => Kind::Command,
        '@' => Kind::File,
        _ => return None,
    };
    let end = text[cursor..]
        .find(char::is_whitespace)
        .map_or(text.len(), |at| cursor + at);
    Some(Token {
        kind,
        range: start..end,
        query: text[start + 1..cursor].to_owned(),
    })
}

/// The candidates that `query` finds, best first: the one it spells in full, then those whose name
/// starts with it, then those that hold it, then those that have its letters in order.
pub fn matches<'a>(query: &str, candidates: &[&'a str]) -> Vec<&'a str> {
    let query = query.to_lowercase();
    let mut found: Vec<(u8, &str)> = candidates
        .iter()
        .filter_map(|&candidate| {
            let text = candidate.to_lowercase();
            let name = text.rsplit('/').next().unwrap_or_default();
            let mut letters = text.chars();
            let rank = if text == query {
                0
            } else if name.starts_with(&query) || text.starts_with(&query) {
                1
            } else if text.contains(&query) {
                2
            } else if query.chars().all(|c| letters.any(|letter| letter == c)) {
                3
            } else {
                return None;
            };
            Some((rank, candidate))
        })
        .collect();
    // Stable: those of one rank stay in the order given.
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, candidate)| candidate).collect()
}

/// What takes the place of the word of `token` in `text` when `choice` is chosen.
pub fn replacement(token: &Token, text: &str, choice: &str) -> String {
    let mut replacement = match token.kind {
        Kind::Command => format!("/{choice}"),
        Kind::File => mention(choice),
    };
    if !text[token.range.end..].starts_with(char::is_whitespace) {
        replacement.push(' ');
    }
    replacement
}

/// `@` and `path`, as the Agents read it.
fn mention(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// What to type between `before` and `after` to attach `paths`.
pub fn attachment(before: &str, after: &str, paths: &[PathBuf]) -> String {
    let mut written = String::new();
    if paths.is_empty() {
        return written;
    }
    // Else the first `@` would not start a word.
    if !before.is_empty() && !before.ends_with(char::is_whitespace) {
        written.push(' ');
    }
    let mentions: Vec<String> = paths
        .iter()
        .map(|path| mention(&path.to_string_lossy()))
        .collect();
    written.push_str(&mentions.join(" "));
    if !after.starts_with(char::is_whitespace) {
        written.push(' ');
    }
    written
}

/// The files under `directory`, as paths from it with `/`, leaving out what git ignores.
pub fn files(directory: &Path) -> Vec<String> {
    let mut files: Vec<String> = WalkBuilder::new(directory)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .take(MOST_FILES)
        .filter_map(|entry| {
            let path = entry.path().strip_prefix(directory).ok()?;
            Some(path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/"))
        })
        .collect();
    files.sort();
    files
}
