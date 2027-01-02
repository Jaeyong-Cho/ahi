//! The Token Light colors: <https://github.com/ThorstenRhau/token>.

use std::rc::Rc;

use ahi::font_size::FontSize;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode};
use gpui_kit::{App, px};

const TOKEN_LIGHT: &str = include_str!("token-light.json");

pub fn init(cx: &mut App) {
    let config: ThemeConfig =
        serde_json::from_str(TOKEN_LIGHT).expect("token-light.json is a theme");
    Theme::global_mut(cx).light_theme = Rc::new(config);
    Theme::change(ThemeMode::Light, None, cx);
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
    use super::TOKEN_LIGHT;

    /// The component library drops a key it does not know, or a color it cannot read, in silence.
    #[test]
    fn every_color_of_the_theme_is_read() {
        let file: Value = serde_json::from_str(TOKEN_LIGHT).unwrap();
        let config: ThemeConfig = serde_json::from_str(TOKEN_LIGHT).unwrap();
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
