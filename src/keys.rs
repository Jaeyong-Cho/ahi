//! What the keys, the mouse and the input method of a window send into a Terminal, as xterm does.
//! Independent of GPUI.

use crate::screen::{Mouse, Report};

/// A key that was pressed, by the names that GPUI has for it.
#[derive(Default)]
pub struct Key<'a> {
    pub name: &'a str,
    /// The text that it types, if it types any.
    pub typed: Option<&'a str>,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Command key of macOS, or the Windows key: a shortcut of the app.
    pub platform: bool,
}

/// `None` when the key sends nothing. `app_cursor` is
/// [`Modes::app_cursor`](crate::screen::Modes::app_cursor).
pub fn encode(key: &Key, app_cursor: bool) -> Option<String> {
    if key.platform {
        return None;
    }
    let modifiers = 1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.control);
    // The keys that end an escape sequence with a letter.
    let cursor = |letter: char| match modifiers {
        1 if app_cursor => format!("\x1bO{letter}"),
        1 => format!("\x1b[{letter}"),
        _ => format!("\x1b[1;{modifiers}{letter}"),
    };
    // Those with a number and `~`.
    let numbered = |number: u8| match modifiers {
        1 => format!("\x1b[{number}~"),
        _ => format!("\x1b[{number};{modifiers}~"),
    };
    let meta = |text: &str| match key.alt {
        true => format!("\x1b{text}"),
        false => text.to_owned(),
    };
    Some(match key.name {
        "enter" => meta("\r"),
        "backspace" if key.control => meta("\x08"),
        "backspace" => meta("\x7f"),
        "tab" if key.shift => "\x1b[Z".to_owned(),
        "tab" => "\t".to_owned(),
        "escape" => "\x1b".to_owned(),
        "space" if key.control => meta("\0"),
        "space" => meta(" "),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => numbered(2),
        "delete" => numbered(3),
        "pageup" => numbered(5),
        "pagedown" => numbered(6),
        "f1" => "\x1bOP".to_owned(),
        "f2" => "\x1bOQ".to_owned(),
        "f3" => "\x1bOR".to_owned(),
        "f4" => "\x1bOS".to_owned(),
        "f5" => numbered(15),
        "f6" => numbered(17),
        "f7" => numbered(18),
        "f8" => numbered(19),
        "f9" => numbered(20),
        "f10" => numbered(21),
        "f11" => numbered(23),
        "f12" => numbered(24),
        name => {
            let mut chars = name.chars();
            let single = chars.next().filter(|_| chars.next().is_none());
            if key.control {
                let code = match single? {
                    letter @ 'a'..='z' => letter as u8 - b'a' + 1,
                    '@' => 0,
                    '[' => 27,
                    '\\' => 28,
                    ']' => 29,
                    '^' | '6' => 30,
                    '_' | '-' | '/' => 31,
                    _ => return None,
                };
                meta(&char::from(code).to_string())
            } else if let Some(typed) = key.typed {
                typed.to_owned()
            } else {
                let letter = single?;
                let letter = match key.shift {
                    true => letter.to_ascii_uppercase(),
                    false => letter,
                };
                meta(&letter.to_string())
            }
        }
    })
}

/// `text` from the clipboard, each line ended as `Enter` ends it. `bracketed` is
/// [`Modes::bracketed_paste`](crate::screen::Modes::bracketed_paste): the program then takes it
/// for a paste and runs none of it until the user says.
pub fn paste(text: &str, bracketed: bool) -> String {
    let text: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        // A control character would act as a key, and an escape could end the paste early.
        .filter(|&c| !c.is_control() || c == '\r' || c == '\t')
        .collect();
    match bracketed {
        true => format!("\x1b[200~{text}\x1b[201~"),
        false => text,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

/// What the pointer did over a cell.
#[derive(Clone, Copy, Default)]
pub struct Pointer {
    /// `None` for a move with no button held.
    pub button: Option<Button>,
    pub released: bool,
    pub moved: bool,
    pub col: u16,
    pub row: u16,
    pub alt: bool,
    pub control: bool,
}

/// What tells the program of `pointer`. `None` when it did not ask to be told.
pub fn report(pointer: &Pointer, mouse: Mouse) -> Option<String> {
    let asked = match (pointer.moved, pointer.button) {
        (false, _) => Report::Clicks,
        (true, Some(_)) => Report::Drags,
        (true, None) => Report::Motion,
    };
    if mouse.report < asked {
        return None;
    }
    let mut code: u8 = match pointer.button {
        Some(Button::Left) => 0,
        Some(Button::Middle) => 1,
        Some(Button::Right) => 2,
        Some(Button::WheelUp) => 64,
        Some(Button::WheelDown) => 65,
        None => 3,
    };
    code += 32 * u8::from(pointer.moved) + 8 * u8::from(pointer.alt);
    code += 16 * u8::from(pointer.control);
    let (col, row) = (u32::from(pointer.col) + 1, u32::from(pointer.row) + 1);
    if mouse.sgr {
        let end = if pointer.released { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{col};{row}{end}"));
    }
    if pointer.released {
        code = code & !3 | 3;
    }
    // A number is one byte: past ASCII it would go as two.
    let byte = |number: u32| u8::try_from(number + 32).ok().filter(u8::is_ascii);
    let bytes = [byte(code.into())?, byte(col)?, byte(row)?];
    Some(format!(
        "\x1b[M{}",
        bytes.map(char::from).iter().collect::<String>()
    ))
}

/// What the input method composes and has not typed yet, such as a Hangul syllable. The window
/// shows it at the cursor; the Terminal is sent nothing of it.
#[derive(Default)]
pub struct Preedit(String);

impl Preedit {
    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn mark(&mut self, text: &str) {
        text.clone_into(&mut self.0);
    }

    /// The input method types `text`, in place of what it composed. Returns what to send.
    pub fn commit(&mut self, text: &str) -> Option<String> {
        self.0.clear();
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// The input method ends the composition as it is. Returns what to send.
    pub fn unmark(&mut self) -> Option<String> {
        let text = std::mem::take(&mut self.0);
        (!text.is_empty()).then_some(text)
    }
}
