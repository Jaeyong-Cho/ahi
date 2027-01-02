//! A Terminal on screen: the cells of its Screen painted on a grid, and what it takes from the
//! keys, the mouse and the input method. The selection is the window's own.

use std::ops::Range;

use ahi::keys::{self, Button, Key, Pointer, Preedit};
use ahi::protocol::Request;
use ahi::registry::{Registry, TerminalId};
use ahi::screen::{Color, Cursor, Place, Screen, Shape, Size as Cells, Span, style};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use smol::channel::Sender;

actions!(terminal, [SendTab, SendBackTab, Copy, Paste]);

/// The context of a focused Terminal, which keeps Tab from moving the focus.
const CONTEXT: &str = "Terminal";

pub fn init(cx: &mut App) {
    // The `Ctrl` letters are the shell's.
    let (copy, paste) = if cfg!(target_os = "macos") {
        ("cmd-c", "cmd-v")
    } else {
        ("ctrl-shift-c", "ctrl-shift-v")
    };
    cx.bind_keys([
        KeyBinding::new(copy, Copy, Some(CONTEXT)),
        KeyBinding::new(paste, Paste, Some(CONTEXT)),
        KeyBinding::new("tab", SendTab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", SendBackTab, Some(CONTEXT)),
    ]);
}

/// The 16 named colors, as they read on a light background.
const PALETTE: [u32; 16] = [
    0x1f2328, 0xcf222e, 0x116329, 0x8a5300, 0x0550ae, 0x8250df, 0x0f6f7c, 0x6e7781, 0x57606a,
    0xa40e26, 0x1a7f37, 0x9a6700, 0x0969da, 0x6639ba, 0x1b7c83, 0x8c959f,
];

/// Those on a dark background, as Token Dark has them.
const DARK_PALETTE: [u32; 16] = [
    0x1d1d1c, 0xd68585, 0x8fb78c, 0xb99d4a, 0x81a5c4, 0xb195ca, 0x7dbbba, 0xb3aea5, 0x8a8884,
    0xf4906f, 0xa0c89d, 0xf7c699, 0x8fb1cb, 0xbea5d4, 0x88c0c0, 0xc3c0b8,
];

/// What the buttons that are down are doing.
enum Held {
    /// Selecting from this cell.
    Selecting(Place),
    /// Reported to the program.
    Reporting(Button),
}

struct Selection {
    from: Place,
    to: Place,
    /// Its text, once the Server has told it.
    text: Option<String>,
}

pub struct TerminalView {
    registry: Entity<Registry>,
    id: TerminalId,
    requests: Sender<Request>,
    focus: FocusHandle,
    /// How many cells it has room for, as last told to the Server.
    size: Option<Cells>,
    /// Where its cells were painted last, and the size of one.
    grid: (Bounds<Pixels>, gpui_kit::Size<Pixels>),
    held: Option<Held>,
    selection: Option<Selection>,
    /// The column and row that the pointer was last reported over.
    reported: (u16, u16),
    /// The lines of the wheel that do not make a whole one yet.
    wheel: f32,
    preedit: Preedit,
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
            grid: Default::default(),
            held: None,
            selection: None,
            reported: (0, 0),
            wheel: 0.,
            preedit: Preedit::default(),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn fit(&mut self, size: Cells) {
        if self.size != Some(size) {
            self.size = Some(size);
            // The lines wrap anew.
            self.selection = None;
            self.ask(Request::Resize {
                terminal: self.id,
                size,
            });
        }
    }

    fn ask(&self, request: Request) {
        let _ = self.requests.try_send(request);
    }

    fn screen<'a>(&self, cx: &'a App) -> Option<&'a Screen> {
        let terminal = self.registry.read(cx).terminal(self.id);
        terminal.map(|terminal| &terminal.screen)
    }

    /// Sends `text` into the Terminal.
    fn send(&self, text: String) {
        self.ask(Request::Input {
            terminal: self.id,
            text,
            size: self.size.unwrap_or_default(),
        });
    }

    /// Sends what the user typed or pasted, which is done with the selection.
    fn typed(&mut self, text: String, cx: &mut Context<Self>) {
        self.selection = None;
        self.send(text);
        cx.notify();
    }

    /// Whether the key sends anything.
    fn press(&mut self, key: &Key, cx: &mut Context<Self>) -> bool {
        let Some(screen) = self.screen(cx) else {
            return false;
        };
        let Some(text) = keys::encode(key, screen.modes.app_cursor) else {
            return false;
        };
        self.typed(text, cx);
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let bracketed = self.screen(cx).is_some_and(|s| s.modes.bracketed_paste);
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.typed(keys::paste(&text, bracketed), cx);
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let text = self.selection.as_ref().and_then(|s| s.text.clone());
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The Server told the text of the selection.
    pub fn copied(&mut self, text: String) {
        if let Some(selection) = &mut self.selection {
            // None of it is left once the scrollback has dropped it, and the clipboard stays.
            selection.text = Some(text).filter(|text| !text.is_empty());
        }
    }

    /// The column and row under `position`, or the nearest ones.
    fn cell_at(&self, position: Point<Pixels>, screen: &Screen) -> (u16, u16) {
        let (bounds, cell) = self.grid;
        let within = |offset: Pixels, cell: Pixels, count: u16| {
            // A cast from below zero gives zero.
            ((offset / cell) as u16).min(count.saturating_sub(1))
        };
        (
            within(position.x - bounds.origin.x, cell.width, screen.size.cols),
            within(position.y - bounds.origin.y, cell.height, screen.size.rows),
        )
    }

    /// The cell under `position`, as it is now scrolled.
    fn place_at(&self, position: Point<Pixels>, screen: &Screen) -> Place {
        let (col, row) = self.cell_at(position, screen);
        let line = screen.top + usize::from(row);
        Place { line, col }
    }

    /// Tells the program of the pointer, if it asked to be told of that. Returns whether the
    /// pointer is the program's, which it is not with `Shift` held.
    fn report(
        &mut self,
        mut pointer: Pointer,
        position: Point<Pixels>,
        modifiers: Modifiers,
        cx: &App,
    ) -> bool {
        let Some(screen) = self.screen(cx) else {
            return false;
        };
        let Some(mouse) = screen.modes.mouse.filter(|_| !modifiers.shift) else {
            return false;
        };
        (pointer.col, pointer.row) = self.cell_at(position, screen);
        (pointer.alt, pointer.control) = (modifiers.alt, modifiers.control);
        // A move within a cell says nothing new.
        let moved_within = pointer.moved && self.reported == (pointer.col, pointer.row);
        self.reported = (pointer.col, pointer.row);
        if !moved_within && let Some(text) = keys::report(&pointer, mouse) {
            self.send(text);
        }
        true
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let button = match event.button {
            MouseButton::Left => Button::Left,
            MouseButton::Middle => Button::Middle,
            MouseButton::Right => Button::Right,
            _ => return,
        };
        let pointer = Pointer {
            button: Some(button),
            ..Pointer::default()
        };
        if self.report(pointer, event.position, event.modifiers, cx) {
            self.held = Some(Held::Reporting(button));
        } else if button == Button::Left
            && let Some(screen) = self.screen(cx)
        {
            self.held = Some(Held::Selecting(self.place_at(event.position, screen)));
            self.selection = None;
            cx.notify();
        }
    }

    /// `hovered` says whether the pointer is over the Terminal, which a drag may leave.
    fn mouse_move(&mut self, event: &MouseMoveEvent, hovered: bool, cx: &mut Context<Self>) {
        match self.held {
            Some(Held::Reporting(button)) => {
                let pointer = Pointer {
                    button: Some(button),
                    moved: true,
                    ..Pointer::default()
                };
                self.report(pointer, event.position, unshifted(event.modifiers), cx);
            }
            Some(Held::Selecting(from)) => {
                let Some(screen) = self.screen(cx) else {
                    return;
                };
                let to = self.place_at(event.position, screen);
                // A press that has yet to leave its cell selects nothing.
                if self.selection.is_none() && to == from {
                    return;
                }
                self.selection = Some(Selection {
                    from,
                    to,
                    text: None,
                });
                // Past an edge, the scrollback comes into view.
                let (bounds, _) = self.grid;
                let lines = match event.position.y {
                    y if y < bounds.top() => 1,
                    y if y > bounds.bottom() => -1,
                    _ => 0,
                };
                if lines != 0 {
                    self.ask(Request::Scroll {
                        terminal: self.id,
                        lines,
                    });
                }
                cx.notify();
            }
            None if hovered && event.pressed_button.is_none() => {
                let pointer = Pointer {
                    moved: true,
                    ..Pointer::default()
                };
                self.report(pointer, event.position, event.modifiers, cx);
            }
            None => {}
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        match self.held.take() {
            Some(Held::Reporting(button)) => {
                let pointer = Pointer {
                    button: Some(button),
                    released: true,
                    ..Pointer::default()
                };
                self.report(pointer, event.position, unshifted(event.modifiers), cx);
            }
            Some(Held::Selecting(_)) => {
                // A scroll may have come since the pointer last moved.
                let to = self.screen(cx).map(|s| self.place_at(event.position, s));
                if let (Some(selection), Some(to)) = (&mut self.selection, to) {
                    selection.to = to;
                    // Asked for now, so that it is what is highlighted and not what comes later.
                    let from = selection.from;
                    self.ask(Request::Copy {
                        terminal: self.id,
                        from,
                        to,
                    });
                    cx.notify();
                }
            }
            None => {}
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let (_, cell) = self.grid;
        self.wheel += match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y / cell.height,
        };
        // Up, into what is older, is positive.
        let lines = self.wheel as i32;
        self.wheel -= lines as f32;
        let Some(screen) = self.screen(cx).filter(|_| lines != 0) else {
            return;
        };
        let modes = screen.modes;
        let up = lines > 0;
        if modes.mouse.is_some() && !event.modifiers.shift {
            let button = if up {
                Button::WheelUp
            } else {
                Button::WheelDown
            };
            let pointer = Pointer {
                button: Some(button),
                ..Pointer::default()
            };
            for _ in 0..lines.unsigned_abs() {
                self.report(pointer, event.position, event.modifiers, cx);
            }
        } else if modes.wheel_arrows {
            let arrow = Key {
                name: if up { "up" } else { "down" },
                ..Key::default()
            };
            if let Some(text) = keys::encode(&arrow, modes.app_cursor) {
                self.send(text.repeat(lines.unsigned_abs() as usize));
            }
        } else {
            self.ask(Request::Scroll {
                terminal: self.id,
                lines,
            });
        }
    }
}

/// `Shift` keeps the pointer from the program, but not one that it already holds.
fn unshifted(modifiers: Modifiers) -> Modifiers {
    Modifiers {
        shift: false,
        ..modifiers
    }
}

/// What the input method composes. The Terminal has no text of its own for it to edit.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.preedit.text().encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let end = self.preedit.text().encode_utf16().count();
        (end > 0).then_some(0..end)
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.preedit.unmark() {
            self.typed(text, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.preedit.commit(text) {
            Some(text) => self.typed(text, cx),
            None => cx.notify(),
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit.mark(text);
        cx.notify();
    }

    /// Where the input method lists what it offers: at the cursor.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.screen(cx)?.cursor?;
        let (_, cell) = self.grid;
        let origin = element.origin
            + point(
                cell.width * cursor.col as f32,
                cell.height * cursor.row as f32,
            );
        Some(Bounds { origin, size: cell })
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.screen(cx).cloned().unwrap_or_default();
        let selection = self.selection.as_ref().map(|s| (s.from, s.to));
        let preedit = SharedString::from(self.preedit.text().to_owned());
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
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_any_mouse_down(cx.listener(|this, event, _, cx| this.mouse_down(event, cx)))
            .on_scroll(cx.listener(|this, event, _, cx| this.scroll(event, cx)))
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
                        view.update(cx, |view, _| {
                            view.grid = (bounds, cell);
                            view.fit(fits);
                        });
                        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                        (view, cell, hitbox)
                    },
                    move |bounds, (view, cell, hitbox), window, cx| {
                        let input = ElementInputHandler::new(bounds, view.clone());
                        window.handle_input(&focus, input, cx);
                        // On the window, as a drag goes on past the edges.
                        let moved = view.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble {
                                let hovered = hitbox.is_hovered(window);
                                moved.update(cx, |view, cx| view.mouse_move(event, hovered, cx));
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                view.update(cx, |view, cx| view.mouse_up(event, cx));
                            }
                        });
                        let focused = focus.is_focused(window);
                        let shown = Shown {
                            screen: &screen,
                            selection,
                            preedit: &preedit,
                            focused,
                        };
                        paint(&shown, bounds, cell, window, cx);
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

fn indexed(index: u8, dark: bool) -> Hsla {
    // Past the named ones: a cube of 6 levels a channel, then 24 grays.
    let value = match index {
        0..16 if dark => DARK_PALETTE[usize::from(index)],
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
        Color::Indexed(index) => Some(indexed(index, cx.theme().is_dark())),
        Color::Rgb(r, g, b) => {
            Some(rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into())
        }
    };
    let mut text = themed(span.fg).unwrap_or(cx.theme().foreground);
    let mut behind = themed(span.bg);
    // The default text may not be readable on a color that the program put behind it, as
    // PowerShell does behind the names of directories.
    if span.fg == Color::Default
        && span.style & style::INVERSE == 0
        && let Some(behind) = behind
    {
        let other = cx.theme().background;
        if contrast(other, behind) > contrast(text, behind) {
            text = other;
        }
    }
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

/// How much two colors differ in lightness, by WCAG.
fn contrast(one: Hsla, other: Hsla) -> f32 {
    let luminance = |color: Hsla| {
        let color = color.to_rgb();
        let linear = |c: f32| match c {
            ..=0.04045 => c / 12.92,
            _ => ((c + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b) + 0.05
    };
    let (one, other) = (luminance(one), luminance(other));
    one.max(other) / one.min(other)
}

/// What [`paint`] paints.
struct Shown<'a> {
    screen: &'a Screen,
    selection: Option<(Place, Place)>,
    preedit: &'a SharedString,
    focused: bool,
}

fn paint(
    shown: &Shown,
    bounds: Bounds<Pixels>,
    cell: gpui_kit::Size<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let screen = shown.screen;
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
        if let Some((from, to)) = shown.selection {
            let (from, to) = (from.min(to), from.max(to));
            for row in 0..screen.size.rows {
                let line = screen.top + usize::from(row);
                if line < from.line || line > to.line {
                    continue;
                }
                let start = if line == from.line { from.col } else { 0 };
                let end = if line == to.line {
                    to.col + 1
                } else {
                    screen.size.cols
                };
                // Another window may have narrowed the Terminal to left of where it starts.
                let cols = end.saturating_sub(start);
                let size = size(cell.width * cols as f32, cell.height);
                let origin = place(row, start);
                let color = cx.theme().blue.opacity(0.25);
                window.paint_quad(fill(Bounds { origin, size }, color));
            }
        }
        let Some(cursor) = screen.cursor else {
            return;
        };
        if !shown.preedit.is_empty() {
            paint_preedit(
                shown.preedit,
                place(cursor.row, cursor.col),
                cell,
                window,
                cx,
            );
            return;
        }
        paint_cursor(
            cursor,
            place(cursor.row, cursor.col),
            cell,
            shown.focused,
            window,
            cx,
        );
    });
}

fn paint_cursor(
    cursor: Cursor,
    origin: Point<Pixels>,
    cell: gpui_kit::Size<Pixels>,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let whole = size(cell.width * cursor.cols as f32, cell.height);
    let color = cx.theme().foreground;
    let quad = match cursor.shape {
        _ if !focused => outline(
            Bounds::new(origin, whole),
            color.opacity(0.6),
            BorderStyle::Solid,
        ),
        Shape::Block => fill(Bounds::new(origin, whole), color.opacity(0.4)),
        Shape::Hollow => outline(Bounds::new(origin, whole), color, BorderStyle::Solid),
        Shape::Bar => fill(Bounds::new(origin, size(px(2.), cell.height)), color),
        Shape::Underline => {
            let below = origin + point(px(0.), cell.height - px(2.));
            fill(Bounds::new(below, size(whole.width, px(2.))), color)
        }
    };
    window.paint_quad(quad);
}

/// What the input method composes, over the cells from the cursor on, underlined.
fn paint_preedit(
    text: &SharedString,
    origin: Point<Pixels>,
    cell: gpui_kit::Size<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let color = cx.theme().foreground;
    let run = TextRun {
        len: text.len(),
        font: font(cx.theme().mono_font_family.clone()),
        color,
        background_color: None,
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(text.clone(), font_size(cx), &[run], None);
    let behind = Bounds::new(origin, size(shaped.width, cell.height));
    window.paint_quad(fill(behind, cx.theme().background));
    if let Err(error) = shaped.paint(origin, cell.height, TextAlign::Left, None, window, cx) {
        eprintln!("could not paint a Terminal: {error}");
    }
}
