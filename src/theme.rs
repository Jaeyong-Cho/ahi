//! The Token Light and Token Dark colors: <https://github.com/ThorstenRhau/token>, and which of
//! the two the window has.

use std::rc::Rc;

use ahi::config::{self, ThemeChoice};
use ahi::font_size::FontSize;
use ahi::language::tr;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, Theme, ThemeConfig, ThemeMode,
    button::{Button, ButtonVariants as _},
    popover::Popover,
    v_flex,
};
use gpui_kit::*;

const TOKEN_LIGHT: &str = include_str!("token-light.json");
const TOKEN_DARK: &str = include_str!("token-dark.json");

/// What the user chose.
struct ChosenTheme(ThemeChoice);

impl Global for ChosenTheme {}

pub fn init(cx: &mut App) {
    let read = |text| {
        let config: ThemeConfig = serde_json::from_str(text).expect("the token files are themes");
        Rc::new(config)
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = read(TOKEN_LIGHT);
    theme.dark_theme = read(TOKEN_DARK);
    Theme::change(ThemeMode::Light, None, cx);
}

/// Shows `window` as `choice` says, and from now on as the system is while that is chosen.
pub fn open(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    cx.set_global(ChosenTheme(choice));
    apply(window, cx);
    window
        .observe_window_appearance(|window, cx| {
            if cx.global::<ChosenTheme>().0 == ThemeChoice::System {
                apply(window, cx);
            }
        })
        .detach();
}

fn apply(window: &mut Window, cx: &mut App) {
    match cx.global::<ChosenTheme>().0 {
        ThemeChoice::System => Theme::sync_system_appearance(Some(window), cx),
        ThemeChoice::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        ThemeChoice::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
}

/// The button that opens the choice of the theme of the whole window.
pub fn button() -> Div {
    use ThemeChoice::*;

    let popover = Popover::new("theme-popover")
        .trigger(
            Button::new("theme")
                .ghost()
                .small()
                .icon(IconName::SunMoon)
                .accessibility_label(tr("Theme", "테마"))
                .tooltip(tr("Theme", "테마")),
        )
        .content(|_, _, cx| {
            let popover = cx.entity();
            let chosen = cx.global::<ChosenTheme>().0;
            v_flex()
                .gap_1()
                .text_xs()
                .children([System, Light, Dark].map(|choice| {
                    let popover = popover.clone();
                    let mark = if choice == chosen { "✓ " } else { "" };
                    let name = match choice {
                        System => tr("System", "시스템"),
                        Light => tr("Light", "밝게"),
                        Dark => tr("Dark", "어둡게"),
                    };
                    Button::new(choice.code())
                        .ghost()
                        .xsmall()
                        .selected(choice == chosen)
                        .label(format!("{mark}{name}"))
                        .on_click(move |_, window, cx| {
                            popover.update(cx, |popover, cx| popover.dismiss(window, cx));
                            choose(choice, window, cx);
                        })
                }))
        });
    // Not the button itself: it would keep the click that opens the popover from it.
    div().occlude().child(popover)
}

fn choose(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    cx.set_global(ChosenTheme(choice));
    apply(window, cx);
    // Saved even when unchanged, so that it replaces a value that cannot be read.
    if let Some(file) = crate::config_file()
        && let Err(error) = config::save_theme(&file, choice)
    {
        eprintln!("could not save {}: {error}", file.display());
    }
}

/// The size of the text, which only the theme holds.
pub fn font_size(cx: &App) -> FontSize {
    FontSize::new(cx.theme().font_size.into())
}

pub fn set_font_size(size: FontSize, cx: &mut App) {
    // Not `global_mut`, which leaves the code of a Reply at its old size.
    Theme::update(cx, |theme| {
        theme.font_size = px(size.pixels());
        theme.mono_font_size = px(size.mono_pixels());
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::{ThemeConfig, try_parse_color};
    use serde_json::Value;

    // Not `super::*`: GPUI's own `test` attribute would come with it.
    use super::{TOKEN_DARK, TOKEN_LIGHT};

    /// The component library drops a key it does not know, or a color it cannot read, in silence.
    #[test]
    fn every_color_of_the_theme_is_read() {
        every_color_is_read(TOKEN_LIGHT);
        every_color_is_read(TOKEN_DARK);
    }

    #[test]
    fn both_themes_have_the_same_keys() {
        fn keys(value: &Value, path: &str, all: &mut Vec<String>) {
            match value.as_object() {
                Some(object) => {
                    for (key, value) in object {
                        keys(value, &format!("{path}/{key}"), all);
                    }
                }
                None => all.push(path.into()),
            }
        }
        let all = |text| {
            let mut all = Vec::new();
            keys(&serde_json::from_str(text).unwrap(), "", &mut all);
            all
        };
        assert_eq!(all(TOKEN_LIGHT), all(TOKEN_DARK));
    }

    fn every_color_is_read(text: &str) {
        let file: Value = serde_json::from_str(text).unwrap();
        let config: ThemeConfig = serde_json::from_str(text).unwrap();
        let read = serde_json::to_value(config).unwrap();
        for (key, color) in file["colors"].as_object().unwrap() {
            assert_eq!(&read["colors"][key], color, "{key}");
            assert!(try_parse_color(color.as_str().unwrap()).is_ok(), "{key}");
        }
        let highlight = file["highlight"].as_object().unwrap();
        for (key, value) in highlight.iter().filter(|(key, _)| *key != "syntax") {
            assert!(!read["highlight"][key].is_null(), "{key}");
            assert!(try_parse_color(value.as_str().unwrap()).is_ok(), "{key}");
        }
        for (name, style) in highlight["syntax"].as_object().unwrap() {
            let style_read = &read["highlight"]["syntax"][name];
            for (key, value) in style.as_object().unwrap() {
                assert!(!style_read[key].is_null(), "{name}.{key}");
                // The component library reads "underline" as upright text, with no line.
                assert_ne!(value, "underline", "{name}.{key}");
                if key == "color" {
                    assert!(try_parse_color(value.as_str().unwrap()).is_ok(), "{name}");
                }
            }
        }
    }
}
