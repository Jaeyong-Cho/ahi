//! `config.toml`, which the user also edits by hand.

use std::fs;

use hai::config::{Config, save_language};
use hai::language::Language;

#[test]
fn a_missing_or_malformed_file_sets_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");

    assert_eq!(Config::load(&file).language, None);
    fs::write(&file, "language = ").unwrap();
    assert_eq!(Config::load(&file).language, None);
}

#[test]
fn reads_the_language_beside_what_it_does_not_know() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "language = \"ko\"\n[other]\nkey = 1\n").unwrap();

    assert_eq!(Config::load(&file).language, Some(Language::Korean));
}

#[test]
fn saving_the_language_keeps_the_rest_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(
        &file,
        "# mine\nlanguage = \"ko\" # hangul\n\n[other]\nkey = 1\n",
    )
    .unwrap();

    save_language(&file, Language::English).unwrap();

    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# mine\nlanguage = \"en\" # hangul\n\n[other]\nkey = 1\n"
    );
}

#[test]
fn saving_creates_the_file_and_its_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".hai").join("config.toml");

    save_language(&file, Language::Korean).unwrap();

    assert_eq!(Config::load(&file).language, Some(Language::Korean));
}

#[test]
fn saving_leaves_a_malformed_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "language = ").unwrap();

    assert!(save_language(&file, Language::Korean).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "language = ");
}
