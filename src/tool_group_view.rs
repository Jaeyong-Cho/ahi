//! A Tool Group in the conversation: one line, which a click opens to its tool calls and the
//! Thoughts between them.

use ahi::tool_group::Summary;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::tool_call_view::OnToggle;

#[derive(IntoElement)]
pub struct ToolGroupView {
    /// The id of its first tool call.
    pub id: String,
    pub summary: Summary,
    /// The views of what it holds. `None` while it is folded.
    pub items: Option<Vec<AnyElement>>,
    /// Called on a click.
    pub on_toggle: OnToggle,
}

impl RenderOnce for ToolGroupView {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            summary,
            items,
            on_toggle,
        } = self;
        let open = items.is_some();
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;

        v_flex()
            .gap_1()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        svg()
                            .path(IconName::Layers.path())
                            .size_4()
                            .flex_none()
                            .text_color(muted),
                    )
                    .child(
                        div().min_w_0().overflow_hidden().child(
                            Button::new(SharedString::from(format!("group-{id}")))
                                .ghost()
                                .small()
                                .icon(if open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .label(summary.counts)
                                .on_click(move |_, window, cx| on_toggle(&!open, window, cx)),
                        ),
                    )
                    .when_some(summary.failed, |this, text| {
                        this.child(div().flex_none().text_color(danger).child(text))
                    })
                    .when_some(summary.stopped, |this, text| {
                        this.child(div().flex_none().text_color(muted).child(text))
                    })
                    .when_some(summary.running, |this, title| {
                        this.child(
                            div()
                                .flex_1()
                                .min_w(px(120.))
                                .truncate()
                                .text_color(muted)
                                .child(title),
                        )
                    }),
            )
            .when_some(items, |this, items| {
                this.child(v_flex().pl_6().gap_4().children(items))
            })
    }
}
