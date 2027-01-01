//! What the chords and the `Ctrl+A` prefix of the window ask for.

use ahi::keys::Key;
use ahi::shortcuts::{Command, ListPress, Prefix, Press, list_press};

fn key(name: &str) -> Key<'_> {
    Key {
        name,
        ..Key::default()
    }
}

fn command(name: &str) -> Key<'_> {
    Key {
        platform: true,
        ..key(name)
    }
}

fn control_shift(name: &str) -> Key<'_> {
    Key {
        control: true,
        shift: true,
        ..key(name)
    }
}

fn control(name: &str) -> Key<'_> {
    Key {
        control: true,
        ..key(name)
    }
}

fn direct(mac: bool, key: Key) -> Press {
    Prefix::default().press(&key, mac)
}

/// What `key` does once `Ctrl+A` was pressed.
fn prefixed(key: Key) -> Press {
    let mut prefix = Prefix::default();
    assert_eq!(prefix.press(&control("a"), true), Press::Arm);
    prefix.press(&key, true)
}

#[test]
fn command_chords_run_on_macos() {
    for (name, expected) in [
        ("n", Command::NewSpace),
        ("t", Command::NewTab),
        ("w", Command::CloseTab),
        ("1", Command::SelectTab(0)),
        ("9", Command::SelectTab(8)),
    ] {
        assert_eq!(direct(true, command(name)), Press::Run(expected), "{name}");
    }
    // macOS names a shifted bracket by what it types, and leaves Shift out.
    assert_eq!(direct(true, command("{")), Press::Run(Command::PreviousTab));
    assert_eq!(direct(true, command("}")), Press::Run(Command::NextTab));
    let bracket = Key {
        shift: true,
        ..command("]")
    };
    assert_eq!(direct(true, bracket), Press::Run(Command::NextTab));
}

#[test]
fn control_shift_chords_run_elsewhere() {
    for (name, expected) in [
        ("n", Command::NewSpace),
        ("t", Command::NewTab),
        ("w", Command::CloseTab),
        ("1", Command::SelectTab(0)),
        ("[", Command::PreviousTab),
        ("]", Command::NextTab),
    ] {
        assert_eq!(
            direct(false, control_shift(name)),
            Press::Run(expected),
            "{name}"
        );
    }
    // Linux names a shifted digit or bracket by what it types.
    for (name, expected) in [
        ("!", Command::SelectTab(0)),
        ("(", Command::SelectTab(8)),
        ("{", Command::PreviousTab),
    ] {
        assert_eq!(direct(false, control(name)), Press::Run(expected), "{name}");
    }
}

#[test]
fn other_keys_are_left_to_what_has_the_focus() {
    for (mac, key) in [
        (true, key("n")),
        (true, control_shift("t")),
        (true, command("c")),
        (true, command("v")),
        (true, command("[")),
        (false, command("t")),
        (false, control("t")),
        (false, control("w")),
        (false, control_shift("c")),
        (false, control_shift("v")),
    ] {
        assert_eq!(direct(mac, key), Press::Pass);
    }
}

#[test]
fn the_prefix_takes_the_keys_of_tmux() {
    for (name, expected) in [
        ("c", Command::NewTab),
        ("n", Command::NextTab),
        ("p", Command::PreviousTab),
        ("1", Command::SelectTab(0)),
        ("9", Command::SelectTab(8)),
        ("w", Command::ChooseTab),
        ("s", Command::ChooseSpace),
        (",", Command::RenameTab),
        ("x", Command::CloseTab),
        ("&", Command::CloseSpace),
        ("d", Command::CloseWindow),
    ] {
        assert_eq!(prefixed(key(name)), Press::Run(expected), "{name}");
    }
    let ampersand = Key {
        shift: true,
        ..key("7")
    };
    assert_eq!(prefixed(ampersand), Press::Run(Command::CloseSpace));
}

#[test]
fn the_prefix_is_over_after_one_key() {
    let mut prefix = Prefix::default();
    prefix.press(&control("a"), true);
    assert_eq!(prefix.press(&key("z"), true), Press::Disarm);
    assert_eq!(prefix.press(&key("c"), true), Press::Pass);
    assert!(!prefix.armed());
}

#[test]
fn the_prefix_twice_goes_through() {
    assert_eq!(prefixed(control("a")), Press::Through);
}

#[test]
fn a_modifier_alone_leaves_the_prefix_waiting() {
    let mut prefix = Prefix::default();
    prefix.press(&control("a"), true);
    assert_eq!(prefix.press(&key("shift"), true), Press::Wait);
    assert_eq!(
        prefix.press(&key("&"), true),
        Press::Run(Command::CloseSpace)
    );
}

#[test]
fn a_list_is_walked_and_picked_from_by_keys() {
    assert_eq!(list_press("down", 2, 3), ListPress::Move(0));
    assert_eq!(list_press("k", 0, 3), ListPress::Move(2));
    assert_eq!(list_press("enter", 1, 3), ListPress::Pick(1));
    assert_eq!(list_press("3", 0, 3), ListPress::Pick(2));
    assert_eq!(list_press("4", 0, 3), ListPress::Ignore);
    assert_eq!(list_press("escape", 0, 3), ListPress::Cancel);
    assert_eq!(list_press("q", 0, 3), ListPress::Cancel);
    assert_eq!(list_press("x", 0, 3), ListPress::Ignore);
}
