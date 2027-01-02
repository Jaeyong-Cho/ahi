//! A shell on a pty and the emulator of what it prints, which only the Server holds.
//! Independent of GPUI.

use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, CursorShape, Rgb};
use portable_pty::{ChildKiller, MasterPty, PtySize, native_pty_system};
use smol::channel::{self, Sender};

use crate::screen::{
    Color, Cursor, Modes, Mouse, Place, Report, Row, Screen, Shape, Size, Span, style,
};

/// What is typed into it and what the emulator answers with, in the order to write them.
#[derive(Clone)]
struct Input {
    typed: Sender<String>,
    /// Whether the window is dark.
    dark: Arc<AtomicBool>,
}

impl EventListener for Input {
    /// The emulator answers what the program asked of the terminal.
    fn send_event(&self, event: Event) {
        let answer = match event {
            Event::PtyWrite(text) => text,
            // Black on white in a light window, and the colors of the theme in a dark one.
            Event::ColorRequest(index, format) => {
                let background = index == ansi::NamedColor::Background as usize;
                let [r, g, b] = match (self.dark.load(Ordering::Relaxed), background) {
                    (false, true) => [255; 3],
                    (false, false) => [0; 3],
                    (true, true) => [0x26, 0x26, 0x24],
                    (true, false) => [0xc3, 0xc0, 0xb8],
                };
                format(Rgb { r, g, b })
            }
            _ => return,
        };
        let _ = self.typed.try_send(answer);
    }
}

/// The lines of scrollback that a Terminal keeps.
const SCROLLBACK: usize = 10_000;

/// The lines that one [`Emulator::trim`] may find past [`SCROLLBACK`]. The emulator drops what is
/// past them without a count. One read of the pty scrolls fewer as plain lines, though a long
/// synchronized update may not: a [`Place`] from before one then points lower than it did.
const UNTRIMMED: usize = 10_000;

struct Emulator {
    term: Term<Input>,
    parser: ansi::Processor,
    /// The lines dropped from the scrollback so far.
    dropped: usize,
    /// What the shell last said of itself.
    #[cfg(windows)]
    report: process::ShellReport,
}

impl Emulator {
    /// Drops the lines past [`SCROLLBACK`] and counts them, so that a [`Place`] keeps its line.
    /// To be called after whatever may have scrolled.
    fn trim(&mut self) {
        // The alternate screen has no scrollback.
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let grid = self.term.grid_mut();
        let over = grid.history_size().saturating_sub(SCROLLBACK);
        if over > 0 {
            grid.update_history(SCROLLBACK);
            grid.update_history(SCROLLBACK + UNTRIMMED);
            self.dropped += over;
        }
    }
}

/// Dropping it hangs the shell up.
pub struct Shell {
    /// That of the process of the shell, until it has exited.
    pid: Option<u32>,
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
        dark: Arc<AtomicBool>,
        printed: impl Fn() + Send + 'static,
        exited: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let size = Size::default();
        let pty = native_pty_system()
            .openpty(pty_size(size))
            .map_err(io::Error::other)?;
        // On Unix the one of `SHELL`, as a login shell: the Server may have been started with
        // little of the environment of the user. On Windows PowerShell.
        let mut command = crate::shim::shell(ahi, terminal);
        command.cwd(directory);
        // As the user named it, where that is through a link: the shell keeps to it.
        command.env("PWD", directory);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "ahi");
        // That of a Server that an Agent started is not of this shell.
        command.env_remove(crate::mcp::SESSION);
        if cfg!(unix)
            && ["LC_ALL", "LC_CTYPE", "LANG"]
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
        let pid = child.process_id();
        let killer = child.clone_killer();
        let mut reader = pty.master.try_clone_reader().map_err(io::Error::other)?;
        let mut writer = pty.master.take_writer().map_err(io::Error::other)?;

        // Written on a thread of its own: a program that does not read would hold the Server up.
        let (input, typed) = channel::unbounded::<String>();
        let input = Input { typed: input, dark };
        thread::spawn(move || {
            while let Ok(text) = typed.recv_blocking() {
                if writer.write_all(text.as_bytes()).is_err() {
                    break;
                }
            }
        });
        let emulator = Arc::new(Mutex::new(Emulator {
            term: Term::new(
                Config {
                    scrolling_history: SCROLLBACK + UNTRIMMED,
                    ..Config::default()
                },
                &Cells(size),
                input.clone(),
            ),
            parser: ansi::Processor::new(),
            dropped: 0,
            #[cfg(windows)]
            report: process::ShellReport::default(),
        }));
        let dirty = Arc::new(AtomicBool::new(false));
        // Emulated as it is read, so that a flood of it waits in the pty and nowhere else.
        let (read_into, marked) = (emulator.clone(), dirty.clone());
        thread::spawn(move || {
            let mut bytes = [0; 4096];
            // Beside the emulator, which makes nothing of the sequences of the prompt.
            #[cfg(windows)]
            let mut osc = alacritty_terminal::vte::Parser::new();
            while let Ok(read @ 1..) = reader.read(&mut bytes) {
                let mut emulator = lock(&read_into);
                #[cfg(windows)]
                osc.advance(&mut emulator.report, &bytes[..read]);
                let Emulator { term, parser, .. } = &mut *emulator;
                parser.advance(term, &bytes[..read]);
                emulator.trim();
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
            pid,
            emulator,
            input,
            master: pty.master,
            killer,
            dirty,
            size,
        })
    }

    /// The directory that the shell is in, where the system tells.
    #[cfg(unix)]
    pub fn directory(&self) -> Option<PathBuf> {
        process::directory(self.pid?)
    }

    /// The directory that the shell last said it is in, as PowerShell does at each prompt.
    #[cfg(windows)]
    pub fn directory(&self) -> Option<PathBuf> {
        lock(&self.emulator).report.directory.clone()
    }

    /// Notes where a command found the shell, which itself says so only at its next prompt.
    #[cfg(windows)]
    pub fn set_directory(&self, directory: &Path) {
        lock(&self.emulator).report.directory = Some(directory.to_owned());
    }

    /// Whether a program of the user runs in it: in front of the shell, behind it or stopped.
    /// With `command`, the one in front is the `claude`, `codex` or `kiro-cli` that waits for its
    /// Session, which is none.
    ///
    /// PowerShell runs a script, a loop or a cmdlet in its own process, so on Windows it is also at
    /// work from an Enter until its next prompt, which `command` accounts for too.
    pub fn running(&self, command: bool) -> bool {
        #[cfg(unix)]
        if let Some(shell) = self.pid.and_then(|pid| i32::try_from(pid).ok()) {
            let front = self.master.process_group_leader();
            let front = front.filter(|&group| group != shell);
            return (!command && front.is_some())
                || process::jobs(shell).any(|group| !(command && Some(group) == front));
        }
        #[cfg(windows)]
        if let Some(shell) = self.pid {
            eprintln!(
                "DIAG shell {shell} command {command} at_work {} children {:?}",
                lock(&self.emulator).report.at_work,
                process::children(shell)
            );
            if !command && lock(&self.emulator).report.at_work {
                return true;
            }
            // The one command that waits for its Session.
            let mut waiting = command;
            return process::children(shell).iter().any(|name| {
                if waiting && crate::shim::is_command(name) {
                    waiting = false;
                    return false;
                }
                // Which only shows a console.
                !name.eq_ignore_ascii_case("conhost.exe")
            });
        }
        false
    }

    pub fn write(&self, text: String) {
        // Before it is sent, so that the prompt that answers it comes after.
        #[cfg(windows)]
        if text.contains('\r') {
            lock(&self.emulator).report.at_work = true;
        }
        let _ = self.input.typed.try_send(text);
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
        let mut emulator = lock(&self.emulator);
        emulator.term.resize(Cells(size));
        emulator.trim();
        drop(emulator);
        if let Err(error) = self.master.resize(pty_size(size)) {
            eprintln!("could not resize a pty: {error}");
        }
        true
    }

    /// Moves the view `lines` up into the scrollback, or down when negative.
    pub fn scroll(&self, lines: i32) {
        lock(&self.emulator)
            .term
            .scroll_display(Scroll::Delta(lines));
    }

    /// Whether it had been scrolled up.
    pub fn scroll_to_bottom(&self) -> bool {
        let mut emulator = lock(&self.emulator);
        let scrolled = emulator.term.grid().display_offset() != 0;
        emulator.term.scroll_display(Scroll::Bottom);
        scrolled
    }

    /// The text from the cell at `from` to the one at `to`, which may be in either order, without
    /// what of it has been dropped from the scrollback.
    pub fn text(&self, from: Place, to: Place) -> String {
        let emulator = lock(&self.emulator);
        let grid = emulator.term.grid();
        let (mut from, to) = (from.min(to), from.max(to));
        if to.line < emulator.dropped {
            return String::new();
        }
        from = from.max(Place {
            line: emulator.dropped,
            col: 0,
        });
        let point = |place: Place| {
            let line = (place.line - emulator.dropped).min(grid.total_lines() - 1) as i32;
            let col = usize::from(place.col).min(grid.columns() - 1);
            Point::new(Line(line - grid.history_size() as i32), Column(col))
        };
        emulator.term.bounds_to_string(point(from), point(to))
    }

    /// What it shows now, and whether the program is still in the middle of drawing it.
    pub fn screen(&self) -> (Screen, bool) {
        self.dirty.store(false, Ordering::Release);
        let mut emulator = lock(&self.emulator);
        let Emulator { term, parser, .. } = &mut *emulator;
        // A synchronized update that never ended.
        let deadline = parser.sync_timeout().sync_timeout();
        if deadline.is_some_and(|at| at <= Instant::now()) {
            parser.stop_sync(term);
            emulator.trim();
        }
        let Emulator {
            term,
            parser,
            dropped,
            ..
        } = &mut *emulator;
        let drawing = parser.sync_timeout().sync_timeout().is_some();
        let grid = term.grid();
        let offset = grid.display_offset() as i32;
        let rows = (0..self.size.rows)
            .map(|line| {
                let line = &grid[Line(i32::from(line) - offset)];
                row((0..usize::from(self.size.cols)).map(|col| &line[Column(col)]))
            })
            .collect();
        let mode = *term.mode();
        let at = grid.cursor.point;
        let line = at.line.0 + offset;
        let shown = mode.contains(TermMode::SHOW_CURSOR) && line < i32::from(self.size.rows);
        let shape = match term.cursor_style().shape {
            CursorShape::Underline => Shape::Underline,
            CursorShape::Beam => Shape::Bar,
            CursorShape::HollowBlock => Shape::Hollow,
            CursorShape::Block | CursorShape::Hidden => Shape::Block,
        };
        let wide = grid[at.line][at.column].flags.contains(Flags::WIDE_CHAR);
        let report = [
            (TermMode::MOUSE_MOTION, Report::Motion),
            (TermMode::MOUSE_DRAG, Report::Drags),
            (TermMode::MOUSE_REPORT_CLICK, Report::Clicks),
        ]
        .into_iter()
        .find_map(|(flag, report)| mode.contains(flag).then_some(report));
        let screen = Screen {
            size: self.size,
            rows,
            cursor: shown.then_some(Cursor {
                row: line as u16,
                col: at.column.0 as u16,
                cols: if wide { 2 } else { 1 },
                shape,
            }),
            top: *dropped + grid.history_size() - grid.display_offset(),
            modes: Modes {
                app_cursor: mode.contains(TermMode::APP_CURSOR),
                bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
                mouse: report.map(|report| Mouse {
                    report,
                    sgr: mode.contains(TermMode::SGR_MOUSE),
                }),
                wheel_arrows: mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL),
            },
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

/// What the system tells of the process of a shell.
mod process {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use std::path::PathBuf;

    /// The process group of each child of the shell that is not in that of the shell itself:
    /// those of its jobs.
    #[cfg(unix)]
    pub(super) fn jobs(shell: i32) -> impl Iterator<Item = i32> {
        children(shell).into_iter().filter_map(move |child| {
            // SAFETY: it takes no pointer.
            let group = unsafe { libc::getpgid(child) };
            (group > 0 && group != shell).then_some(group)
        })
    }

    #[cfg(target_os = "macos")]
    fn children(pid: i32) -> Vec<i32> {
        // More than a shell that is used by hand has.
        let mut children = [0; 1024];
        // SAFETY: `children` has room for the bytes that it is said to have.
        let count = unsafe {
            libc::proc_listchildpids(
                pid,
                children.as_mut_ptr().cast(),
                size_of_val(&children) as libc::c_int,
            )
        };
        let count = usize::try_from(count).unwrap_or(0).min(children.len());
        children[..count].to_vec()
    }

    #[cfg(target_os = "linux")]
    fn children(pid: i32) -> Vec<i32> {
        let list = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"));
        let list = list.unwrap_or_default();
        list.split_whitespace()
            .filter_map(|child| child.parse().ok())
            .collect()
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
    fn children(_: i32) -> Vec<i32> {
        Vec::new()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn directory(pid: u32) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt as _;

        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info) as libc::c_int;
        // SAFETY: `info` has room for the `size` bytes that it is to be filled with.
        let read = unsafe {
            libc::proc_pidinfo(
                i32::try_from(pid).ok()?,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        let path = info.pvi_cdir.vip_path.as_flattened();
        let path: Vec<u8> = path
            .iter()
            .map(|&c| c as u8)
            .take_while(|&c| c != 0)
            .collect();
        (read == size && !path.is_empty()).then(|| std::ffi::OsString::from_vec(path).into())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn directory(pid: u32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
    pub(super) fn directory(_: u32) -> Option<std::path::PathBuf> {
        None
    }

    /// The names of the programs that the process of `pid` started and that still run.
    #[cfg(windows)]
    pub(super) fn children(pid: u32) -> Vec<String> {
        use std::os::windows::io::{FromRawHandle as _, OwnedHandle};

        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };

        let mut names = Vec::new();
        // SAFETY: it takes no pointer.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return names;
        }
        // SAFETY: a handle that was just opened, and that is closed only here.
        let _closed = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry` says its size, and both only fill it.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
        while more != 0 {
            if entry.th32ParentProcessID == pid {
                let name = entry
                    .szExeFile
                    .split(|&c| c == 0)
                    .next()
                    .unwrap_or_default();
                names.push(String::from_utf16_lossy(name));
            }
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &mut entry) };
        }
        names
    }

    /// What the prompt of PowerShell tells, by sequences that it prints.
    #[cfg(windows)]
    #[derive(Default)]
    pub(super) struct ShellReport {
        /// That of the last OSC 9;9.
        pub(super) directory: Option<std::path::PathBuf>,
        /// Whether an Enter was typed since the last prompt that found no input waiting.
        pub(super) at_work: bool,
    }

    #[cfg(windows)]
    impl alacritty_terminal::vte::Perform for ShellReport {
        fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
            match params {
                [b"6973", b"prompt"] => self.at_work = false,
                [b"9", b"9", path @ ..] => {
                    // A `;` of the path split it. Some prompts put it in quotes.
                    let path = path.join(&b';');
                    let path = String::from_utf8_lossy(&path);
                    let path = std::path::PathBuf::from(path.trim_matches('"'));
                    if path.is_absolute() {
                        self.directory = Some(path);
                    }
                }
                _ => {}
            }
        }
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
