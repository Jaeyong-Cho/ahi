//! The colors of a box that has them by its meaning.

use super::Color;

/// What a box stands for, as its shape says.
#[derive(Clone, Copy)]
pub(super) enum Role {
    Plain,
    Store,
    /// An external system or a user.
    Outside,
}

/// The colors of one box.
#[derive(Clone, Copy)]
pub(super) struct Paint {
    pub fill: Color,
    pub border: Color,
    pub ink: Color,
    /// Whether these are the colors of the focus.
    pub focus: bool,
}

impl Paint {
    /// Those of the theme for `role` and the class `focus`, unless `styles`, the `name:value`
    /// declarations of the box and its classes, name others.
    pub fn of<'a>(
        role: Role,
        mut classes: impl Iterator<Item = &'a str>,
        styles: impl Iterator<Item = &'a str>,
    ) -> Self {
        let named: Vec<(&str, Color)> = styles
            .filter_map(|style| style.split_once(':'))
            .filter_map(|(name, value)| Some((name.trim(), hex(value)?)))
            .collect();
        let mut paint = Self {
            fill: match role {
                Role::Plain => Color::Background,
                Role::Store => Color::Store,
                Role::Outside => Color::Outside,
            },
            border: Color::Primary,
            ink: Color::Foreground,
            focus: false,
        };
        // The ink of the focus can be read on its fill alone, so it goes where that one does.
        if classes.any(|class| class == "focus") && !named.iter().any(|(name, _)| *name == "fill") {
            paint.fill = Color::Primary;
            // Else the inner lines of a shape, such as the rim of a cylinder, are lost.
            paint.border = Color::PrimaryForeground;
            paint.ink = Color::PrimaryForeground;
            paint.focus = true;
        }
        for (name, color) in named {
            match name {
                "fill" => paint.fill = color,
                "stroke" => paint.border = color,
                "color" => paint.ink = color,
                _ => {}
            }
        }
        // The ink of the theme may not be readable on a fill that is named.
        if let (Color::Rgb(fill), Color::Foreground) = (paint.fill, paint.ink) {
            paint.ink = Color::InkOn(fill);
        }
        paint
    }

    /// For a box that has no fill: the focus then shows in its lines and text, as what is read on
    /// the fill alone would be lost.
    pub fn without_fill(mut self) -> Self {
        if matches!(self.ink, Color::InkOn(_)) {
            self.ink = Color::Foreground;
        }
        if self.focus {
            for color in [&mut self.border, &mut self.ink] {
                if *color == Color::PrimaryForeground {
                    *color = Color::Primary;
                }
            }
        }
        self
    }
}

/// `#rgb` or `#rrggbb`. Other ways to write a color are left to the theme.
fn hex(value: &str) -> Option<Color> {
    let digits = value.trim().strip_prefix('#')?;
    let digits: String = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 => digits.to_string(),
        _ => return None,
    };
    u32::from_str_radix(&digits, 16).ok().map(Color::Rgb)
}
