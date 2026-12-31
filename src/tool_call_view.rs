//! A tool call in the conversation: one line, which a click opens to what the tool reported.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    text::{MarkdownExtensions, TextView},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hai::conversation::{ToolCall, ToolContent, ToolKind, ToolStatus};
use hai::diff::{self, DiffLine};
use hai::language::tr;

#[derive(IntoElement)]
pub struct ToolCallView {
    pub call: ToolCall,
    /// Set on a click, so that the conversation does not scroll with what opens.
    pub toggled: Rc<Cell<bool>>,
}

impl RenderOnce for ToolCallView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { call, toggled } = self;
        let id = SharedString::from(format!("tool-{}", call.id));
        // What the user chose, once they clicked. Until then the call decides, as it changes.
        let chosen = window.use_keyed_state(id.clone(), cx, |_, _| None::<bool>);
        let (label, whole) = call.heading();
        let whole = whole.map(str::to_owned);
        let opens = whole.is_some() || !call.content.is_empty();
        let open = opens && chosen.read(cx).unwrap_or_else(|| call.expands_by_default());

        let title = if opens {
            Button::new(id.clone())
                .ghost()
                .small()
                .icon(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .label(label)
                .on_click(move |_, _, cx| {
                    toggled.set(true);
                    chosen.update(cx, |chosen, cx| {
                        *chosen = Some(!open);
                        cx.notify();
                    });
                })
                .into_any_element()
        } else {
            div().px_2().child(label).into_any_element()
        };
        let status = match call.status {
            ToolStatus::Pending | ToolStatus::InProgress => {
                Some((tr("Running", "실행 중"), cx.theme().muted_foreground))
            }
            ToolStatus::Failed => Some((tr("Failed", "실패"), cx.theme().danger)),
            ToolStatus::Completed => None,
        };

        v_flex()
            .gap_1()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        svg()
                            .path(icon(call.kind).path())
                            .size_4()
                            .flex_none()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().min_w_0().overflow_hidden().child(title))
                    .when_some(status, |this, (text, color)| {
                        this.child(div().flex_none().text_color(color).child(text))
                    }),
            )
            .when(open, |this| {
                this.children(whole.map(|title| {
                    frame(cx)
                        .px_3()
                        .py_2()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(title)
                }))
                .children(
                    call.content
                        .into_iter()
                        .enumerate()
                        .map(|(index, content)| body(&id, index, content, cx)),
                )
            })
    }
}

fn icon(kind: ToolKind) -> IconName {
    match kind {
        ToolKind::Read => IconName::FileText,
        ToolKind::Edit => IconName::Pencil,
        ToolKind::Delete => IconName::Trash,
        ToolKind::Move => IconName::ArrowRight,
        ToolKind::Search => IconName::Search,
        ToolKind::Execute => IconName::SquareTerminal,
        ToolKind::Think => IconName::Brain,
        ToolKind::Fetch => IconName::Globe,
        ToolKind::Other => IconName::Wrench,
    }
}

fn frame(cx: &App) -> Div {
    v_flex()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius)
        .overflow_hidden()
}

fn body(id: &SharedString, index: usize, content: ToolContent, cx: &App) -> AnyElement {
    let frame = frame(cx);
    match content {
        ToolContent::Text(text) => frame
            .px_3()
            .py_2()
            .child(
                TextView::markdown(SharedString::from(format!("{id}-{index}")), text)
                    .markdown_extensions(MarkdownExtensions::default().raw_html(false)),
            )
            .into_any_element(),
        ToolContent::Diff { path, old, new } => frame
            .child(
                div()
                    .px_3()
                    .py_1()
                    .bg(cx.theme().muted)
                    .child(path.display().to_string()),
            )
            .children(
                diff::lines(old.as_deref(), &new)
                    .into_iter()
                    .map(|line| diff_line(line, cx)),
            )
            .into_any_element(),
        ToolContent::Terminal(_) => frame
            .px_3()
            .py_2()
            .text_color(cx.theme().muted_foreground)
            .child(tr(
                "The output is in a terminal, which hai does not show.",
                "출력이 터미널에 있어 hai에서는 보이지 않습니다.",
            ))
            .into_any_element(),
    }
}

fn diff_line(line: DiffLine, cx: &App) -> Div {
    let (sign, text, color) = match line {
        DiffLine::Kept(text) => (" ", text, None),
        DiffLine::Removed(text) => ("-", text, Some(cx.theme().danger)),
        DiffLine::Added(text) => ("+", text, Some(cx.theme().success)),
        DiffLine::Gap => ("⋯", String::new(), None),
    };
    h_flex()
        .items_start()
        .gap_2()
        .px_3()
        .font_family(cx.theme().mono_font_family.clone())
        .when_some(color, |this, color| this.bg(color.opacity(0.15)))
        .child(div().flex_none().w_3().child(sign))
        .child(div().flex_1().min_w_0().child(text))
}
