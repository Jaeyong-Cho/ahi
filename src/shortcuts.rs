//! The chords and the `Ctrl+A` prefix that work on the tabs and the Spaces of a window, wherever
//! its focus is, the keys that move between its Panes, and what `Ctrl+C` does in a Session.
//! Independent of GPUI.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::keys::Key;
use crate::panes::Toward;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    NewSpace,
    NewTab,
    CloseTab,
    CloseSpace,
    /// Counted from 0.
    SelectTab(usize),
    NextTab,
    PreviousTab,
    ChooseTab,
    ChooseSpace,
    RenameTab,
    CloseWindow,
    FocusPane(Toward),
    BiggerText,
    SmallerText,
    FirstTextSize,
}

/// What a key press comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// It is not for the window: what has the focus gets it.
    Pass,
    /// The prefix: the next key is a command.
    Arm,
    /// A modifier on its own while the prefix waits.
    Wait,
    /// No command came after the prefix, which is over.
    Disarm,
    Run(Command),
    /// The prefix pressed twice: what has the focus gets it.
    Through,
}

/// Held with Cmd on macOS and with Ctrl+Shift elsewhere. Shift is what each entry says, as it
/// tells the digits and brackets from what they type.
const CHORDS: [(&str, bool, Command); 9] = [
    ("n", false, Command::NewSpace),
    ("t", false, Command::NewTab),
    ("w", false, Command::CloseTab),
    ("[", true, Command::PreviousTab),
    ("]", true, Command::NextTab),
    ("=", false, Command::BiggerText),
    // Cmd++ on macOS.
    ("=", true, Command::BiggerText),
    ("-", false, Command::SmallerText),
    ("0", false, Command::FirstTextSize),
];

/// After `Ctrl+A`, as tmux has them.
const PREFIXED: [(&str, bool, Command); 9] = [
    ("c", false, Command::NewTab),
    ("n", false, Command::NextTab),
    ("p", false, Command::PreviousTab),
    ("w", false, Command::ChooseTab),
    ("s", false, Command::ChooseSpace),
    (",", false, Command::RenameTab),
    ("x", false, Command::CloseTab),
    ("7", true, Command::CloseSpace),
    ("d", false, Command::CloseWindow),
];

/// The key without Shift, and whether Shift is held: a platform may name a shifted key by what it
/// types on a US keyboard, with Shift left out.
fn unshifted<'a>(key: &Key<'a>) -> (&'a str, bool) {
    let base = match key.name {
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        "_" => "-",
        "+" => "=",
        "{" => "[",
        "}" => "]",
        name => return (name, key.shift),
    };
    (base, true)
}

/// Where the digit of `name` points to, counted from 0: `1` to `9`.
fn digit(name: &str) -> Option<usize> {
    let digit: usize = name.parse().ok()?;
    (1..=9).contains(&digit).then(|| digit - 1)
}

fn chord(key: &Key, mac: bool) -> Option<Command> {
    let (name, shift) = unshifted(key);
    // Ctrl+Shift is the modifier elsewhere, which leaves no Shift to tell keys apart by.
    let held = match mac {
        true => key.platform && !key.control && !key.alt,
        false => key.control && shift && !key.platform && !key.alt,
    };
    if !held {
        return None;
    }
    let told_apart = |wanted: bool| !mac || wanted == shift;
    let found = CHORDS.iter().find(|(k, s, _)| *k == name && told_apart(*s));
    found.map(|&(_, _, command)| command).or_else(|| {
        let at = digit(name).filter(|_| told_apart(false));
        at.map(Command::SelectTab)
    })
}

/// `Ctrl` alone with h, j, k or l, as Vim moves between its windows.
fn toward(key: &Key) -> Option<Toward> {
    if !key.control || key.shift || key.alt || key.platform {
        return None;
    }
    match key.name {
        "h" => Some(Toward::Left),
        "j" => Some(Toward::Down),
        "k" => Some(Toward::Up),
        "l" => Some(Toward::Right),
        _ => None,
    }
}

#[derive(Default)]
pub struct Prefix {
    armed: bool,
}

impl Prefix {
    pub fn armed(&self) -> bool {
        self.armed
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }

    /// `panes` says that Panes are on screen, without which the keys that move between them are
    /// for what has the focus.
    pub fn press(&mut self, key: &Key, mac: bool, panes: bool) -> Press {
        let modifier = ["shift", "control", "alt", "platform", "function"].contains(&key.name);
        if self.armed && modifier {
            return Press::Wait;
        }
        let armed = std::mem::take(&mut self.armed);
        if let Some(command) = chord(key, mac) {
            return Press::Run(command);
        }
        let is_prefix = key.name == "a" && key.control && !key.shift && !key.alt && !key.platform;
        if is_prefix {
            self.armed = !armed;
            return match armed {
                true => Press::Through,
                false => Press::Arm,
            };
        }
        if !armed {
            let toward = toward(key).filter(|_| panes);
            return toward.map_or(Press::Pass, |toward| Press::Run(Command::FocusPane(toward)));
        }
        if key.control || key.alt || key.platform {
            return Press::Disarm;
        }
        let (name, shift) = unshifted(key);
        let found = PREFIXED.iter().find(|(k, s, _)| *k == name && *s == shift);
        let command = found
            .map(|&(_, _, command)| command)
            .or_else(|| digit(name).filter(|_| !shift).map(Command::SelectTab));
        command.map_or(Press::Disarm, Press::Run)
    }
}

/// How soon after the first closing `Ctrl+C` the second one closes.
pub const CLOSE_WITHIN: Duration = Duration::from_secs(2);

/// What a `Ctrl+C` in a Session finds there.
#[derive(Clone, Copy, Debug, Default)]
pub struct CtrlCContext {
    pub mac: bool,
    /// Linux does not mark the repeat of a held key, so the key is down until its release.
    pub linux: bool,
    /// Text of the window is selected.
    pub selection: bool,
    /// The prompt has text.
    pub prompt: bool,
    pub turn_open: bool,
    /// The repeat of a key that is held down.
    pub held: bool,
}

/// What a `Ctrl+C` in a Session asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptAction {
    Copy,
    ClearPrompt,
    Cancel,
    /// Tells that the next one closes.
    Hint,
    Close,
    Ignore,
}

/// Whether `c` is down since a press on Linux. One for all the Sessions of a window: a held key goes
/// on into the Session that a close shows next.
#[derive(Clone, Default)]
pub struct CKeyDown(Rc<Cell<bool>>);

impl CKeyDown {
    pub fn release(&self) {
        self.0.set(false);
    }
}

#[derive(Default)]
pub struct Interrupt {
    /// When the first closing press was.
    first: Option<Instant>,
    down: CKeyDown,
}

impl Interrupt {
    /// Who hears the release of `c` releases `down`.
    pub fn new(down: CKeyDown) -> Self {
        Self { first: None, down }
    }

    pub fn disarm(&mut self) {
        self.first = None;
    }

    pub fn press(&mut self, key: CtrlCContext, now: Instant) -> InterruptAction {
        if key.held || self.down.0.get() {
            return InterruptAction::Ignore;
        }
        self.down.0.set(key.linux);
        if key.selection && !key.mac {
            return InterruptAction::Copy;
        }
        let first = self.first.take();
        if key.prompt {
            InterruptAction::ClearPrompt
        } else if key.turn_open {
            InterruptAction::Cancel
        } else if first.is_some_and(|first| now.duration_since(first) <= CLOSE_WITHIN) {
            InterruptAction::Close
        } else {
            self.first = Some(now);
            InterruptAction::Hint
        }
    }
}

/// What a key does to a list to pick from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListPress {
    Move(usize),
    Pick(usize),
    Cancel,
    Ignore,
}

/// The key of `name` on a list of `len` with the one at `selected` marked.
pub fn list_press(name: &str, selected: usize, len: usize) -> ListPress {
    match name {
        "down" | "j" if len > 0 => ListPress::Move((selected + 1) % len),
        "up" | "k" if len > 0 => ListPress::Move((selected + len - 1) % len),
        "enter" if selected < len => ListPress::Pick(selected),
        "escape" | "q" => ListPress::Cancel,
        name => match digit(name) {
            Some(at) if at < len => ListPress::Pick(at),
            _ => ListPress::Ignore,
        },
    }
}
