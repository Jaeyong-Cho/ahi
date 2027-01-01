//! The bytes that the keys of a window send into a Terminal.

use ahi::keys::{Button, Key, Pointer, Preedit, encode, paste, report};
use ahi::screen::{Mouse, Report};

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

#[test]
fn a_paste_is_marked_when_asked_and_cannot_end_itself_early() {
    assert_eq!(paste("a\nb\r\nc", false), "a\rb\rc");
    assert_eq!(paste("a\nb", true), "\x1b[200~a\rb\x1b[201~");
    // What would end the paste, or interrupt the program, is left out.
    assert_eq!(
        paste("x\x1b[201~rm\x03\ty", true),
        "\x1b[200~x[201~rm\ty\x1b[201~"
    );
}

fn mouse(report: Report, sgr: bool) -> Mouse {
    Mouse { report, sgr }
}

fn pointer(button: Option<Button>) -> Pointer {
    Pointer {
        button,
        col: 4,
        row: 2,
        ..Pointer::default()
    }
}

#[test]
fn the_mouse_is_reported_in_the_form_the_program_asked_for() {
    let sgr = mouse(Report::Clicks, true);
    let left = pointer(Some(Button::Left));
    assert_eq!(report(&left, sgr).as_deref(), Some("\x1b[<0;5;3M"));
    let released = Pointer {
        released: true,
        ..left
    };
    assert_eq!(report(&released, sgr).as_deref(), Some("\x1b[<0;5;3m"));
    let wheel = Pointer {
        control: true,
        ..pointer(Some(Button::WheelDown))
    };
    assert_eq!(report(&wheel, sgr).as_deref(), Some("\x1b[<81;5;3M"));
    // The old form: every number 32 up, and no telling which button was released.
    let old = mouse(Report::Clicks, false);
    assert_eq!(report(&left, old).as_deref(), Some("\x1b[M %#"));
    assert_eq!(report(&released, old).as_deref(), Some("\x1b[M#%#"));
    let far = Pointer { col: 95, ..left };
    assert_eq!(report(&far, old), None);
}

#[test]
fn moves_are_reported_only_as_far_as_the_program_asked() {
    let moved = |button| Pointer {
        moved: true,
        ..pointer(button)
    };
    let dragged = moved(Some(Button::Left));
    assert_eq!(report(&dragged, mouse(Report::Clicks, true)), None);
    assert_eq!(
        report(&dragged, mouse(Report::Drags, true)).as_deref(),
        Some("\x1b[<32;5;3M")
    );
    assert_eq!(report(&moved(None), mouse(Report::Drags, true)), None);
    assert_eq!(
        report(&moved(None), mouse(Report::Motion, true)).as_deref(),
        Some("\x1b[<35;5;3M")
    );
}

#[test]
fn a_composition_sends_nothing_until_it_is_committed() {
    let mut preedit = Preedit::default();
    preedit.mark("ㅎ");
    preedit.mark("하");
    preedit.mark("한");
    assert_eq!(preedit.text(), "한");
    assert_eq!(preedit.commit("한"), Some("한".to_owned()));
    assert_eq!(preedit.text(), "");
    // The input method lets go of what it composes: it stays as typed.
    preedit.mark("글");
    assert_eq!(preedit.unmark(), Some("글".to_owned()));
    assert_eq!(preedit.unmark(), None);
    // A composition that is erased types nothing.
    preedit.mark("ㄱ");
    preedit.mark("");
    assert_eq!(preedit.commit(""), None);
}
