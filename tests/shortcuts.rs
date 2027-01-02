//! What the chords and the `Ctrl+A` prefix of the window ask for.

use std::time::{Duration, Instant};

use ahi::keys::Key;
use ahi::panes::Toward;
use ahi::shortcuts::{
    CKeyDown, Command, CtrlCContext, Interrupt, InterruptAction, ListPress, Prefix, Press,
    list_press,
};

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
    Prefix::default().press(&key, mac, false)
}

/// What `key` does once `Ctrl+A` was pressed.
fn prefixed(key: Key) -> Press {
    let mut prefix = Prefix::default();
    assert_eq!(prefix.press(&control("a"), true, false), Press::Arm);
    prefix.press(&key, true, false)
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
fn command_resizes_the_text_on_macos() {
    for (name, expected) in [
        ("=", Command::BiggerText),
        // Cmd++, which macOS names by what it types.
        ("+", Command::BiggerText),
        ("-", Command::SmallerText),
        ("0", Command::FirstTextSize),
    ] {
        assert_eq!(direct(true, command(name)), Press::Run(expected), "{name}");
    }
    let plus = Key {
        shift: true,
        ..command("=")
    };
    assert_eq!(direct(true, plus), Press::Run(Command::BiggerText));
    for name in ["_", ")"] {
        assert_eq!(direct(true, command(name)), Press::Pass, "{name}");
    }
}

#[test]
fn control_shift_resizes_the_text_elsewhere() {
    for (name, expected) in [
        ("=", Command::BiggerText),
        ("-", Command::SmallerText),
        ("0", Command::FirstTextSize),
    ] {
        let press = direct(false, control_shift(name));
        assert_eq!(press, Press::Run(expected), "{name}");
    }
    // Linux names a shifted key by what it types.
    for (name, expected) in [
        ("+", Command::BiggerText),
        ("_", Command::SmallerText),
        (")", Command::FirstTextSize),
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
        // The undo of shells.
        (false, control("-")),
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
    prefix.press(&control("a"), true, false);
    assert_eq!(prefix.press(&key("z"), true, false), Press::Disarm);
    assert_eq!(prefix.press(&key("c"), true, false), Press::Pass);
    assert!(!prefix.armed());
}

#[test]
fn the_prefix_twice_goes_through() {
    assert_eq!(prefixed(control("a")), Press::Through);
}

#[test]
fn a_modifier_alone_leaves_the_prefix_waiting() {
    let mut prefix = Prefix::default();
    prefix.press(&control("a"), true, false);
    assert_eq!(prefix.press(&key("shift"), true, false), Press::Wait);
    assert_eq!(
        prefix.press(&key("&"), true, false),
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

/// `Ctrl+C` with an empty prompt and no turn, on Linux or Windows.
fn idle() -> CtrlCContext {
    CtrlCContext::default()
}

#[test]
fn ctrl_c_clears_the_prompt_ahead_of_the_turn() {
    let typing = CtrlCContext {
        prompt: true,
        turn_open: true,
        ..idle()
    };
    let now = Instant::now();
    assert_eq!(
        Interrupt::default().press(typing, now),
        InterruptAction::ClearPrompt
    );
}

#[test]
fn ctrl_c_cancels_an_open_turn_however_often_it_is_pressed() {
    let working = CtrlCContext {
        turn_open: true,
        ..idle()
    };
    let (mut interrupt, now) = (Interrupt::default(), Instant::now());
    for _ in 0..3 {
        assert_eq!(interrupt.press(working, now), InterruptAction::Cancel);
    }
    // None of them counts towards closing.
    assert_eq!(interrupt.press(idle(), now), InterruptAction::Hint);
}

#[test]
fn ctrl_c_copies_the_selection_except_on_macos() {
    let selected = CtrlCContext {
        selection: true,
        prompt: true,
        ..idle()
    };
    let now = Instant::now();
    assert_eq!(
        Interrupt::default().press(selected, now),
        InterruptAction::Copy
    );
    let mac = CtrlCContext {
        mac: true,
        ..selected
    };
    assert_eq!(
        Interrupt::default().press(mac, now),
        InterruptAction::ClearPrompt
    );
}

#[test]
fn a_second_ctrl_c_within_two_seconds_closes() {
    let (mut interrupt, now) = (Interrupt::default(), Instant::now());
    assert_eq!(interrupt.press(idle(), now), InterruptAction::Hint);
    let later = now + Duration::from_millis(1900);
    assert_eq!(interrupt.press(idle(), later), InterruptAction::Close);
}

#[test]
fn a_ctrl_c_after_two_seconds_starts_over() {
    let (mut interrupt, now) = (Interrupt::default(), Instant::now());
    interrupt.press(idle(), now);
    let late = now + Duration::from_millis(2100);
    assert_eq!(interrupt.press(idle(), late), InterruptAction::Hint);
    assert_eq!(interrupt.press(idle(), late), InterruptAction::Close);
}

#[test]
fn a_held_ctrl_c_counts_once() {
    let held = CtrlCContext {
        held: true,
        ..idle()
    };
    let (mut interrupt, now) = (Interrupt::default(), Instant::now());
    interrupt.press(idle(), now);
    assert_eq!(interrupt.press(held, now), InterruptAction::Ignore);
    assert_eq!(interrupt.press(idle(), now), InterruptAction::Close);
}

#[test]
fn a_ctrl_c_held_on_linux_counts_once_until_the_key_is_released() {
    // Linux does not say that a press is a repeat.
    let linux = CtrlCContext {
        linux: true,
        ..idle()
    };
    // A Session view each, on the one keyboard.
    let down = CKeyDown::default();
    let (mut closed, mut next) = (Interrupt::new(down.clone()), Interrupt::new(down.clone()));
    let now = Instant::now();
    assert_eq!(closed.press(linux, now), InterruptAction::Hint);
    assert_eq!(closed.press(linux, now), InterruptAction::Ignore);
    assert_eq!(next.press(linux, now), InterruptAction::Ignore);
    down.release();
    // The armed press stays with its own Session.
    assert_eq!(next.press(linux, now), InterruptAction::Hint);
    down.release();
    assert_eq!(closed.press(linux, now), InterruptAction::Close);
}

#[test]
fn clearing_the_prompt_takes_back_the_first_closing_press() {
    let typing = CtrlCContext {
        prompt: true,
        ..idle()
    };
    let (mut interrupt, now) = (Interrupt::default(), Instant::now());
    interrupt.press(idle(), now);
    interrupt.press(typing, now);
    assert_eq!(interrupt.press(idle(), now), InterruptAction::Hint);
}

#[test]
fn control_h_j_k_l_move_the_focus_only_while_panes_are_on_screen() {
    for mac in [true, false] {
        for (name, toward) in [
            ("h", Toward::Left),
            ("j", Toward::Down),
            ("k", Toward::Up),
            ("l", Toward::Right),
        ] {
            let with_panes = Prefix::default().press(&control(name), mac, true);
            assert_eq!(with_panes, Press::Run(Command::FocusPane(toward)), "{name}");
            assert_eq!(direct(mac, control(name)), Press::Pass, "{name}");
        }
    }
}

#[test]
fn only_control_alone_moves_the_focus() {
    let shift = Key {
        shift: true,
        ..control("h")
    };
    let alt = Key {
        alt: true,
        ..control("h")
    };
    let platform = Key {
        platform: true,
        ..control("h")
    };
    for held in [key("h"), shift, alt, platform] {
        assert_eq!(Prefix::default().press(&held, true, true), Press::Pass);
    }
}

#[test]
fn control_h_after_the_prefix_moves_no_focus() {
    let mut prefix = Prefix::default();
    assert_eq!(prefix.press(&control("a"), true, true), Press::Arm);
    assert_eq!(prefix.press(&control("h"), true, true), Press::Disarm);
}
