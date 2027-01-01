//! What a Terminal shows, as the Server sends it to a window. Independent of GPUI.
//!
//! The Server alone emulates the terminal. A window holds the [`Screen`] it got on attaching and
//! applies the [`ScreenUpdate`]s after it.

use serde::{Deserialize, Serialize};

/// The size of a Terminal, in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Default for Size {
    /// That of a Terminal until a window says its own.
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    /// The foreground or the background of the window, whichever the color is of.
    #[default]
    Default,
    /// One of the 256 of xterm. The first 16 are the named ones.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// The attributes of a cell, as bits.
pub mod style {
    pub const BOLD: u8 = 1;
    pub const DIM: u8 = 2;
    pub const ITALIC: u8 = 4;
    pub const UNDERLINE: u8 = 8;
    pub const INVERSE: u8 = 16;
    pub const STRIKEOUT: u8 = 32;
    pub const HIDDEN: u8 = 64;
}

/// Neighboring cells of the same colors and attributes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub text: String,
    /// How many columns they take.
    pub cols: u16,
    /// Whether each character takes one column. Else it is a single cell, such as a wide one.
    pub grid: bool,
    pub fg: Color,
    pub bg: Color,
    /// Bits of [`style`].
    pub style: u8,
}

/// A line of the screen, from its first column. The blank cells at its end are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row(pub Vec<Span>);

impl Row {
    pub fn text(&self) -> String {
        self.0.iter().map(|span| span.text.as_str()).collect()
    }
}

/// Where and how the cursor shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    /// Two over a wide character.
    pub cols: u16,
    pub shape: Shape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Block,
    Underline,
    Bar,
    Hollow,
}

/// Which of what the pointer does the program asked to be told of, each with those before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Report {
    /// Presses, releases and the wheel.
    Clicks,
    /// Moves with a button held.
    Drags,
    /// Every move.
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mouse {
    pub report: Report,
    /// Whether it takes the SGR form, which has no limit on the column.
    pub sgr: bool,
}

/// What the program asked of how the window sends its input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modes {
    /// Whether the arrow keys are to be sent as the program asked for them.
    pub app_cursor: bool,
    /// Whether a paste is to be marked as one.
    pub bracketed_paste: bool,
    /// `None` while the pointer is the window's, to select with.
    pub mouse: Option<Mouse>,
    /// Whether the wheel sends arrow keys: a full screen program has no scrollback.
    pub wheel_arrows: bool,
}

/// A cell of a Terminal, its line counted from the first one that the Terminal printed, so that
/// it stays the same as the scrollback drops the older ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    pub line: usize,
    pub col: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub size: Size,
    pub rows: Vec<Row>,
    /// `None` while it is hidden or scrolled out of sight.
    pub cursor: Option<Cursor>,
    /// The line of its first row, as in [`Place`].
    pub top: usize,
    pub modes: Modes,
}

/// What of a [`Screen`] changed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScreenUpdate {
    pub size: Size,
    pub cursor: Option<Cursor>,
    pub top: usize,
    pub modes: Modes,
    /// By their place.
    pub rows: Vec<(u16, Row)>,
}

impl Screen {
    /// Its lines, each without the blanks at its end.
    pub fn text(&self) -> String {
        let lines: Vec<String> = self.rows.iter().map(Row::text).collect();
        lines.join("\n")
    }

    /// All of it, as an update.
    pub fn whole(&self) -> ScreenUpdate {
        ScreenUpdate {
            size: self.size,
            cursor: self.cursor,
            top: self.top,
            modes: self.modes,
            rows: (0..).zip(self.rows.iter().cloned()).collect(),
        }
    }

    /// What turns this into `next`. `None` when they are the same.
    pub fn update_to(&self, next: &Screen) -> Option<ScreenUpdate> {
        if self == next {
            return None;
        }
        let mut update = next.whole();
        if self.size == next.size {
            let changed = |(at, row): &(u16, Row)| self.rows.get(usize::from(*at)) != Some(row);
            update.rows.retain(changed);
        }
        Some(update)
    }

    pub fn apply(&mut self, update: ScreenUpdate) {
        self.size = update.size;
        self.cursor = update.cursor;
        self.top = update.top;
        self.modes = update.modes;
        self.rows
            .resize_with(usize::from(update.size.rows), Row::default);
        for (at, row) in update.rows {
            if let Some(held) = self.rows.get_mut(usize::from(at)) {
                *held = row;
            }
        }
    }
}
