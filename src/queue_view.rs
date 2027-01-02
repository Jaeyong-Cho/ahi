//! The Queued Prompts of a Session, listed above the composer's box, each with a button to edit it
//! and one to delete it. Held ones are headed by their count and a button that sends them on.
//! A read-only Session has no box: there they can only be deleted. In a Pane the list is low, each
//! text one row, and it scrolls.

use ahi::language::tr;
use ahi::protocol::Request;
use ahi::queue::Queue;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::session_view::{SessionView, one_row};

/// `None` without any. `composing` is whether the Session has a composer to edit or send them with.
pub fn view(
    queue: &Queue,
    composing: bool,
    in_pane: bool,
    cx: &Context<SessionView>,
) -> Option<impl IntoElement + use<>> {
    let rows = queue.prompts.iter().map(|queued| {
        let prompt = queued.id;
        let button = |name, icon: IconName, label, edit| {
            Button::new((name, prompt))
                .ghost()
                .xsmall()
                .icon(icon)
                .accessibility_label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.send_request(|session| Request::Unqueue {
                        session,
                        prompt,
                        edit,
                    });
                    // The button took the focus.
                    this.focus(window, cx);
                }))
        };
        let text = &queued.prompt.text;
        let text = (!text.is_empty()).then(|| {
            let lines = if in_pane { 1 } else { 2 };
            div().line_clamp(lines).text_ellipsis().child(text.clone())
        });
        let count = queued.prompt.images.len();
        let images = (count > 0).then(|| {
            let plural = if count == 1 { "" } else { "s" };
            let words = if in_pane {
                count.to_string()
            } else {
                tr(
                    format!("{count} image{plural}"),
                    format!("이미지 {count}장"),
                )
            };
            h_flex()
                .flex_none()
                .gap_1()
                .child(Icon::new(IconName::Image).xsmall())
                .child(words)
        });
        // In a Pane each is one row.
        let what = if in_pane {
            let text = text.map(|text| text.flex_1().min_w_0());
            h_flex().gap_1().children(text).children(images)
        } else {
            v_flex().children(text).children(images)
        };
        h_flex()
            .items_start()
            .gap_1()
            .child(what.flex_1().min_w_0())
            .when(composing, |this| {
                this.child(button(
                    "edit-queued",
                    IconName::Pencil,
                    tr("Edit queued prompt", "대기 중인 프롬프트 수정"),
                    true,
                ))
            })
            .child(button(
                "delete-queued",
                IconName::X,
                tr("Delete queued prompt", "대기 중인 프롬프트 삭제"),
                false,
            ))
    });
    let count = queue.prompts.len();
    let heading = queue.held.then(|| {
        let text = tr(
            format!(
                "{count} queued prompt{} held",
                if count == 1 { "" } else { "s" }
            ),
            format!("보류된 프롬프트 {count}개"),
        );
        let label = tr("Send queued", "이어서 보내기");
        h_flex()
            .flex_shrink_0()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .text_color(cx.theme().foreground)
                    .child(one_row("queue-held", text, in_pane)),
            )
            .when(composing, |this| {
                this.child(
                    Button::new("send-queued")
                        .primary()
                        .xsmall()
                        .label(label)
                        .accessibility_label(label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_request(|session| Request::SendQueued { session });
                            // The button took the focus.
                            this.focus(window, cx);
                        })),
                )
            })
    });
    (!queue.prompts.is_empty()).then(|| {
        let mut list = v_flex()
            .map(|this| {
                if in_pane {
                    // A low Pane keeps one row of it, the heading of a held one.
                    this.min_h(px(22.)).overflow_hidden().mx_2().mb_0p5().px_1()
                } else {
                    this.mx_4().mb_2().px_2().py_1()
                }
            })
            .gap_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .children(heading)
            // The heading stays while the list scrolls.
            .child(
                v_flex()
                    .when(in_pane, |rows| rows.min_h_0())
                    .id("queue")
                    .gap_1()
                    .max_h(if in_pane { px(52.) } else { px(160.) })
                    .overflow_y_scroll()
                    .children(rows),
            );
        // A low Pane takes its height from the list before the composer below it.
        if in_pane {
            list.style().flex_shrink = Some(1000.);
        }
        list
    })
}
