//! The model picker: above the status line, where the model and its settings are picked together
//! and applied at once.

use std::cell::Cell;

use ahi::connection::Setting;
use ahi::conversation::Conversation;
use ahi::language::tr;
use ahi::picks::Picks;
use ahi::protocol::Request;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, ThemeStyled as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::session_view::SessionView;

actions!(
    model_picker,
    [
        ModelUp,
        ModelDown,
        ValuePrevious,
        ValueNext,
        RowNext,
        RowPrevious,
        Apply
    ]
);

/// Deeper than those of the popover and the window, so that it has `enter` and `tab`.
const CONTEXT: &str = "ModelPicker";

pub fn init(cx: &mut App) {
    let on = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", ModelUp, on),
        KeyBinding::new("k", ModelUp, on),
        KeyBinding::new("down", ModelDown, on),
        KeyBinding::new("j", ModelDown, on),
        KeyBinding::new("left", ValuePrevious, on),
        KeyBinding::new("h", ValuePrevious, on),
        KeyBinding::new("right", ValueNext, on),
        KeyBinding::new("l", ValueNext, on),
        KeyBinding::new("tab", RowNext, on),
        KeyBinding::new("shift-tab", RowPrevious, on),
        KeyBinding::new("enter", Apply, on),
    ]);
}

/// What the user has picked and not applied, and how it shows.
#[derive(Default)]
pub struct Picker {
    pub picks: Picks,
    /// Of the models.
    scroll: ScrollHandle,
    /// Whether the current model was scrolled into view, once the Agent offered the models.
    shown: Cell<bool>,
    /// The title of a setting and what was typed for it that no choice of it has.
    pub unmatched: Option<(String, String)>,
}

impl Picker {
    /// Open with the setting of the id `row` highlighted.
    pub fn at(row: Option<String>) -> Self {
        Self {
            picks: Picks::at(row),
            ..Self::default()
        }
    }

    fn step_model(&mut self, settings: &[Setting], by: isize) {
        if let Some(to) = self.picks.step_model(settings, by) {
            self.scroll.scroll_to_item(to);
        }
    }
}

pub fn view(
    picker: &Picker,
    c: &Conversation,
    focus: &FocusHandle,
    window: &Window,
    cx: &Context<SessionView>,
) -> impl IntoElement {
    let row = picker.picks.row(&c.settings).map(|s| s.id.clone());
    let mut panel = v_flex()
        .id("model-picker")
        .track_focus(focus)
        .key_context(CONTEXT)
        .on_action(cx.listener(|this, _: &ModelUp, _, cx| {
            this.edit_picker(cx, |p, settings| p.step_model(settings, -1))
        }))
        .on_action(cx.listener(|this, _: &ModelDown, _, cx| {
            this.edit_picker(cx, |p, settings| p.step_model(settings, 1))
        }))
        .on_action(cx.listener(|this, _: &ValuePrevious, _, cx| {
            this.edit_picker(cx, |p, settings| p.picks.step_value(settings, -1))
        }))
        .on_action(cx.listener(|this, _: &ValueNext, _, cx| {
            this.edit_picker(cx, |p, settings| p.picks.step_value(settings, 1))
        }))
        .on_action(cx.listener(|this, _: &RowNext, _, cx| {
            this.edit_picker(cx, |p, settings| p.picks.step_row(settings, 1))
        }))
        .on_action(cx.listener(|this, _: &RowPrevious, _, cx| {
            this.edit_picker(cx, |p, settings| p.picks.step_row(settings, -1))
        }))
        .on_action(cx.listener(|this, _: &Apply, window, cx| this.apply_picker(window, cx)))
        // Its own surface, so that a click anywhere on it keeps the keys here.
        .popover_style(cx)
        .p_3()
        .w(px(360.))
        // In a low window the models give way first, and then the whole panel scrolls.
        .max_h(window.viewport_size().height - px(16.))
        .overflow_y_scroll()
        .gap_2()
        .text_xs();
    if let Some((setting, value)) = &picker.unmatched {
        panel = panel.child(div().text_color(cx.theme().warning).child(tr(
            format!("{setting}: no value matches “{value}”."),
            format!("{setting}: “{value}”에 맞는 값이 없습니다."),
        )));
    }
    if c.settings.is_empty() {
        panel = panel.child(tr(
            "No model settings available.",
            "사용 가능한 모델 설정이 없습니다.",
        ));
    }
    if !picker.shown.get()
        && let Some(model) = c.settings.iter().find(|s| s.model)
    {
        picker.shown.set(true);
        let value = picker.picks.value(model);
        if let Some(at) = model.choices.iter().position(|(v, _)| v == value) {
            picker.scroll.scroll_to_item(at);
        }
    }
    // The model first, as a list.
    let mut settings: Vec<&Setting> = c.settings.iter().collect();
    settings.sort_by_key(|s| !s.model);
    for (index, setting) in settings.into_iter().enumerate() {
        let picked = picker.picks.value(setting);
        let choices = setting
            .choices
            .iter()
            .enumerate()
            .map(|(i, (value, name))| {
                let (id, value, model) = (setting.id.clone(), value.clone(), setting.model);
                let chosen = value == picked;
                let mark = if chosen { "✓ " } else { "" };
                Button::new((SharedString::from(format!("setting-{index}")), i))
                    .ghost()
                    .xsmall()
                    .selected(chosen)
                    .accessibility_label(name.clone())
                    .child(
                        h_flex()
                            .when(setting.model, |this| this.w_full())
                            .child(format!("{mark}{name}")),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_picker(cx, |p, _| p.picks.pick(&id, value.clone(), model));
                        // The button took the focus.
                        this.focus_picker(window, cx);
                    }))
            });
        let choices = if setting.model {
            v_flex()
                .id("models")
                .min_h(px(72.))
                .max_h(px(240.))
                .overflow_y_scroll()
                .track_scroll(&picker.scroll)
                .children(choices)
                .into_any_element()
        } else {
            h_flex()
                .flex_wrap()
                .gap_1()
                .children(choices)
                .into_any_element()
        };
        panel = panel.child(
            v_flex()
                .map(|this| {
                    if setting.model {
                        this.min_h(px(96.))
                    } else {
                        this.flex_shrink_0()
                    }
                })
                .px_1()
                .rounded(cx.theme().radius)
                // On every row, so that the highlight moves nothing.
                .border_1()
                .border_color(if Some(&setting.id) == row.as_ref() {
                    cx.theme().ring
                } else {
                    cx.theme().transparent
                })
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(setting.title()),
                )
                .child(choices),
        );
    }
    let actions = h_flex()
        .flex_shrink_0()
        .gap_1()
        .child(
            Button::new("apply-model-settings")
                .primary()
                .xsmall()
                .label(tr("Apply", "적용"))
                .disabled(c.settings.is_empty())
                .on_click(cx.listener(|this, _, window, cx| this.apply_picker(window, cx))),
        )
        .child(
            Button::new("clear-agent-defaults")
                .ghost()
                .xsmall()
                .label(tr(
                    "Clear Agent Model Defaults",
                    "Agent Model Defaults 해제",
                ))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_request(|session| Request::ClearAgentDefaults { session });
                    this.focus_picker(window, cx);
                })),
        );
    panel
        .child(actions)
        .child(div().text_color(cx.theme().muted_foreground).child(tr(
            "↑↓ model · ←→ value · Tab setting · Enter apply · Esc close",
            "↑↓ 모델 · ←→ 값 · Tab 설정 · Enter 적용 · Esc 닫기",
        )))
}
