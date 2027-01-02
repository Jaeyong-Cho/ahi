//! The Layers of a Reply on screen: a placeholder while they are written, then a band for each of
//! `ahi::block::layers` from the top down, or the source with a warning.

use ahi::block::Block;
use ahi::block::layers::{self, Layer, Layers};
use ahi::language::tr;
use gpui_kit::component::{
    ActiveTheme as _, h_flex,
    text::{MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diagram_view::{frame, placeholder, unreadable};

/// Has Markdown show its layers fences as Layers. An unclosed one is a placeholder until its Reply
/// has `ended`.
pub fn extend(markdown: MarkdownExtensions, ended: bool) -> MarkdownExtensions {
    markdown.plugin(Plugin { ended })
}

struct Plugin {
    ended: bool,
}

enum Data {
    Placeholder,
    Layers {
        source: SharedString,
        read: Result<Layers, String>,
    },
}

const NAME: &str = "layers";

impl MarkdownPlugin for Plugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        NAME
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Code(code) = node else {
            return None;
        };
        let fence = cx.node_source(node)?;
        let Block::Layers { source, closed } =
            Block::from_fence(code.lang.as_deref(), &code.value, fence)?
        else {
            return None;
        };
        let data = if closed || self.ended {
            Data::Layers {
                read: layers::parse(&source),
                source: source.clone().into(),
            }
        } else {
            Data::Placeholder
        };
        Some(
            MarkdownNode::new(NAME, data)
                .text(source)
                .markdown(fence.to_string()),
        )
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let frame = frame(cx);
        match node.data::<Data>() {
            Some(Data::Layers { source, read }) => match read {
                Ok(Layers { layers }) => frame.children(layers.iter().map(|layer| band(layer, cx))),
                Err(why) => {
                    let title = tr(
                        "These layers cannot be read",
                        "이 Layers는 읽을 수 없습니다",
                    );
                    unreadable(frame, title, why, source, cx)
                }
            },
            _ => placeholder(frame, tr("Writing layers…", "Layers 작성 중…"), cx),
        }
    }
}

/// A layer, as wide as the others, with its items in as many lines as they take.
fn band(layer: &Layer, cx: &App) -> Div {
    let theme = cx.theme();
    let items = layer.items.iter().map(|item| {
        div()
            .min_w_0()
            .max_w_full()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .when(item.focus, |this| {
                this.border_color(theme.primary)
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
            })
            .child(item.label.clone())
    });
    v_flex()
        .w_full()
        .p_2()
        .gap_2()
        .rounded(theme.radius)
        .bg(theme.muted)
        .child(
            v_flex()
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .child(layer.label.clone()),
                )
                .children(layer.note.clone().map(|note| {
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(note)
                })),
        )
        .child(h_flex().w_full().flex_wrap().gap_2().children(items))
}
