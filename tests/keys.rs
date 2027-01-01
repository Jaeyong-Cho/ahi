//! The bytes that the keys of a window send into a Terminal.

use ahi::keys::{Key, encode};

fn key(name: &str) -> Key<'_> {
    Key {
        name,
        ..Key::default()
    }
}

fn sent(key: Key) -> Option<String> {
    encode(&key, false)
}

#[test]
fn typed_characters_are_sent_as_typed() {
    let typed = Key {
        name: "a",
        typed: Some("A"),
        shift: true,
        ..Key::default()
    };
    assert_eq!(sent(typed).as_deref(), Some("A"));
    assert_eq!(sent(key("enter")).as_deref(), Some("\r"));
    assert_eq!(sent(key("backspace")).as_deref(), Some("\x7f"));
    assert_eq!(sent(key("tab")).as_deref(), Some("\t"));
    assert_eq!(sent(key("escape")).as_deref(), Some("\x1b"));
    assert_eq!(sent(key("space")).as_deref(), Some(" "));
}

#[test]
fn control_and_meta_are_sent_as_a_terminal_sends_them() {
    let control = |name| {
        sent(Key {
            control: true,
            ..key(name)
        })
    };
    assert_eq!(control("c").as_deref(), Some("\x03"));
    assert_eq!(control("d").as_deref(), Some("\x04"));
    assert_eq!(control("[").as_deref(), Some("\x1b"));
    assert_eq!(control("space").as_deref(), Some("\0"));
    let meta = Key {
        alt: true,
        ..key("b")
    };
    assert_eq!(sent(meta).as_deref(), Some("\x1bb"));
}

#[test]
fn arrows_follow_the_mode_the_program_asked_for() {
    assert_eq!(encode(&key("up"), false).as_deref(), Some("\x1b[A"));
    assert_eq!(encode(&key("up"), true).as_deref(), Some("\x1bOA"));
    let word_left = Key {
        control: true,
        ..key("left")
    };
    assert_eq!(encode(&word_left, true).as_deref(), Some("\x1b[1;5D"));
    assert_eq!(sent(key("delete")).as_deref(), Some("\x1b[3~"));
    assert_eq!(sent(key("f5")).as_deref(), Some("\x1b[15~"));
    let back_tab = Key {
        shift: true,
        ..key("tab")
    };
    assert_eq!(sent(back_tab).as_deref(), Some("\x1b[Z"));
}

#[test]
fn a_shortcut_of_the_app_sends_nothing() {
    let quit = Key {
        platform: true,
        ..key("q")
    };
    assert_eq!(sent(quit), None);
    assert_eq!(sent(key("shift")), None);
}
