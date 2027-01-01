//! A shell on a pty and the emulator of what it prints, which only the Server holds.
//! Independent of GPUI.

use std::io::{self, Read as _, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, Rgb};
use portable_pty::{ChildKiller, MasterPty, PtySize, native_pty_system};
use smol::channel::{self, Sender};

use crate::screen::{Color, Row, Screen, Size, Span, style};

/// What is typed into it and what the emulator answers with, in the order to write them.
#[derive(Clone)]
struct Input(Sender<String>);

impl EventListener for Input {
    /// The emulator answers what the program asked of the terminal.
    fn send_event(&self, event: Event) {
        let answer = match event {
            Event::PtyWrite(text) => text,
            // The window is light: black on white.
            Event::ColorRequest(index, format) => {
                let shade = if index == ansi::NamedColor::Background as usize {
                    255
                } else {
                    0
                };
                format(Rgb {
                    r: shade,
                    g: shade,
                    b: shade,
                })
            }
            _ => return,
        };
        let _ = self.0.try_send(answer);
    }
}

struct Emulator {
    term: Term<Input>,
    parser: ansi::Processor,
}

/// Dropping it hangs the shell up.
pub struct Shell {
    emulator: Arc<Mutex<Emulator>>,
    input: Input,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// Whether it has printed since the last [`Shell::screen`].
    dirty: Arc<AtomicBool>,
    size: Size,
}

impl Shell {
    /// Starts the shell of the user in `directory`, for the Terminal that the Server of the ahi
    /// directory `ahi` knows as `terminal`. `printed` is called once it has printed
    /// something, and not again before [`Shell::screen`]. `exited` is called once it is over.
    pub fn spawn(
        directory: &Path,
        ahi: &Path,
        terminal: &str,
        printed: impl Fn() + Send + 'static,
        exited: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let size = Size::default();
        let pty = native_pty_system()
            .openpty(pty_size(size))
            .map_err(io::Error::other)?;
        // The one of `SHELL`, as a login shell: the Server may have been started with little
        // of the environment of the user.
        #[cfg(unix)]
        let mut command = crate::shim::shell(ahi, terminal);
        #[cfg(not(unix))]
        let mut command = {
            let _ = (ahi, terminal);
            portable_pty::CommandBuilder::new_default_prog()
        };
        command.cwd(directory);
        // As the user named it, where that is through a link: the shell keeps to it.
        command.env("PWD", directory);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "ahi");
        // That of a Server that an Agent started is not of this shell.
        command.env_remove(crate::mcp::SESSION);
        if ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .all(|name| std::env::var_os(name).is_none())
        {
            let utf8 = if cfg!(target_os = "macos") {
                "en_US.UTF-8"
            } else {
                "C.UTF-8"
            };
            command.env("LANG", utf8);
        }
        let mut child = pty.slave.spawn_command(command).map_err(io::Error::other)?;
        let killer = child.clone_killer();
        let mut reader = pty.master.try_clone_reader().map_err(io::Error::other)?;
        let mut writer = pty.master.take_writer().map_err(io::Error::other)?;

        // Written on a thread of its own: a program that does not read would hold the Server up.
        let (input, typed) = channel::unbounded::<String>();
        let input = Input(input);
        thread::spawn(move || {
            while let Ok(text) = typed.recv_blocking() {
                if writer.write_all(text.as_bytes()).is_err() {
                    break;
                }
            }
        });
        let emulator = Arc::new(Mutex::new(Emulator {
            term: Term::new(Config::default(), &Cells(size), input.clone()),
            parser: ansi::Processor::new(),
        }));
        let dirty = Arc::new(AtomicBool::new(false));
        // Emulated as it is read, so that a flood of it waits in the pty and nowhere else.
        let (read_into, marked) = (emulator.clone(), dirty.clone());
        thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(read @ 1..) = reader.read(&mut bytes) {
                let mut emulator = lock(&read_into);
                let Emulator { term, parser } = &mut *emulator;
                parser.advance(term, &bytes[..read]);
                drop(emulator);
                if !marked.swap(true, Ordering::AcqRel) {
                    printed();
                }
            }
        });
        thread::spawn(move || {
            let _ = child.wait();
            exited();
        });
        Ok(Self {
            emulator,
            input,
            master: pty.master,
            killer,
            dirty,
            size,
        })
    }

    pub fn write(&self, text: String) {
        let _ = self.input.0.try_send(text);
    }

    /// Whether that changed its size.
    pub fn resize(&mut self, size: Size) -> bool {
        let size = Size {
            cols: size.cols.clamp(2, 1000),
            rows: size.rows.clamp(1, 1000),
        };
        if size == self.size {
            return false;
        }
        self.size = size;
        lock(&self.emulator).term.resize(Cells(size));
        if let Err(error) = self.master.resize(pty_size(size)) {
            eprintln!("could not resize a pty: {error}");
        }
        true
    }

    /// What it shows now, and whether the program is still in the middle of drawing it.
    pub fn screen(&self) -> (Screen, bool) {
        self.dirty.store(false, Ordering::Release);
        let mut emulator = lock(&self.emulator);
        let Emulator { term, parser } = &mut *emulator;
        // A synchronized update that never ended.
        let deadline = parser.sync_timeout().sync_timeout();
        if deadline.is_some_and(|at| at <= Instant::now()) {
            parser.stop_sync(term);
        }
        let drawing = parser.sync_timeout().sync_timeout().is_some();
        let grid = term.grid();
        let rows = (0..self.size.rows)
            .map(|line| {
                let line = &grid[Line(i32::from(line))];
                row((0..usize::from(self.size.cols)).map(|col| &line[Column(col)]))
            })
            .collect();
        let at = grid.cursor.point;
        let screen = Screen {
            size: self.size,
            rows,
            cursor: term
                .mode()
                .contains(TermMode::SHOW_CURSOR)
                .then_some((at.line.0 as u16, at.column.0 as u16)),
            app_cursor: term.mode().contains(TermMode::APP_CURSOR),
        };
        (screen, drawing)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        // Fails once it is over.
        let _ = self.killer.kill();
    }
}

fn lock(emulator: &Mutex<Emulator>) -> MutexGuard<'_, Emulator> {
    emulator.lock().unwrap_or_else(|lock| lock.into_inner())
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// A [`Size`] as the emulator takes it.
struct Cells(Size);

impl Dimensions for Cells {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.0.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.0.cols)
    }
}

fn row<'a>(cells: impl Iterator<Item = &'a Cell>) -> Row {
    let mut spans: Vec<Span> = Vec::new();
    for cell in cells {
        // The second column of a wide character.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let combined = cell.zerowidth().unwrap_or_default();
        let grid = !wide && combined.is_empty();
        let cols = if wide { 2 } else { 1 };
        // A tab is kept in the cell that it started at.
        let c = if cell.c == '\t' { ' ' } else { cell.c };
        let (fg, bg, style) = (color(cell.fg), color(cell.bg), attributes(cell.flags));
        match spans.last_mut() {
            Some(last)
                if grid && last.grid && (last.fg, last.bg, last.style) == (fg, bg, style) =>
            {
                last.text.push(c);
                last.cols += 1;
            }
            _ => spans.push(Span {
                text: std::iter::once(c).chain(combined.iter().copied()).collect(),
                cols,
                grid,
                fg,
                bg,
                style,
            }),
        }
    }
    // The blanks at the end show nothing.
    let visible = style::INVERSE | style::UNDERLINE | style::STRIKEOUT;
    while let Some(last) = spans.last_mut() {
        if !last.grid || last.bg != Color::Default || last.style & visible != 0 {
            break;
        }
        let kept = last.text.trim_end_matches(' ').len();
        last.cols -= (last.text.len() - kept) as u16;
        last.text.truncate(kept);
        if !last.text.is_empty() {
            break;
        }
        spans.pop();
    }
    Row(spans)
}

fn color(color: ansi::Color) -> Color {
    match color {
        ansi::Color::Named(named) => match u8::try_from(named as usize) {
            Ok(index @ 0..16) => Color::Indexed(index),
            _ => Color::Default,
        },
        ansi::Color::Indexed(index) => Color::Indexed(index),
        ansi::Color::Spec(Rgb { r, g, b }) => Color::Rgb(r, g, b),
    }
}

fn attributes(flags: Flags) -> u8 {
    [
        (Flags::BOLD, style::BOLD),
        (Flags::DIM, style::DIM),
        (Flags::ITALIC, style::ITALIC),
        (Flags::ALL_UNDERLINES, style::UNDERLINE),
        (Flags::INVERSE, style::INVERSE),
        (Flags::STRIKEOUT, style::STRIKEOUT),
        (Flags::HIDDEN, style::HIDDEN),
    ]
    .into_iter()
    .filter(|(flag, _)| flags.intersects(*flag))
    .fold(0, |style, (_, bit)| style | bit)
}
