//! The Mockups of a Reply on screen: a placeholder while one is written, then the nodes of
//! `ahi::block::mockup` with the components of ahi, or the source with a warning. Only its trees
//! can be used: the other controls are their looks alone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ahi::block::Block;
use ahi::block::mockup::{self, Button as Look, Item, Mockup, Node, Tone};
use ahi::language::tr;
use gpui_kit::assets::{AllAssets, IconName};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    radio::Radio,
    switch::Switch,
    tab::Tab,
    text::{MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diagram_view::{frame, placeholder, unreadable};

/// Which tree item: the item of the conversation, the offset of the Mockup in its Markdown, and
/// the path of the node down to it.
type Key = (usize, usize, Vec<usize>);

/// A text of more characters than this is long: in a row, it wraps to make room for the rest.
const SHORT: usize = 24;

/// What draws the Mockups of a Session.
#[derive(Clone, Default)]
pub struct Mockups {
    /// Whether each tree item that the user clicked is open. Only the window remembers it.
    chosen: Arc<Mutex<HashMap<Key, bool>>>,
    toggled: Arc<AtomicBool>,
}

impl Mockups {
    /// Has Markdown, that of the item `index` of the conversation, show its mockup fences as
    /// Mockups. An unclosed one is a placeholder until its Reply has `ended`.
    pub fn extend(
        &self,
        markdown: MarkdownExtensions,
        index: usize,
        ended: bool,
    ) -> MarkdownExtensions {
        markdown.plugin(Plugin {
            mockups: self.clone(),
            index,
            ended,
        })
    }

    /// Whether the user folded or unfolded a tree item since this was last asked.
    pub fn take_toggled(&self) -> bool {
        self.toggled.swap(false, Ordering::Relaxed)
    }
}

struct Plugin {
    mockups: Mockups,
    index: usize,
    ended: bool,
}

enum Data {
    Placeholder,
    Mockup {
        source: SharedString,
        read: Result<Mockup, String>,
        offset: usize,
    },
}

const NAME: &str = "mockup";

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
        let Block::Mockup { source, closed } =
            Block::from_fence(code.lang.as_deref(), &code.value, fence)?
        else {
            return None;
        };
        let data = if closed || self.ended {
            Data::Mockup {
                read: mockup::parse(&source),
                source: source.clone().into(),
                offset: cx.offset() + code.position.as_ref()?.start.offset,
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
            Some(Data::Mockup {
                source,
                read,
                offset,
            }) => match read {
                Ok(Mockup(root)) => {
                    let drawn = Drawn {
                        mockups: &self.mockups,
                        index: self.index,
                        offset: *offset,
                        cx,
                    };
                    frame.child(drawn.whole(root))
                }
                Err(why) => {
                    let title = tr("This mockup cannot be read", "이 Mockup은 읽을 수 없습니다");
                    unreadable(frame, title, why, source, cx)
                }
            },
            _ => placeholder(frame, tr("Drawing a mockup…", "Mockup 작성 중…"), cx),
        }
    }
}

/// One Mockup as it is drawn.
struct Drawn<'a> {
    mockups: &'a Mockups,
    index: usize,
    offset: usize,
    cx: &'a App,
}

impl Drawn<'_> {
    /// `root` at the width of the conversation, or at its own when that is wider, which scrolls
    /// sideways.
    fn whole(&self, root: &Node) -> impl IntoElement {
        let width = match root {
            Node::Row { width, .. }
            | Node::Col { width, .. }
            | Node::Box { width, .. }
            | Node::Window { width, .. } => *width,
            _ => None,
        };
        let mut scroll = div()
            .id(SharedString::from(self.id(&[])))
            .flex()
            .w_full()
            .overflow_x_scroll();
        // A wheel that goes up or down keeps scrolling the conversation.
        scroll.style().restrict_scroll_to_axis = Some(true);
        scroll.child(
            v_flex()
                .flex_1()
                .when_some(width, |this, width| this.min_w(px(width)))
                .when(width.is_none() && wraps(root), |this| this.min_w_0())
                .child(self.node(root, &mut Vec::new(), false)),
        )
    }

    /// An element id of the node at `path`.
    fn id(&self, path: &[usize]) -> String {
        format!("mockup-{}-{}-{path:?}", self.index, self.offset)
    }

    /// `node`, which is at `path`, in a row or else in a column.
    fn node(&self, node: &Node, path: &mut Vec<usize>, in_row: bool) -> AnyElement {
        let theme = self.cx.theme();
        match node {
            Node::Row { width, children } => {
                // Areas beside each other are as tall as the tallest, and leaves are centered.
                let areas = children.iter().any(is_area);
                let row = div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .when(!areas, |this| this.items_center());
                sized(row, *width, in_row, wraps(node))
                    .children(self.children(children, path, true))
                    .into_any_element()
            }
            Node::Col { width, children } => sized(v_flex().gap_2(), *width, in_row, wraps(node))
                .children(self.children(children, path, false))
                .into_any_element(),
            Node::Box { width, children } => sized(v_flex().gap_2(), *width, in_row, wraps(node))
                .p_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .children(self.children(children, path, false))
                .into_any_element(),
            Node::Unknown(children) => sized(v_flex().gap_2(), None, in_row, wraps(node))
                .children(self.children(children, path, false))
                .into_any_element(),
            Node::Tree(items) => sized(v_flex(), None, in_row, false)
                .children(self.items(items, path))
                .into_any_element(),
            Node::Window {
                title,
                width,
                children,
            } => sized(v_flex(), *width, in_row, wraps(node))
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.clone()),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .children(self.children(children, path, false)),
                )
                .into_any_element(),
            Node::Tabs { tabs, selected } => {
                let bar = h_flex()
                    .flex_wrap()
                    .gap_4()
                    .border_b_1()
                    .border_color(theme.border)
                    .children(tabs.iter().enumerate().map(|(index, tab)| {
                        let look = Tab::new()
                            .label(tab.label.clone())
                            .underline()
                            .selected(index == *selected);
                        // Tabs of one id would share their state.
                        div()
                            .id(SharedString::from(format!("{}-{index}", self.id(path))))
                            .child(inert(look))
                    }));
                path.push(*selected);
                let shown = tabs.get(*selected).map(|tab| {
                    self.children(&tab.children, path, false)
                        .collect::<Vec<_>>()
                });
                path.pop();
                sized(v_flex().gap_2(), None, in_row, wraps(node))
                    .child(bar)
                    .children(shown.into_iter().flatten())
                    .into_any_element()
            }
            Node::Input {
                label,
                value,
                placeholder,
            } => {
                let text = match value.is_empty() {
                    true => div()
                        .text_color(theme.muted_foreground)
                        .child(placeholder.clone()),
                    false => div().child(value.clone()),
                };
                self.field(label, text, None, in_row)
            }
            Node::Select { label, value } => {
                let chevron = Icon::new(IconName::ChevronDown).text_color(theme.muted_foreground);
                self.field(label, div().child(value.clone()), Some(chevron), in_row)
            }
            Node::Checkbox { label, checked } => {
                let look = Checkbox::new(SharedString::from(self.id(path)))
                    .label(label.clone())
                    .checked(*checked)
                    .tab_stop(false);
                worded(inert(look), label, in_row)
            }
            Node::Radio { label, checked } => {
                let look = Radio::new(SharedString::from(self.id(path)))
                    .label(label.clone())
                    .checked(*checked)
                    .tab_stop(false);
                worded(inert(look), label, in_row)
            }
            Node::Switch { label, checked } => {
                let look = Switch::new(SharedString::from(self.id(path)))
                    .label(label.clone())
                    .checked(*checked)
                    .tab_stop(false);
                worded(inert(look), label, in_row)
            }
            Node::Separator => div()
                .flex_none()
                .bg(theme.border)
                .map(|this| match in_row {
                    true => this.w(px(1.)).self_stretch(),
                    false => this.h(px(1.)).w_full(),
                })
                .into_any_element(),
            Node::Button(look) => leaf(self.button(look, self.id(path)).small()),
            Node::Text { text, tone } => {
                let look = div()
                    .when_some(self.color(*tone), |this, color| this.text_color(color))
                    .child(text.clone());
                worded(look, text, in_row)
            }
            Node::Badge { label, tone } => {
                let color = self.color(*tone);
                leaf(
                    div()
                        .px_2()
                        .rounded_full()
                        .border_1()
                        .border_color(color.unwrap_or(theme.border))
                        .text_xs()
                        .when_some(color, |this, color| this.text_color(color))
                        .child(label.clone()),
                )
            }
            Node::Icon { name, tone } => leaf(div().children(icon(name).map(|path| {
                let color = self.color(*tone).unwrap_or(theme.foreground);
                svg().path(path).size_4().flex_none().text_color(color)
            }))),
        }
    }

    fn children<'a>(
        &'a self,
        children: &'a [Node],
        path: &'a mut Vec<usize>,
        in_row: bool,
    ) -> impl Iterator<Item = AnyElement> + 'a {
        children.iter().enumerate().map(move |(index, child)| {
            path.push(index);
            let element = self.node(child, path, in_row);
            path.pop();
            element
        })
    }

    /// The tree items at `path`, each with those under it while it is open.
    fn items(&self, items: &[Item], path: &mut Vec<usize>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        for (index, item) in items.iter().enumerate() {
            path.push(index);
            let key = (self.index, self.offset, path.clone());
            let open = self
                .mockups
                .chosen
                .lock()
                .unwrap_or_else(|lock| lock.into_inner())
                .get(&key)
                .copied()
                .unwrap_or(item.open);
            rows.push(self.item(item, open, key));
            if open && !item.children.is_empty() {
                rows.push(
                    v_flex()
                        .pl_5()
                        .children(self.items(&item.children, path))
                        .into_any_element(),
                );
            }
            path.pop();
        }
        rows
    }

    /// The line of one tree item. A click on it folds or unfolds what is under it.
    fn item(&self, item: &Item, open: bool, key: Key) -> AnyElement {
        let theme = self.cx.theme();
        let id = self.id(&key.2);
        let color = self.color(item.tone);
        let icon = item.icon.as_deref().and_then(icon);
        // The tone colors what tells of the state, and the label only when there is nothing else.
        let plain = icon.is_none() && item.status.is_none();
        let name = h_flex()
            .gap_2()
            .whitespace_nowrap()
            .children(icon.map(|path| {
                svg()
                    .path(path)
                    .size_4()
                    .flex_none()
                    .text_color(color.unwrap_or(theme.muted_foreground))
            }))
            .child(
                div()
                    .when_some(color.filter(|_| plain), |this, color| {
                        this.text_color(color)
                    })
                    .child(item.label.clone()),
            )
            .children(item.status.clone().map(|status| {
                div()
                    .text_xs()
                    .text_color(color.unwrap_or(theme.muted_foreground))
                    .child(status)
            }));
        let name = if item.children.is_empty() {
            // As wide as the chevron of those that fold.
            h_flex()
                .h_6()
                .px_2()
                .gap_1()
                // The size of the label of a small button.
                .text_sm()
                .child(div().size_3().flex_none())
                .child(name)
                .into_any_element()
        } else {
            let (chosen, toggled) = (self.mockups.chosen.clone(), self.mockups.toggled.clone());
            Button::new(SharedString::from(id.clone()))
                .ghost()
                .small()
                .icon(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .accessibility_label(item.label.clone())
                .aria_expanded(open)
                .child(name)
                .on_click(move |_, window, _| {
                    chosen
                        .lock()
                        .unwrap_or_else(|lock| lock.into_inner())
                        .insert(key.clone(), !open);
                    toggled.store(true, Ordering::Relaxed);
                    window.refresh();
                })
                .into_any_element()
        };
        h_flex()
            .gap_4()
            .justify_between()
            .child(name)
            .child(
                h_flex().gap_1().children(
                    item.actions
                        .iter()
                        .enumerate()
                        .map(|(index, look)| self.button(look, format!("{id}-{index}")).xsmall()),
                ),
            )
            .into_any_element()
    }

    /// The look of a text field or a select: a `label` over a box that holds `text`.
    fn field(&self, label: &str, text: Div, end: Option<Icon>, in_row: bool) -> AnyElement {
        let theme = self.cx.theme();
        let field = h_flex()
            .h_8()
            .px_3()
            .gap_2()
            .justify_between()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.input)
            .bg(theme.input_background())
            .text_sm()
            .child(text.min_w_0().truncate())
            .children(end);
        sized(v_flex().gap_1(), None, in_row, true)
            .when(!label.is_empty(), |this| {
                this.child(div().text_sm().child(label.to_string()))
            })
            .child(field)
            .into_any_element()
    }

    /// The look of a button: nothing happens on a click.
    fn button(&self, look: &Look, id: String) -> Button {
        let button = Button::new(SharedString::from(id));
        let button = match look.tone {
            Some(Tone::Success) => button.success().outline(),
            Some(Tone::Warning) => button.warning().outline(),
            Some(Tone::Danger) => button.danger().outline(),
            Some(Tone::Info) => button.info().outline(),
            Some(Tone::Muted) => button.ghost().text_color(self.cx.theme().muted_foreground),
            None => button.outline(),
        };
        button
            .when_some(look.icon.as_deref().and_then(icon), |this, path| {
                this.icon(Icon::default().path(path))
            })
            .when(!look.label.is_empty(), |this| {
                this.label(look.label.clone())
            })
    }

    fn color(&self, tone: Option<Tone>) -> Option<Hsla> {
        let theme = self.cx.theme();
        Some(match tone? {
            Tone::Success => theme.success,
            Tone::Warning => theme.warning,
            Tone::Danger => theme.danger,
            Tone::Info => theme.info,
            Tone::Muted => theme.muted_foreground,
        })
    }
}

/// Whether `node` holds others, and so takes the room that is left in a row.
fn is_area(node: &Node) -> bool {
    matches!(
        node,
        Node::Row { .. }
            | Node::Col { .. }
            | Node::Box { .. }
            | Node::Window { .. }
            | Node::Tabs { .. }
            | Node::Tree(_)
            | Node::Unknown(_)
    )
}

fn is_long(text: &str) -> bool {
    text.chars().count() > SHORT
}

/// Whether `node` holds a long text, in a field too, and so may be narrower than what it shows.
fn wraps(node: &Node) -> bool {
    match node {
        Node::Text { text, .. }
        | Node::Checkbox { label: text, .. }
        | Node::Radio { label: text, .. }
        | Node::Switch { label: text, .. } => is_long(text),
        Node::Input {
            label,
            value,
            placeholder,
        } => [label, value, placeholder].iter().any(|text| is_long(text)),
        Node::Select { label, value } => is_long(label) || is_long(value),
        Node::Window {
            title, children, ..
        } => is_long(title) || children.iter().any(wraps),
        Node::Tabs { tabs, selected } => tabs
            .get(*selected)
            .is_some_and(|tab| tab.children.iter().any(wraps)),
        Node::Row { children, .. }
        | Node::Col { children, .. }
        | Node::Box { children, .. }
        | Node::Unknown(children) => children.iter().any(wraps),
        _ => false,
    }
}

/// An area of the `width` it asks for, or else of its share of a row. A share that `wraps` has a
/// floor, so that a long text beside it does not squeeze it away.
fn sized(area: Div, width: Option<f32>, in_row: bool, wraps: bool) -> Div {
    match width {
        Some(width) => area.w(px(width)).flex_none(),
        None => area.when(in_row, |this| {
            this.flex_1().when(wraps, |this| this.min_w(px(120.)))
        }),
    }
}

/// A `look` with the words `text`. Alone in its line of a column it can always wrap. A short one
/// beside others keeps its width.
fn worded(look: impl IntoElement, text: &str, in_row: bool) -> AnyElement {
    let shrinks = !in_row || is_long(text);
    h_flex()
        .when(in_row, |this| match shrinks {
            true => this.min_w_0(),
            false => this.flex_none(),
        })
        .child(div().when(shrinks, |this| this.min_w_0()).child(look))
        .into_any_element()
}

/// A control that the mouse cannot reach, so that it neither changes nor takes the focus. The
/// wheel goes through it.
fn inert(look: impl IntoElement) -> Div {
    div()
        .relative()
        .child(look)
        .child(div().absolute().inset_0().block_mouse_except_scroll())
}

/// A node that is as wide as what it shows, in a column too.
fn leaf(element: impl IntoElement) -> AnyElement {
    h_flex().child(element).into_any_element()
}

/// The path of the Lucide icon `name`, when there is one.
fn icon(name: &str) -> Option<SharedString> {
    let path = format!("icons/{name}.svg");
    matches!(AllAssets.load(&path), Ok(Some(_))).then(|| path.into())
}
