//! A permission request in the conversation: a card with a button for each choice while the Agent
//! waits, and one line once it does not.

use std::rc::Rc;

use ahi::conversation::{Choice, ChoiceKind, Outcome, Permission};
use ahi::language::tr;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::tool_call_view;

actions!(permission, [Cancel]);

/// The context of a focused card, which takes `y`, `a`, `n` and `Esc`. Elsewhere, as in the prompt
/// input, they are typed.
const CONTEXT: &str = "Permission";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Cancel, Some(CONTEXT))]);
}

/// Takes the id of the chosen choice.
pub type OnChoose = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type OnCancel = Box<dyn Fn(&Cancel, &mut Window, &mut App)>;
pub type Seen = Box<dyn Fn(&mut Window, &mut App) -> bool>;

#[derive(IntoElement)]
pub struct PermissionView {
    pub permission: Permission,
    /// Set in a Pane, which may be low: less space between its parts.
    pub compact: bool,
    /// The focus of the card that the keys answer: the oldest one that waits.
    pub focus: Option<FocusHandle>,
    pub on_choose: OnChoose,
    /// Asked before a key answers. `false` while the user cannot see the request.
    pub seen: Seen,
    /// Called for `Esc` on a focused card.
    pub on_cancel: OnCancel,
}

impl RenderOnce for PermissionView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            permission,
            compact,
            focus,
            on_choose,
            seen,
            on_cancel,
        } = self;
        let id = SharedString::from(format!("permission-{}", permission.id));
        if let Some(outcome) = &permission.outcome {
            return div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "{}: {}",
                    closed(&permission, outcome),
                    permission.title
                ))
                .into_any_element();
        }

        let focused = focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        let hint = focus.as_ref().map(|_| {
            if focused {
                tr(
                    "y: allow once, a: always allow, n: reject",
                    "y: 한 번 허용, a: 항상 허용, n: 거절",
                )
            } else {
                tr(
                    "Click here, or press Tab in an empty prompt, to answer with y, a or n",
                    "y, a, n으로 답하려면 여기를 누르거나 빈 입력창에서 Tab을 누르세요",
                )
            }
        });
        let keys = [
            (ChoiceKind::AllowOnce, "y"),
            (ChoiceKind::AllowAlways, "a"),
            (ChoiceKind::RejectOnce, "n"),
        ];
        let buttons = permission
            .choices
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                // Only the choice that the key answers is marked with it.
                let key = keys.iter().find(|(kind, _)| {
                    focus.is_some() && permission.choice(*kind).is_some_and(|c| c.id == choice.id)
                });
                button(&id, index, choice, key.map(|(_, key)| *key), &on_choose)
            });
        let answer = |kind: ChoiceKind| {
            let choice = permission.choice(kind).map(|choice| choice.id.clone());
            let on_choose = on_choose.clone();
            move |window: &mut Window, cx: &mut App| {
                if let Some(choice) = &choice {
                    on_choose(choice, window, cx);
                }
            }
        };
        let once = answer(ChoiceKind::AllowOnce);
        let always = answer(ChoiceKind::AllowAlways);
        // "Reject always" stands in where the Agent offers no other way to reject.
        let reject = answer(match permission.choice(ChoiceKind::RejectOnce) {
            Some(_) => ChoiceKind::RejectOnce,
            None => ChoiceKind::RejectAlways,
        });

        v_flex()
            .id(id.clone())
            .px_3()
            .map(|this| {
                if compact {
                    this.py_1().gap_1()
                } else {
                    this.py_2().gap_2()
                }
            })
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(if focused {
                cx.theme().warning
            } else {
                cx.theme().border
            })
            .when_some(focus.as_ref(), |this, focus| {
                this.track_focus(focus)
                    .key_context(CONTEXT)
                    // Not key bindings, whose actions do not tell a held key from a pressed one.
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        let answer = match event.keystroke.key.as_str() {
                            _ if event.keystroke.modifiers.modified() => return,
                            "y" => &once,
                            "a" => &always,
                            "n" => &reject,
                            _ => return,
                        };
                        cx.stop_propagation();
                        // A held key would answer each card that takes over.
                        if !event.is_held && seen(window, cx) {
                            answer(window, cx);
                        }
                    })
                    .on_action(on_cancel)
            })
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(tr("Permission needed", "권한 요청")),
            )
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(permission.title.clone()),
            )
            .children(
                permission
                    .content
                    .iter()
                    .enumerate()
                    .map(|(index, content)| tool_call_view::body(&id, index, content.clone(), cx)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .map(|row| if compact { row.gap_1() } else { row.gap_2() })
                    .children(buttons),
            )
            .children(hint.map(|hint| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(hint)
            }))
            .into_any_element()
    }
}

fn button(
    id: &SharedString,
    index: usize,
    choice: &Choice,
    key: Option<&str>,
    on_choose: &OnChoose,
) -> Button {
    let label = match key {
        Some(key) => format!("{} ({key})", choice.name),
        None => choice.name.clone(),
    };
    let (chosen, on_choose) = (choice.id.clone(), on_choose.clone());
    let button = Button::new(SharedString::from(format!("{id}-choice-{index}")))
        .small()
        .label(label)
        .on_click(move |_, window, cx| on_choose(&chosen, window, cx));
    match choice.kind {
        ChoiceKind::AllowOnce => button.primary(),
        _ => button,
    }
}

/// How a card that the Agent no longer waits on ended.
fn closed(permission: &Permission, outcome: &Outcome) -> &'static str {
    let chosen = match outcome {
        Outcome::Chosen(id) => permission.choices.iter().find(|choice| &choice.id == id),
        Outcome::Cancelled => None,
    };
    match chosen.map(|choice| choice.kind) {
        Some(ChoiceKind::AllowOnce) => tr("Allowed once", "한 번 허용함"),
        Some(ChoiceKind::AllowAlways) => tr("Always allowed", "항상 허용함"),
        Some(ChoiceKind::RejectOnce | ChoiceKind::RejectAlways) => tr("Rejected", "거절함"),
        None => tr("Permission request cancelled", "권한 요청이 취소됨"),
    }
}
