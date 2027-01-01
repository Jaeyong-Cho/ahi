//! What the keys of a window send into a Terminal, as xterm does. Independent of GPUI.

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
/// [`Screen::app_cursor`](crate::screen::Screen::app_cursor).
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
