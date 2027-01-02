//! What `/` and `@` in the prompt complete to.

use std::path::PathBuf;

use ahi::completion::{self, Kind, Token};

/// The prompt and the cursor, written as `|` in it.
fn at(prompt: &str) -> (String, usize) {
    let cursor = prompt.find('|').expect("a cursor");
    (prompt.replacen('|', "", 1), cursor)
}

fn token(prompt: &str) -> Option<(Kind, String)> {
    let (text, cursor) = at(prompt);
    completion::token(&text, cursor).map(|token| (token.kind, token.query))
}

fn command(query: &str) -> Option<(Kind, String)> {
    Some((Kind::Command, query.into()))
}

fn file(query: &str) -> Option<(Kind, String)> {
    Some((Kind::File, query.into()))
}

#[test]
fn a_slash_at_the_start_is_a_command() {
    assert_eq!(token("/|"), command(""));
    assert_eq!(token("/rev|"), command("rev"));
    assert_eq!(token("/re|view"), command("re"));
    assert_eq!(token("|/review"), None);
    assert_eq!(token("/review |"), None);
    assert_eq!(token("see /tmp|"), None);
    assert_eq!(token("see\n/rev|"), None);
}

#[test]
fn an_at_sign_that_starts_a_word_is_a_file() {
    assert_eq!(token("@|"), file(""));
    assert_eq!(token("read @src/ma| please"), file("src/ma"));
    assert_eq!(token("첫 줄\n@한글|"), file("한글"));
    assert_eq!(token("/review @li|"), file("li"));
    assert_eq!(token("mail a@b.com|"), None);
    assert_eq!(token("@main |"), None);
    assert_eq!(token("|"), None);
}

#[test]
fn candidates_that_start_with_the_query_come_first() {
    let files = [
        "docs/main.md",
        "src/domain.rs",
        "Makefile",
        "src/main.rs",
        "src/theme.rs",
    ];
    // Of the name, then anywhere, then letters in order.
    assert_eq!(
        completion::matches("ma", &files),
        ["docs/main.md", "Makefile", "src/main.rs", "src/domain.rs"]
    );
    assert_eq!(completion::matches("srthm", &files), ["src/theme.rs"]);
    assert_eq!(completion::matches("zzz", &files), [""; 0]);
    assert_eq!(completion::matches("", &files), files);
}

#[test]
fn a_name_typed_in_full_comes_before_those_that_start_with_it() {
    assert_eq!(
        completion::matches("PR", &["pr-comments", "pr"]),
        ["pr", "pr-comments"]
    );
    assert_eq!(
        completion::matches("main.rs", &["app/main.rs", "main.rs"]),
        ["main.rs", "app/main.rs"]
    );
}

#[test]
fn a_choice_replaces_the_word() {
    let accept = |prompt: &str, choice: &str| {
        let (text, cursor) = at(prompt);
        let token: Token = completion::token(&text, cursor).expect("a token");
        let mut text = text;
        text.replace_range(
            token.range.clone(),
            &completion::replacement(&token, &text, choice),
        );
        text
    };

    assert_eq!(accept("/rev|", "review"), "/review ");
    assert_eq!(accept("/re|vew the diff", "review"), "/review the diff");
    assert_eq!(accept("read @ma|", "src/main.rs"), "read @src/main.rs ");
    assert_eq!(accept("@ma| now", "src/main.rs"), "@src/main.rs now");
    assert_eq!(accept("@my|", "my notes.md"), "@\"my notes.md\" ");
}

#[test]
fn attached_paths_are_written_at_the_cursor_as_words_of_their_own() {
    let attach = |prompt: &str, paths: &[&str]| {
        let (mut text, cursor) = at(prompt);
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let written = completion::attachment(&text[..cursor], &text[cursor..], &paths);
        text.insert_str(cursor, &written);
        text
    };

    assert_eq!(attach("|", &["/tmp/a.rs"]), "@/tmp/a.rs ");
    assert_eq!(
        attach("read |", &["/tmp/my notes.md"]),
        "read @\"/tmp/my notes.md\" "
    );
    assert_eq!(attach("see|", &["/a", "/b c"]), "see @/a @\"/b c\" ");
    assert_eq!(attach("see\n| now", &["/a"]), "see\n@/a now");
    assert_eq!(attach("see|", &[]), "see");
}

#[test]
fn the_files_of_a_space_leave_out_what_git_ignores() {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(".gitignore", "target\n");
    write("target/out", "");
    write(".git/HEAD", "");
    write(".github/ci.yml", "");
    write("src/main.rs", "");
    write("README.md", "");

    assert_eq!(
        completion::files(dir.path()),
        [".github/ci.yml", ".gitignore", "README.md", "src/main.rs"]
    );
}
