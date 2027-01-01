//! A Terminal on screen: the cells of its Screen painted on a grid, and the keys that it takes.

use ahi::keys::{self, Key};
use ahi::protocol::Request;
use ahi::registry::{Registry, TerminalId};
use ahi::screen::{Color, Screen, Size as Cells, Span, style};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use smol::channel::Sender;

actions!(terminal, [SendTab, SendBackTab]);

/// The context of a focused Terminal, which keeps Tab from moving the focus.
const CONTEXT: &str = "Terminal";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", SendTab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", SendBackTab, Some(CONTEXT)),
    ]);
}

/// The 16 named colors, as they read on a light background.
const PALETTE: [u32; 16] = [
    0x1f2328, 0xcf222e, 0x116329, 0x8a5300, 0x0550ae, 0x8250df, 0x0f6f7c, 0x6e7781, 0x57606a,
    0xa40e26, 0x1a7f37, 0x9a6700, 0x0969da, 0x6639ba, 0x1b7c83, 0x8c959f,
];

pub struct TerminalView {
    registry: Entity<Registry>,
    id: TerminalId,
    requests: Sender<Request>,
    focus: FocusHandle,
    /// How many cells it has room for, as last told to the Server.
    size: Option<Cells>,
}

impl TerminalView {
    pub fn new(
        registry: Entity<Registry>,
        id: TerminalId,
        requests: Sender<Request>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&registry, |_, _, cx| cx.notify()).detach();
        Self {
            registry,
            id,
            requests,
            focus: cx.focus_handle(),
            size: None,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn fit(&mut self, size: Cells) {
        if self.size != Some(size) {
            self.size = Some(size);
            let _ = self.requests.try_send(Request::Resize {
                terminal: self.id,
                size,
            });
        }
    }

    /// Whether the key sends anything.
    fn press(&self, key: &Key, cx: &App) -> bool {
        let Some(terminal) = self.registry.read(cx).terminal(self.id) else {
            return false;
        };
        let Some(text) = keys::encode(key, terminal.screen.app_cursor) else {
            return false;
        };
        let _ = self.requests.try_send(Request::Input {
            terminal: self.id,
            text,
            size: self.size.unwrap_or_default(),
        });
        true
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let terminal = self.registry.read(cx).terminal(self.id);
        let screen = terminal.map(|t| t.screen.clone()).unwrap_or_default();
        let (view, focus) = (cx.entity(), self.focus.clone());
        div()
            .size_full()
            .p_1()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SendTab, _, cx| {
                this.press(
                    &Key {
                        name: "tab",
                        ..Key::default()
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &SendBackTab, _, cx| {
                this.press(
                    &Key {
                        name: "tab",
                        shift: true,
                        ..Key::default()
                    },
                    cx,
                );
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let stroke = &event.keystroke;
                let key = Key {
                    name: &stroke.key,
                    typed: stroke.key_char.as_deref(),
                    control: stroke.modifiers.control,
                    alt: stroke.modifiers.alt,
                    shift: stroke.modifiers.shift,
                    platform: stroke.modifiers.platform,
                };
                if this.press(&key, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let cell = cell_size(window, cx);
                        let fits = Cells {
                            cols: (bounds.size.width / cell.width) as u16,
                            rows: (bounds.size.height / cell.height) as u16,
                        };
                        view.update(cx, |view, _| view.fit(fits));
                        cell
                    },
                    move |bounds, cell, window, cx| {
                        let focused = focus.is_focused(window);
                        paint(&screen, bounds, cell, focused, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

fn font_size(cx: &App) -> Pixels {
    cx.theme().mono_font_size
}

fn cell_size(window: &mut Window, cx: &App) -> gpui_kit::Size<Pixels> {
    let size = font_size(cx);
    let family = cx.theme().mono_font_family.clone();
    let line = window.text_system().shape_line(
        "M".into(),
        size,
        &[TextRun {
            len: 1,
            font: font(family),
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    gpui_kit::size(line.width, (size * 1.4).round())
}

fn indexed(index: u8) -> Hsla {
    // Past the named ones: a cube of 6 levels a channel, then 24 grays.
    let value = match index {
        0..16 => PALETTE[usize::from(index)],
        16..232 => {
            let index = u32::from(index - 16);
            let level = |step: u32| if step == 0 { 0 } else { 55 + 40 * step };
            level(index / 36) << 16 | level(index / 6 % 6) << 8 | level(index % 6)
        }
        232.. => (8 + 10 * u32::from(index - 232)) * 0x010101,
    };
    rgb(value).into()
}

/// The colors of the text and of what is behind it, if anything is.
fn colors(span: &Span, cx: &App) -> (Hsla, Option<Hsla>) {
    let themed = |color: Color| match color {
        Color::Default => None,
        Color::Indexed(index) => Some(indexed(index)),
        Color::Rgb(r, g, b) => {
            Some(rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into())
        }
    };
    let mut text = themed(span.fg).unwrap_or(cx.theme().foreground);
    let mut behind = themed(span.bg);
    if span.style & style::INVERSE != 0 {
        let swapped = behind.unwrap_or(cx.theme().background);
        behind = Some(text);
        text = swapped;
    }
    if span.style & style::DIM != 0 {
        text = text.opacity(0.6);
    }
    if span.style & style::HIDDEN != 0 {
        text = transparent_black();
    }
    (text, behind)
}

fn paint(
    screen: &Screen,
    bounds: Bounds<Pixels>,
    cell: gpui_kit::Size<Pixels>,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let family = cx.theme().mono_font_family.clone();
    let place = |row: u16, col: u16| {
        bounds.origin + point(cell.width * col as f32, cell.height * row as f32)
    };
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for (at, row) in (0..).zip(&screen.rows) {
            let mut col = 0;
            for span in &row.0 {
                let origin = place(at, col);
                col += span.cols;
                let (color, behind) = colors(span, cx);
                if let Some(behind) = behind {
                    let size = size(cell.width * span.cols as f32, cell.height);
                    window.paint_quad(fill(Bounds { origin, size }, behind));
                }
                let mut font = font(family.clone());
                if span.style & style::BOLD != 0 {
                    font.weight = FontWeight::BOLD;
                }
                if span.style & style::ITALIC != 0 {
                    font.style = FontStyle::Italic;
                }
                let line = |on: u8| (span.style & on != 0).then(|| px(1.));
                let run = TextRun {
                    len: span.text.len(),
                    font,
                    color,
                    background_color: None,
                    underline: line(style::UNDERLINE).map(|thickness| UnderlineStyle {
                        thickness,
                        color: Some(color),
                        wavy: false,
                    }),
                    strikethrough: line(style::STRIKEOUT).map(|thickness| StrikethroughStyle {
                        thickness,
                        color: Some(color),
                    }),
                };
                // Each character on its column, whatever the width of its glyph.
                let force = span.grid.then_some(cell.width);
                let shaped = window.text_system().shape_line(
                    span.text.clone().into(),
                    font_size(cx),
                    &[run],
                    force,
                );
                if let Err(error) =
                    shaped.paint(origin, cell.height, TextAlign::Left, None, window, cx)
                {
                    eprintln!("could not paint a Terminal: {error}");
                }
            }
        }
        if let Some((row, col)) = screen.cursor {
            let cursor = Bounds {
                origin: place(row, col),
                size: cell,
            };
            let color = cx.theme().foreground;
            window.paint_quad(if focused {
                fill(cursor, color.opacity(0.4))
            } else {
                outline(cursor, color.opacity(0.6), BorderStyle::Solid)
            });
        }
    });
}
