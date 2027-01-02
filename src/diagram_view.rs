//! The diagrams of a Reply on screen: a placeholder while one is written, then the Scene of
//! `ahi::block` painted, or the source with a warning. Mockups share the frame of these.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ahi::block::Block;
use ahi::block::diagram::{self, Align, Color, Command, Mark, Measure, Scene};
use ahi::language::tr;
use gpui_kit::component::{
    ActiveTheme as _,
    text::{MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast},
    v_flex,
};
use gpui_kit::*;

/// A Scene, or why there is none.
type Drawn = Result<Arc<Scene>, String>;

/// What draws the diagrams of a Session.
#[derive(Clone)]
pub struct Diagrams {
    measure: Measure,
    /// By source, so that each diagram is laid out once while its Reply grows.
    drawn: Arc<Mutex<HashMap<String, Drawn>>>,
}

impl Diagrams {
    pub fn new(cx: &App) -> Self {
        // The layout measures with what paints the labels. It runs off the main thread.
        let system = Mutex::new(WindowTextSystem::new(cx.text_system().clone()));
        let family = cx.theme().font_family.clone();
        Self {
            measure: Arc::new(move |text, size, bold| {
                let mut font = font(family.clone());
                if bold {
                    font.weight = FontWeight::BOLD;
                }
                // The text system takes one line.
                let text: SharedString = text.replace('\n', " ").into();
                let run = run(text.len(), font, black());
                let system = system.lock().unwrap_or_else(|lock| lock.into_inner());
                f64::from(f32::from(
                    system
                        .layout_line(text, px(size as f32), &[run], None)
                        .width,
                ))
            }),
            drawn: Arc::default(),
        }
    }

    /// Has Markdown show its mermaid fences as diagrams. An unclosed one is a placeholder until
    /// its Reply has `ended`.
    pub fn extend(&self, markdown: MarkdownExtensions, ended: bool) -> MarkdownExtensions {
        markdown
            .plugin(Plugin {
                diagrams: self.clone(),
                ended,
            })
            .parser_revision(u64::from(ended))
    }

    fn draw(&self, source: &str) -> Drawn {
        let mut drawn = self.drawn.lock().unwrap_or_else(|lock| lock.into_inner());
        drawn
            .entry(source.to_string())
            .or_insert_with(|| diagram::build(source, self.measure.clone()).map(Arc::new))
            .clone()
    }
}

struct Plugin {
    diagrams: Diagrams,
    ended: bool,
}

enum Data {
    Placeholder,
    Diagram { source: SharedString, drawn: Drawn },
}

const NAME: &str = "diagram";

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
        let Block::Diagram { source, closed } =
            Block::from_fence(code.lang.as_deref(), &code.value, fence)?
        else {
            return None;
        };
        let data = if closed || self.ended {
            Data::Diagram {
                drawn: self.diagrams.draw(&source),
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
            Some(Data::Diagram { source, drawn }) => match drawn {
                Ok(scene) => frame.child(picture(source, scene.clone())),
                Err(why) => {
                    let title = tr(
                        "This diagram cannot be drawn",
                        "이 다이어그램은 그릴 수 없습니다",
                    );
                    unreadable(frame, title, why, source, cx)
                }
            },
            _ => placeholder(frame, tr("Writing a diagram…", "다이어그램 작성 중…"), cx),
        }
    }
}

/// The box around a Block.
pub fn frame(cx: &App) -> Div {
    v_flex()
        .w_full()
        .my_2()
        .p_3()
        .gap_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
}

/// `frame` while its Block is written.
pub fn placeholder(frame: Div, text: &'static str, cx: &App) -> Div {
    frame.text_color(cx.theme().muted_foreground).child(text)
}

/// `frame` with the source of a Block that cannot be drawn, and why.
pub fn unreadable(
    frame: Div,
    title: &'static str,
    why: &str,
    source: &SharedString,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    frame
        .border_color(theme.warning)
        .child(div().text_color(theme.warning).child(title))
        .child(
            div()
                .text_color(theme.muted_foreground)
                .text_sm()
                .child(why.to_string()),
        )
        .child(
            div()
                .font_family(theme.mono_font_family.clone())
                .text_sm()
                .child(source.clone()),
        )
}

/// The Scene at its own size, centered. Where there is less room it shrinks to fit, down to a size
/// that can still be read, and then scrolls sideways.
fn picture(source: &str, scene: Arc<Scene>) -> impl IntoElement {
    const SMALLEST: f32 = 0.7;
    let (width, height) = (scene.width as f32, scene.height as f32);
    let mut fitted = div()
        .w_full()
        // In rems, so that it grows with the text.
        .max_w(rems(width / 16.))
        .min_w(rems(width * SMALLEST / 16.))
        .mx_auto();
    fitted.style().aspect_ratio = Some(width / height);
    let mut scroll = div()
        .id(("diagram", gpui_kit::hash(&source)))
        .w_full()
        .overflow_x_scroll();
    // A wheel that goes up or down keeps scrolling the conversation.
    scroll.style().restrict_scroll_to_axis = Some(true);
    scroll.child(
        fitted.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| paint(&scene, bounds, window, cx),
            )
            .size_full(),
        ),
    )
}

fn run(len: usize, font: Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn themed(color: Color, cx: &App) -> Hsla {
    let theme = cx.theme();
    match color {
        Color::Background => theme.background,
        Color::Foreground => theme.foreground,
        Color::Muted => theme.muted_foreground,
        Color::MutedBackground => theme.muted,
        Color::Border => theme.border.blend(theme.muted_foreground.opacity(0.35)),
        Color::Primary => theme.primary,
        Color::PrimaryForeground => theme.primary_foreground,
        Color::Note => theme.accent.blend(theme.yellow.opacity(0.18)),
        Color::Store => theme.background.blend(theme.blue.opacity(0.12)),
        Color::Outside => theme.background.blend(theme.green.opacity(0.14)),
        Color::Series(index) => [
            theme.primary,
            theme.blue,
            theme.green,
            theme.magenta,
            theme.cyan,
            theme.yellow,
        ][index % 6],
        Color::Rgb(value) => rgb(value).into(),
        Color::InkOn(fill) if theme.is_dark() => {
            more_contrasting(rgb(fill).into(), theme.foreground, theme.background)
        }
        Color::InkOn(_) => theme.foreground,
    }
}

/// Which of `a` and `b` is read better on `fill`.
fn more_contrasting(fill: Hsla, a: Hsla, b: Hsla) -> Hsla {
    // The relative luminance and contrast ratio of WCAG.
    let luminance = |color: Hsla| {
        let color = Rgba::from(color);
        let linear = |c: f32| match c <= 0.04045 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    };
    let fill = luminance(fill) + 0.05;
    let contrast = |color| {
        let ink = luminance(color) + 0.05;
        ink.max(fill) / ink.min(fill)
    };
    if contrast(b) > contrast(a) { b } else { a }
}

fn paint(scene: &Scene, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let scale = f64::from(f32::from(bounds.size.width)) / scene.width;
    let length = |value: f64| px((value * scale) as f32);
    let place = |(x, y): (f64, f64)| bounds.origin + point(length(x), length(y));
    let family = cx.theme().font_family.clone();
    for mark in &scene.marks {
        match mark {
            Mark::Path {
                commands,
                fill,
                stroke,
            } => {
                let trace = |mut path: PathBuilder| {
                    for command in commands {
                        match *command {
                            Command::Move(to) => path.move_to(place(to)),
                            Command::Line(to) => path.line_to(place(to)),
                            Command::Quad { control, to } => {
                                path.curve_to(place(to), place(control))
                            }
                            Command::Cubic {
                                control1,
                                control2,
                                to,
                            } => path.cubic_bezier_to(place(to), place(control1), place(control2)),
                            Command::Arc {
                                radii,
                                large,
                                sweep,
                                to,
                            } => path.arc_to(
                                point(length(radii.0), length(radii.1)),
                                px(0.),
                                large,
                                sweep,
                                place(to),
                            ),
                            Command::Close => path.close(),
                        }
                    }
                    path.build()
                };
                if let Some(fill) = fill
                    && let Ok(path) = trace(PathBuilder::fill())
                {
                    window.paint_path(path, themed(*fill, cx));
                }
                if let Some(stroke) = stroke {
                    let mut path = PathBuilder::stroke(length(stroke.width));
                    if stroke.dashed {
                        path = path.dash_array(&[px(4.), px(3.)]);
                    }
                    if let Ok(path) = trace(path) {
                        window.paint_path(path, themed(stroke.color, cx));
                    }
                }
            }
            Mark::Text {
                at,
                text,
                size,
                color,
                align,
            } => {
                let run = run(text.len(), font(family.clone()), themed(*color, cx));
                let shape = |size| {
                    let runs = std::slice::from_ref(&run);
                    window
                        .text_system()
                        .shape_line(text.clone().into(), size, runs, None)
                };
                // The layout measured at the size of the Scene, and the system font is relatively
                // wider at small sizes: each shrink falls a little short, so it is repeated.
                let most = shape(px(*size as f32)).width * scale as f32;
                let mut size = length(*size);
                let mut line = shape(size);
                for _ in 0..3 {
                    if line.width <= most {
                        break;
                    }
                    size = size * (most / line.width);
                    line = shape(size);
                }
                let line_height = size * 1.5;
                let mut origin = place(*at);
                origin.y -= line_height / 2.;
                origin.x -= match align {
                    Align::Left => px(0.),
                    Align::Center => line.width / 2.,
                    Align::Right => line.width,
                };
                // A glyph that cannot be painted leaves the rest of the diagram to be.
                if let Err(error) =
                    line.paint(origin, line_height, TextAlign::Left, None, window, cx)
                {
                    eprintln!("could not paint a label: {error}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::rgb;

    // Not `super::*`: GPUI's own `test` attribute would come with it.
    use super::more_contrasting;

    #[test]
    fn the_ink_on_a_named_fill_is_the_one_that_contrasts_more() {
        let (light, dark) = (rgb(0xc3c0b8).into(), rgb(0x262624).into());
        assert_eq!(more_contrasting(rgb(0xfde8d8).into(), light, dark), dark);
        assert_eq!(more_contrasting(rgb(0x010203).into(), light, dark), light);
    }
}
