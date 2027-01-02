//! The Server: `ahi-cli server` in a HOME of its own, with the fake Agent of
//! `examples/fake_agent.rs`, spoken to over its socket as a window does.

mod common;

use std::io::{BufRead as _, BufReader, Write as _};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use ahi::client::{self, Client, Mismatch};
use ahi::config::AgentIcon;
#[cfg(windows)]
use ahi::config::Config;
use ahi::conversation::{ChoiceKind, Item, QuestionOutcome, Status, ToolStatus, TurnEnd};
#[cfg(windows)]
use ahi::language::Language;
#[cfg(windows)]
use ahi::machines;
use ahi::machines::Machine;
use ahi::picks::Picks;
use ahi::prompt::{Composed, Image, ImageKind, Picture, Prompt};
use ahi::protocol::{
    Choices, Closing, Ending, ListedAgent, PastConversation, ReadOnly, Request, VERSION,
};
use ahi::question::Answer;
#[cfg(unix)]
use ahi::registry::Space;
use ahi::registry::{Change, Registry, Session, SessionId, SpaceId, Tab, TerminalId};
use ahi::screen::{Color, Place, Size, Span};
#[cfg(unix)]
use ahi::screen::{Modes, Mouse, Report, Screen, Shape};
use ahi::socket::{UnixListener, UnixStream};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::fake;

/// What is typed into the shell of a Terminal: `sh`, or PowerShell on Windows.
fn in_shell<'a>(sh: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { sh }
}

/// How the shell names the exit status of the program before.
fn status() -> &'static str {
    in_shell("$?", "$LASTEXITCODE")
}

/// `path` with its links followed, and on Windows its short names in full.
fn real(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    path.canonicalize()
        .unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

/// A HOME, or an `APPDATA` on Windows, whose `config.toml` lists the fake Agent, with a notifier
/// that only writes down what it is asked to show. Dropping it stops its Server.
struct Home(tempfile::TempDir);

impl Home {
    fn new(scenario: &str) -> Self {
        // Short, as macOS limits the path of a socket to 104 bytes.
        #[cfg(unix)]
        let root = tempfile::tempdir_in("/tmp");
        // With a name beyond ASCII, as that of a user of Windows may be. In full, as the shell
        // says it: `TEMP` may have a short name in it.
        #[cfg(windows)]
        let root = {
            let temp = real(std::env::temp_dir());
            let temp = temp.to_str().unwrap().trim_start_matches(r"\\?\");
            tempfile::Builder::new().prefix("ahi-홈-").tempdir_in(temp)
        };
        Self::at(root.unwrap(), scenario)
    }

    fn at(root: tempfile::TempDir, scenario: &str) -> Self {
        let home = Self(root);
        std::fs::create_dir(home.directory()).unwrap();
        std::fs::create_dir(home.0.path().join("bin")).unwrap();
        // The one of macOS and the one of Linux. An argument a line.
        #[cfg(unix)]
        for name in ["osascript", "notify-send"] {
            let notifier = home.0.path().join("bin").join(name);
            std::fs::write(
                &notifier,
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >>\"$HOME/notified\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&notifier, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        home.play(scenario);
        // A prompt that the tests can tell from what the commands print.
        std::fs::write(home.0.path().join(".profile"), "PS1='$ '\n").unwrap();
        home
    }

    /// Whether the socket of a Server is there.
    fn has_socket(&self) -> bool {
        // Not `exists`, which Windows cannot tell of the file of a socket.
        let socket = self.directory().join(client::SOCKET);
        socket.symlink_metadata().is_ok()
    }

    /// Has the Agents that are started from now on play `scenario`.
    fn play(&self, scenario: &str) {
        let agent = fake(&self.directory(), scenario);
        let config = format!(
            "[[agents]]\nname = \"Fake\"\ncommand = {:?}\nargs = {:?}\n",
            agent.command, agent.args
        );
        std::fs::write(self.directory().join("config.toml"), config).unwrap();
    }

    /// That of ahi.
    fn directory(&self) -> PathBuf {
        let name = if cfg!(windows) { "ahi" } else { ".ahi" };
        self.0.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.program(env!("CARGO_BIN_EXE_ahi-cli"));
        command.args(args);
        command
    }

    /// `program`, run in this HOME.
    fn program(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var_os("PATH").unwrap();
        // So that an Agent runs this `ahi-cli`, not one that is installed.
        let built = std::path::Path::new(env!("CARGO_BIN_EXE_ahi-cli"));
        let ahead = [self.0.path().join("bin"), built.parent().unwrap().into()];
        let path = ahead.into_iter().chain(std::env::split_paths(&path));
        command
            .env("HOME", self.0.path())
            // The fake Kiro and ahi then use `.kiro` of this HOME, also on Windows, which takes the
            // home directory from no variable.
            .env("KIRO_HOME", self.0.path().join(".kiro"))
            .env("SHELL", "/bin/dash")
            .env("APPDATA", self.0.path())
            .env("PATH", std::env::join_paths(path).unwrap());
        command
    }

    #[cfg(unix)]
    /// The arguments of the notifier, once it has shown `text`.
    fn notified(&self, text: &str) -> Vec<String> {
        for _ in 0..1000 {
            let written = std::fs::read_to_string(self.0.path().join("notified"));
            let lines: Vec<String> = written
                .iter()
                .flat_map(|w| w.lines())
                .map(Into::into)
                .collect();
            if lines.iter().any(|line| line == text) {
                return lines;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("no notification of {text:?}")
    }

    fn window(&self) -> Window {
        let connected = client::connect(&self.directory(), &mut self.command(&["server"]));
        Window::of(connected.unwrap())
    }

    fn stop(&self) {
        let status = self.command(&["server", "stop"]).status().unwrap();
        assert!(status.success(), "{status}");
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.command(&["server", "stop"]).status();
    }
}

/// What a window holds.
struct Window {
    client: Client,
    registry: Registry,
}

impl Window {
    fn of((client, snapshot): (Client, ahi::protocol::Snapshot)) -> Self {
        assert_eq!(snapshot.problems, Vec::<String>::new());
        Self {
            client,
            registry: Registry::mirror(snapshot.spaces),
        }
    }

    /// The next change that the Server tells of.
    fn next(&mut self) -> Change {
        let message = smol::block_on(smol::future::or(
            async { self.client.messages().recv().await.ok() },
            async {
                smol::Timer::after(Duration::from_secs(20)).await;
                None
            },
        ));
        let message = message.unwrap_or_else(|| {
            let items: Vec<_> = self.sessions().map(|s| s.conversation.items()).collect();
            let screens: Vec<String> = self
                .registry
                .spaces()
                .iter()
                .flat_map(|s| &s.terminals)
                .map(|t| t.screen.text())
                .collect();
            panic!("no more messages, at {items:?} {screens:?}")
        });
        self.registry.follow(message)
    }

    fn open_session(&mut self, home: &Home) -> SessionId {
        self.open_session_as(home, "Fake")
    }

    fn open_session_as(&mut self, home: &Home, agent: &str) -> SessionId {
        let space = self.space(home.0.path());
        self.client.send(Request::OpenSession {
            space,
            agent: agent.into(),
            from: None,
        });
        loop {
            if let Change::SessionOpened { session, yours } = self.next() {
                assert!(yours);
                return session;
            }
        }
    }

    /// A new Terminal in the Space of the HOME of `home`.
    fn open_terminal(&mut self, home: &Home) -> TerminalId {
        let space = self.space(home.0.path());
        self.client
            .send(Request::OpenTerminal { space, from: None });
        self.terminal_opened()
    }

    /// The next Terminal, which this window asked for, once its shell has its prompt.
    fn terminal_opened(&mut self) -> TerminalId {
        loop {
            if let Change::TerminalOpened { terminal, yours } = self.next() {
                assert!(yours);
                self.until_prompt(terminal);
                return terminal;
            }
        }
    }

    /// The Space of `directory`, as a window that asks to add it is told.
    fn space(&mut self, directory: &Path) -> SpaceId {
        self.client.send(Request::AddSpace {
            directory: directory.into(),
        });
        loop {
            if let Change::SpaceAdded { space, yours: true } = self.next() {
                return space;
            }
        }
    }

    /// What is typed before the shell has its prompt shows ahead of it, and shifts the output
    /// onto the line of the prompt in a shell that does not edit lines, such as `dash`.
    fn until_prompt(&mut self, terminal: TerminalId) {
        // PowerShell ends its own with `>`.
        let prompt = if cfg!(windows) { '>' } else { '$' };
        self.until_screen(terminal, |screen| screen.contains(prompt));
    }

    fn type_in(&self, terminal: TerminalId, text: &str) {
        self.type_at(terminal, text, Size::default());
    }

    fn type_at(&self, terminal: TerminalId, text: &str, size: Size) {
        self.client.send(Request::Input {
            terminal,
            text: text.into(),
            size,
        });
    }

    fn screen(&self, terminal: TerminalId) -> String {
        self.registry.terminal(terminal).unwrap().screen.text()
    }

    fn spans(&self, terminal: TerminalId) -> impl Iterator<Item = &Span> {
        let screen = &self.registry.terminal(terminal).unwrap().screen;
        screen.rows.iter().flat_map(|row| &row.0)
    }

    fn until_screen(&mut self, terminal: TerminalId, reached: impl Fn(&str) -> bool) {
        while !reached(&self.screen(terminal)) {
            self.next();
        }
    }

    fn prompt(&self, session: SessionId, text: &str) {
        let prompt = text.into();
        self.client.send(Request::Prompt { session, prompt });
    }

    fn prompt_with(&self, session: SessionId, text: &str, images: &[Picture]) {
        let prompt = composed(text, images);
        self.client.send(Request::Prompt { session, prompt });
    }

    /// Until the Server gives back a prompt that it did not take, or that is to be edited. Returns
    /// it with what the Server said was wrong before it.
    fn given_back(&mut self) -> (Vec<String>, Composed) {
        let mut problems = Vec::new();
        loop {
            match self.next() {
                Change::Problem(problem) => problems.push(problem),
                Change::Unsent { prompt, .. } => return (problems, prompt),
                _ => {}
            }
        }
    }

    /// The image of the Session as the Server gives it to a window.
    fn fetch(&mut self, session: SessionId, file: &str) -> Option<Picture> {
        let file = file.to_owned();
        self.client.send(Request::Image { session, file });
        loop {
            if let Change::Image { picture, .. } = self.next() {
                return picture;
            }
        }
    }

    fn until(&mut self, id: SessionId, reached: impl Fn(&Session) -> bool) {
        while !reached(self.session(id)) {
            self.next();
        }
    }

    fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.registry.spaces().iter().flat_map(|s| &s.sessions)
    }

    fn session(&self, id: SessionId) -> &Session {
        self.registry.session(id).unwrap()
    }

    fn items(&self, id: SessionId) -> &[Item] {
        self.session(id).conversation.items()
    }

    fn status(&self, id: SessionId) -> Status {
        self.session(id).conversation.status()
    }

    fn queued(&self, id: SessionId) -> Vec<String> {
        queued(self.session(id)).map(str::to_owned).collect()
    }

    /// As [`Window::until`], from before it holds the Session.
    fn until_queued(&mut self, id: SessionId, texts: &[&str]) {
        while self
            .registry
            .session(id)
            .is_none_or(|s| !queued(s).eq(texts.iter().copied()))
        {
            self.next();
        }
    }
}

/// The texts of the Queued Prompts.
fn queued(session: &Session) -> impl Iterator<Item = &str> {
    session
        .queue
        .prompts
        .iter()
        .map(|queued| queued.prompt.text.as_str())
}

fn user(text: &str) -> Item {
    Item::User(text.into())
}

fn reply(text: &str, ended: bool) -> Item {
    Item::Reply {
        text: text.into(),
        ended,
    }
}

fn done(session: &Session) -> bool {
    session.conversation.status() == Status::Done
}

#[cfg(windows)]
fn is_running(pid: &str) -> bool {
    let filter = format!("PID eq {pid}");
    let output = Command::new("tasklist")
        .args(["/NH", "/FI", &filter])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .any(|word| word == pid)
}

/// Whether the process is there, and not only waiting to be reaped.
#[cfg(unix)]
fn is_running(pid: &str) -> bool {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&output.stdout);
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

#[test]
#[cfg(unix)] // Windows has no signal to block.
fn the_commands_of_an_agent_end_though_the_server_was_started_with_signals_blocked() {
    const RUNS: usize = 20;
    let home = Home::new(&format!(
        "[{}]",
        [r#"{"ahi": ["--version"]}"#; RUNS].join(", ")
    ));
    let mut server = home.command(&["server"]);
    // As the thread of the window that starts it on macOS, whose mask it inherits.
    // SAFETY: only calls what may be called between fork and exec.
    unsafe {
        server.pre_exec(|| {
            let mut all = std::mem::zeroed();
            libc::sigfillset(&mut all);
            libc::sigprocmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut window = Window::of(client::connect(&home.directory(), &mut server).unwrap());
    let id = window.open_session(&home);

    window.prompt(id, "go");

    window.until(id, done);
    let version = format!("ahi-cli {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(window.reply_of(id), version.repeat(RUNS));
}

#[test]
fn a_session_goes_on_while_its_window_is_closed() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 1000}, {"reply": "lo"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2);
    window.client.close();

    let mut window = home.window();

    assert_eq!(window.items(id), [user("hi"), reply("Hel", false)]);
    assert_eq!(window.status(id), Status::Working);
    window.until(id, done);
    assert_eq!(window.items(id), [user("hi"), reply("Hello", true)]);

    window.client.close();
    let window = home.window();
    assert_eq!(window.items(id), [user("hi"), reply("Hello", true)]);
}

fn prompted_pid(window: &mut Window, id: SessionId) -> String {
    window.prompt(id, "pid");
    window.until(id, |s| s.conversation.items().len() == 2);
    match &window.items(id)[1] {
        Item::Reply { text, .. } => text.clone(),
        item => panic!("{item:?}"),
    }
}

/// The ids and outcomes of the Sessions that the last `ahi-cli wait` of the last Reply printed.
fn told(window: &Window, parent: SessionId) -> Vec<(String, serde_json::Value)> {
    let printed = last_printed(window.reply_of(parent));
    let sessions = printed["sessions"].as_array();
    let sessions = sessions.unwrap_or_else(|| panic!("{printed}")).iter();
    sessions
        .map(|s| (s["id"].as_str().unwrap().to_owned(), s["outcome"].clone()))
        .collect()
}

/// Prompts `id` and waits for the end of the turn that it starts.
fn turn_of(window: &mut Window, id: SessionId, text: &str) {
    let before = window.items(id).len();
    window.prompt(id, text);
    window.until(id, |s| s.conversation.items().len() > before + 1 && done(s));
}

#[test]
fn ahi_wait_without_ids_tells_of_a_closed_child_once() {
    let home = Home::new(&format!(
        r#"[{{"load_session": []}}, {START},
            {{"when": ["all", [{{"ahi": ["wait"]}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(_, _), (child, to)] = parent_and_child(&mut window, &home);
    window.client.send(Request::Close { session: child });
    // Still untold after a restart.
    home.stop();
    home.play(&format!(
        r#"[{{"load_session": []}},
            {{"when": ["all", [{{"ahi": ["wait"]}}]]}},
            {{"when": ["one", [{{"ahi": ["wait", "{to}"]}}]]}},
            {{"when": ["more", [{{"ahi": ["start", "long"]}}, {{"ahi": ["wait", "--timeout", "1"]}}]]}},
            {{"when": ["long", [{{"wait": 60000}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let parent_now = window.registry.latest().unwrap();
    assert_eq!(window.items(parent_now)[0], user("go"));

    turn_of(&mut window, parent_now, "all");
    assert_eq!(
        told(&window, parent_now),
        [(to.clone(), "completed".into())]
    );

    // Told, so not again without ids, also after a restart.
    home.stop();
    let mut window = home.window();
    let parent = window.registry.latest().unwrap();
    turn_of(&mut window, parent, "all");
    let said = window.reply_of(parent);
    assert!(said.contains("no Child Session"), "{said}");

    // By its id it is.
    turn_of(&mut window, parent, "one");
    assert_eq!(told(&window, parent), [(to.clone(), "completed".into())]);

    // And one that goes on is waited for without it.
    turn_of(&mut window, parent, "more");
    let printed = last_printed(window.reply_of(parent));
    assert_eq!(printed["reason"], "timeout", "{printed}");
    assert_eq!(told(&window, parent).len(), 1, "{printed}");
}

#[test]
fn ahi_wait_gives_the_reply_of_a_child_that_closed_before_a_restart() {
    let home = Home::new(
        r#"[{"load_session": []},
            {"when": ["go", [{"ahi": ["start", "task"]}]]},
            {"when": ["task", [{"reply": "quick"}]]},
            {"when": ["all", [{"ahi": ["wait"]}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    window.until_closed(child);
    window.until(parent, done);
    home.stop();
    let mut window = home.window();
    let parent = window.registry.latest().unwrap();

    turn_of(&mut window, parent, "all");

    let printed = last_printed(window.reply_of(parent));
    assert_eq!(printed["sessions"][0]["reply"], "quick", "{printed}");
}

#[test]
fn a_wait_by_id_of_another_session_leaves_a_child_for_its_parent_to_be_told_of() {
    let home = Home::new(&format!(
        r#"[{START},
            {{"when": ["all", [{{"ahi": ["wait"]}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(parent, _), (child, to)] = parent_and_child(&mut window, &home);
    home.play(&format!(r#"[{{"ahi": ["wait", "{to}"]}}]"#));
    let other = window.open_session(&home);
    turn_of(&mut window, other, "one");
    assert_eq!(told(&window, other), [(to.clone(), "completed".into())]);
    window.client.send(Request::Close { session: child });

    turn_of(&mut window, parent, "all");
    assert_eq!(told(&window, parent), [(to, "completed".into())]);
}

#[test]
fn ahi_wait_tells_of_a_child_closed_in_its_turn_as_cancelled() {
    let home = Home::new(&format!(
        r#"[{START},
            {{"when": ["long", [{{"wait": 60000}}]]}},
            {{"when": ["all", [{{"ahi": ["wait"]}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(parent, _), (child, to)] = parent_and_child(&mut window, &home);
    // Told of the turn that ended, and then of the one that the closing ends.
    turn_of(&mut window, parent, "all");
    window.prompt(child, "long");
    window.until(child, |s| s.conversation.status() == Status::Working);
    window.client.send(Request::Close { session: child });

    turn_of(&mut window, parent, "all");
    assert_eq!(told(&window, parent), [(to, "cancelled".into())]);
}

#[test]
fn ahi_wait_tells_of_a_turn_cut_off_by_a_server_stop_as_cancelled() {
    let home = Home::new(&format!(
        r#"[{{"load_session": []}}, {START},
            {{"when": ["long", [{{"wait": 60000}}]]}},
            {{"when": ["all", [{{"ahi": ["wait"]}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(parent, _), (child, to)] = parent_and_child(&mut window, &home);
    // Told of the turn that ended, so that only the one cut off is yet to be told.
    turn_of(&mut window, parent, "all");
    window.prompt(child, "long");
    window.until(child, |s| s.conversation.status() == Status::Working);
    home.stop();

    let mut window = home.window();
    let child = window.sessions().find(|s| s.parent.is_some()).unwrap().id;
    window.client.send(Request::Close { session: child });
    window.until_closed(child);
    let parent = window.registry.latest().unwrap();
    turn_of(&mut window, parent, "all");

    assert_eq!(told(&window, parent), [(to, "cancelled".into())]);
}

#[test]
fn a_session_of_a_killed_server_is_restored_with_its_turn_closed() {
    let home = Home::new(
        r#"[
            {"load_session": []},
            {"reply": "Hel"},
            {"tool": {"toolCallId": "1", "title": "ls", "status": "in_progress"}},
            {"wait": 60000}
        ]"#,
    );
    let mut server = home.command(&["server"]).spawn().unwrap();
    // So that the window attaches to this one and starts none.
    while !home.has_socket() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 3);
    // Longer than a change waits to be saved.
    std::thread::sleep(Duration::from_secs(1));

    server.kill().unwrap();
    server.wait().unwrap();

    // The window that was open holds the turn as over once it hears no more.
    while let Ok(message) = window.client.messages().recv_blocking() {
        window.registry.follow(message);
    }
    window.registry.close_turns();
    assert_eq!(window.status(id), Status::Done);
    assert_eq!(window.items(id)[1], reply("Hel", true));
    assert!(
        matches!(&window.items(id)[2], Item::ToolCall(call) if call.status == ToolStatus::Stopped)
    );

    home.play(r#"[{"load_session": []}, {"reply": "again"}]"#);
    let mut window = home.window();

    let id = window.registry.latest().unwrap();
    assert_eq!(window.status(id), Status::Idle);
    assert_eq!(window.items(id)[1], reply("Hel", true));
    assert!(
        matches!(&window.items(id)[2], Item::ToolCall(call) if call.status == ToolStatus::Stopped)
    );
    assert_eq!(window.session(id).read_only, None);
    // The first prompt for it starts its Agent again.
    window.prompt(id, "on");
    window.until(id, |s| s.conversation.items().len() == 5 && done(s));
    assert_eq!(window.items(id)[4], reply("again", true));
}

#[test]
fn stopping_the_server_ends_every_agent() {
    let home = Home::new(r#"["pid", {"wait": 60000}]"#);
    let mut window = home.window();
    let pids: Vec<String> = (0..2)
        .map(|_| {
            let id = window.open_session(&home);
            prompted_pid(&mut window, id)
        })
        .collect();
    assert!(pids.iter().all(|pid| is_running(pid)));

    home.stop();

    // Reaping a killed process takes a moment.
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !pids.iter().any(|pid| is_running(pid))
    });
    assert!(gone, "{pids:?} are still running");
    assert!(!home.has_socket());
    // Saved, and the Agent could not load its session.
    let window = home.window();
    assert_eq!(window.sessions().count(), 2);
    for session in window.sessions() {
        assert_eq!(session.read_only, Some(ReadOnly::AgentCannotContinue));
        assert_eq!(session.conversation.status(), Status::Idle);
    }
}

#[test]
fn stopping_the_server_ends_what_its_agents_started() {
    let home = Home::new(r#"["spawn", {"wait": 60000}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 2);
    let Item::Reply { text: pid, .. } = window.items(id)[1].clone() else {
        panic!("{:?}", window.items(id))
    };
    assert!(is_running(&pid));

    home.stop();

    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !is_running(&pid)
    });
    assert!(gone, "{pid} is still running");
}

#[test]
fn closing_a_session_ends_what_its_agent_started() {
    let home = Home::new(r#"["spawn", {"wait": 60000}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 2);
    let Item::Reply { text: pid, .. } = window.items(id)[1].clone() else {
        panic!("{:?}", window.items(id))
    };
    assert!(is_running(&pid));

    window.close(id);

    let gone = (0..500).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !is_running(&pid)
    });
    assert!(gone, "{pid} is still running");
}

/// The number that the Terminal shows after `pid=`.
#[cfg(windows)]
fn printed_pid(window: &mut Window, id: TerminalId) -> String {
    let printed = |screen: &str| {
        let line = screen.lines().find_map(|line| line.strip_prefix("pid="));
        line.filter(|pid| pid.parse::<u32>().is_ok())
            .map(str::to_owned)
    };
    window.until_screen(id, |screen| printed(screen).is_some());
    printed(&window.screen(id)).unwrap()
}

#[cfg(windows)] // Elsewhere nothing of the Server holds on to it.
#[test]
fn a_program_with_a_window_of_its_own_outlives_the_server() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    window.type_in(
        id,
        "$p = Start-Process notepad -PassThru; echo pid=$($p.Id)\r",
    );
    let pid = printed_pid(&mut window, id);
    assert!(is_running(&pid));

    home.stop();

    thread::sleep(Duration::from_secs(2));
    let alive = is_running(&pid);
    let _ = Command::new("taskkill").args(["/F", "/PID", &pid]).output();
    assert!(alive, "{pid} ended with the Server");
}

#[cfg(windows)] // Elsewhere what an Agent or a shell starts is not ended with a killed Server.
#[test]
fn a_killed_server_leaves_nothing_of_its_agents_and_terminals() {
    // An Agent that has started a program, and one that goes on though its input closes.
    let home = Home::new(r#"["spawn", {"wait": 60000}]"#);
    let file = home.0.path().join("deaf.pid");
    let script = format!(
        "Set-Content -LiteralPath '{}' -Value $PID; Start-Sleep 60",
        file.display()
    );
    let config = home.directory().join("config.toml");
    let mut agents = std::fs::read_to_string(&config).unwrap();
    agents.push_str(&format!(
        "[[agents]]\nname = \"Deaf\"\ncommand = \"powershell\"\n\
         args = [\"-NoProfile\", \"-Command\", {script:?}]\n"
    ));
    std::fs::write(&config, agents).unwrap();
    let mut server = home.command(&["server"]).spawn().unwrap();
    while !home.has_socket() {
        thread::sleep(Duration::from_millis(10));
    }
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 2);
    let Item::Reply { text: spawned, .. } = window.items(id)[1].clone() else {
        panic!("{:?}", window.items(id))
    };
    window.open_session_as(&home, "Deaf");
    let started = || {
        let text = std::fs::read_to_string(&file).ok()?;
        text.ends_with('\n').then(|| text.trim().to_owned())
    };
    while started().is_none() {
        thread::sleep(Duration::from_millis(50));
    }
    let deaf = started().unwrap();
    let terminal = window.open_terminal(&home);
    let shell = shell_pid(&mut window, terminal);
    window.type_in(
        terminal,
        "clear; $p = Start-Process ping '-n 60 127.0.0.1' -NoNewWindow -PassThru; \
         echo pid=$($p.Id)\r",
    );
    window.until_screen(terminal, |screen| !screen.contains(&format!("pid={shell}")));
    let console = printed_pid(&mut window, terminal);
    let pids = [
        ("what an Agent started", spawned),
        ("an Agent that reads no input", deaf),
        ("the shell", shell),
        ("a console program of the shell", console),
    ];
    for (what, pid) in &pids {
        assert!(is_running(pid), "{what} is not running");
    }

    server.kill().unwrap();
    server.wait().unwrap();

    for _ in 0..200 {
        if pids.iter().any(|(_, pid)| is_running(pid)) {
            thread::sleep(Duration::from_millis(100));
        }
    }
    let left: Vec<&str> = pids
        .iter()
        .filter(|(_, pid)| is_running(pid))
        .map(|(what, pid)| {
            let _ = Command::new("taskkill").args(["/F", "/PID", pid]).output();
            *what
        })
        .collect();
    assert_eq!(left, Vec::<&str>::new());
}

/// As a window that started it and is gone, and as whoever reads what a command prints: the Server
/// is to hold neither.
#[test]
fn the_server_outlives_what_started_it_and_holds_none_of_its_pipes() {
    let home = Home::new("[]");
    let mut connect = home.command(&["connect"]);
    let (ended, output) = std::sync::mpsc::channel();
    // It starts the Server, and ends as its input does.
    thread::spawn(move || ended.send(connect.stdin(Stdio::null()).output()));

    let output = output.recv_timeout(Duration::from_secs(30));

    let output = output.expect("the Server holds a pipe of `ahi-cli connect`");
    assert!(output.unwrap().status.success());
    // One that cannot be started, so that only the one that runs can answer.
    let mut none = Command::new("no-such-server");
    Window::of(client::connect(&home.directory(), &mut none).unwrap());
}

#[test]
fn stopping_a_server_that_does_not_run_does_nothing() {
    Home::new("[]").stop();
}

#[cfg(unix)] // Windows has no mode: see the test of the ACL.
#[test]
fn no_other_user_can_reach_the_socket() {
    let home = Home::new("[]");
    home.window().client.close();

    let socket = home.directory().join(client::SOCKET);
    let mode = std::fs::metadata(socket).unwrap().permissions().mode();

    assert_eq!(mode & 0o777, 0o600);
}

/// The socket is in `%APPDATA%\ahi` and has what that gives it, so this one is there too.
#[cfg(windows)]
#[test]
fn no_other_user_can_reach_the_socket() {
    let appdata = std::env::var_os("APPDATA").unwrap();
    let root = tempfile::Builder::new()
        .prefix("ahi-test-")
        .tempdir_in(appdata)
        .unwrap();
    let home = Home::at(root, "[]");
    home.window().client.close();

    let said = |command: &mut Command| {
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).to_lowercase()
    };
    let acl = said(
        Command::new("icacls")
            .arg(client::SOCKET)
            .current_dir(home.directory()),
    );
    let user = said(&mut Command::new("whoami"));

    // A line for each who may, of which the first starts with the file.
    let allowed: Vec<&str> = acl
        .lines()
        .map(|line| line.trim_start_matches(client::SOCKET).trim())
        .filter_map(|line| line.split_once(":(").map(|(who, _)| who))
        .collect();
    assert!(allowed.contains(&user.trim()), "{acl}");
    for who in allowed {
        assert!(
            [
                user.trim(),
                r"nt authority\system",
                r"builtin\administrators"
            ]
            .contains(&who),
            "{who} may reach the socket: {acl}"
        );
    }
}

#[test]
fn a_permission_request_waits_for_a_window_to_answer_it() {
    let home = Home::new(
        r#"[{"permission": {"toolCall": {"toolCallId": "1", "title": "rm a"}, "options": [
            {"optionId": "once", "name": "Allow", "kind": "allow_once"}
        ]}}]"#,
    );
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    while window.next() != Change::NeedsYou(id) {}
    window.client.close();

    let mut window = home.window();
    let pending = window
        .session(id)
        .conversation
        .pending_permission()
        .unwrap();
    let choice = pending.choice(ChoiceKind::AllowOnce).unwrap().id.clone();
    window.client.send(Request::Answer {
        session: id,
        request: pending.id,
        choice,
    });
    window.until(id, done);

    assert_eq!(window.items(id).last(), Some(&reply("once", true)));
}

#[cfg(unix)] // Windows has no notifier for the Server.
#[test]
fn the_server_notifies_of_a_session_that_needs_the_user_only_while_no_window_is_attached() {
    let home = Home::new(
        r#"[{"wait": 500}, {"permission": {"toolCall": {"toolCallId": "1", "title": "rm a"}, "options": [
            {"optionId": "once", "name": "Allow", "kind": "allow_once"}
        ]}}]"#,
    );
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"ko\"\n{agents}")).unwrap();

    // The window tells of this one itself.
    let mut window = home.window();
    let watched = window.open_session(&home);
    window.prompt(watched, "watched");
    while window.next() != Change::NeedsYou(watched) {}

    let unwatched = window.open_session(&home);
    let title = r#"-e "quoted" $(title)"#;
    window.prompt(unwatched, title);
    window.until(unwatched, |s| s.conversation.items().len() == 1);
    window.client.close();
    // Connected and saying nothing, as a client that is no window.
    let _other = UnixStream::connect(home.directory().join(client::SOCKET)).unwrap();

    let arguments = home.notified(&format!("확인 필요: {title}"));

    // The Space is at home.
    assert!(arguments.ends_with(&["~".into(), format!("확인 필요: {title}")]));
    assert!(
        !arguments
            .iter()
            .any(|argument| argument.contains("watched"))
    );
}

impl Window {
    /// The next turn that the Server tells is over: of which Session, and whether it failed.
    fn turn_over(&mut self) -> (SessionId, bool) {
        loop {
            if let Change::TurnOver { session, failed } = self.next() {
                return (session, failed);
            }
        }
    }
}

#[test]
#[cfg(unix)] // Windows has no notifier for the Server.
fn the_server_notifies_of_a_turn_that_is_over_only_while_no_window_is_attached() {
    let home = Home::new(
        r#"[
            {"when": ["watched broken", [{"fail": "boom"}]]},
            {"when": ["fine", [{"await_file": "fine"}, {"wait": 500}]]},
            {"when": ["broken", [{"await_file": "broken"}, {"fail": "boom"}]]}
        ]"#,
    );
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"ko\"\n{agents}")).unwrap();

    // The window tells of these itself.
    let mut window = home.window();
    for (text, failed) in [("watched", false), ("watched broken", true)] {
        let session = window.open_session(&home);
        window.prompt(session, text);
        assert_eq!(window.turn_over(), (session, failed));
    }

    for text in ["fine", "broken"] {
        let session = window.open_session(&home);
        window.prompt(session, text);
        window.until(session, |s| s.conversation.items().len() == 1);
    }
    window.client.close();

    std::fs::write(home.0.path().join("fine"), "").unwrap();
    let arguments = home.notified("완료: fine");
    // The Space is at home.
    assert!(arguments.ends_with(&["~".into(), "완료: fine".into()]));

    std::fs::write(&config, format!("language = \"en\"\n{agents}")).unwrap();
    std::fs::write(home.0.path().join("broken"), "").unwrap();
    let arguments = home.notified("Failed: broken");
    assert!(
        !arguments
            .iter()
            .any(|argument| argument.contains("watched"))
    );
}

#[test]
fn a_turn_with_queued_prompts_after_it_is_not_told_of_as_over() {
    let home = Home::new(r#"[{"await_file": "shown"}, "prompt"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt(id, "two");
    window.until(id, |s| queued(s).eq(["two"]));

    std::fs::write(home.0.path().join("shown"), "").unwrap();

    assert_eq!(window.turn_over(), (id, false));
    assert_eq!(window.items(id).last(), Some(&reply("two", true)));
    // Told once: the next is that of a later turn.
    window.prompt(id, "three");
    assert_eq!(window.turn_over(), (id, false));
    assert_eq!(window.items(id).last(), Some(&reply("three", true)));
}

#[test]
fn a_cancelled_turn_a_child_and_a_loaded_history_are_not_told_of_as_over() {
    let home = Home::new(
        r#"[
            {"load_session": [{"said": "Fix it"}, {"reply": "Fixed."}]},
            {"when": ["stop", [{"wait": 60000}]]},
            {"when": ["quit", ["cancelled"]]},
            {"when": ["go", [{"ahi": ["start", "child"]}, {"ahi": ["wait"]}]]},
            {"when": ["fine", [{"reply": "ok"}]]}
        ]"#,
    );
    let mut window = home.window();
    let id = window.open_session(&home);
    let ok = reply("ok", true);

    // By the user, then by the Agent itself.
    for text in ["stop", "quit"] {
        window.prompt(id, text);
        if text == "stop" {
            window.client.send(Request::Cancel { session: id });
        }
        window.until(id, |s| s.conversation.turn_end == Some(TurnEnd::Cancelled));
        window.prompt(id, "fine");
        assert_eq!(window.turn_over(), (id, false));
        assert_eq!(window.items(id).last(), Some(&ok), "after {text}");
    }

    // The turn of the Child is over before that of its Parent.
    window.prompt(id, "go");
    assert_eq!(window.turn_over(), (id, false));

    let resumed = resume_in_place(&mut window, id, "outside-1");
    window.until(resumed, |s| s.conversation.status() == Status::Idle);
    window.prompt(resumed, "fine");
    assert_eq!(window.turn_over(), (resumed, false));
    assert_eq!(window.items(resumed).last(), Some(&ok));
}

#[test]
fn every_window_sees_a_session_and_a_prompt_during_its_turn_waits_for_its_end() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 300}, {"reply": "lo"}]"#);
    let mut first = home.window();
    let mut second = home.window();
    let id = first.open_session(&home);
    assert!(matches!(
        second.next(),
        Change::SpaceAdded { yours: false, .. }
    ));
    assert_eq!(
        second.next(),
        Change::SessionOpened {
            session: id,
            yours: false
        }
    );

    first.prompt(id, "one");
    second.prompt(id, "two");

    for window in [&mut first, &mut second] {
        window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    }
    let items = first.items(id).to_vec();
    // Whichever of the two the Server took first.
    assert!([user("one"), user("two")].contains(&items[0]), "{items:?}");
    assert!([user("one"), user("two")].contains(&items[2]), "{items:?}");
    assert_ne!(items[0], items[2]);
    for window in [first, second] {
        assert_eq!(home.window().items(id), items);
        window.client.close();
    }
}

#[test]
fn a_prompt_during_a_turn_waits_in_every_window_and_goes_out_without_any() {
    let home = Home::new(r#"[{"await_file": "shown"}, "prompt"]"#);
    let mut window = home.window();
    let mut second = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");

    window.prompt(id, "two");

    window.until(id, |s| queued(s).eq(["two"]));
    second.until_queued(id, &["two"]);
    assert_eq!(home.window().queued(id), ["two"]);
    assert_eq!(window.items(id), [user("one")]);
    window.client.close();
    second.client.close();
    std::fs::write(home.0.path().join("shown"), "").unwrap();

    let mut window = home.window();
    window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(
        window.items(id),
        [
            user("one"),
            reply("one", true),
            user("two"),
            reply("two", true)
        ]
    );
    assert_eq!(window.queued(id), [""; 0]);
}

#[test]
fn queued_prompts_go_out_as_one_turn_and_a_command_alone() {
    let home =
        Home::new(r#"[{"commands": [["compact", "Compact"]]}, {"await_file": "shown"}, "prompt"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.until(id, |s| !s.conversation.commands().is_empty());
    window.prompt(id, "one");

    // "/nothing" names no Command of the Agent.
    for text in ["a", "/nothing", "/compact now", "/compact", "b", "c"] {
        window.prompt(id, text);
    }
    window.until(id, |s| queued(s).count() == 6);
    std::fs::write(home.0.path().join("shown"), "").unwrap();
    window.until(id, |s| s.conversation.items().len() == 10 && done(s));

    let turns = ["one", "a\n\n/nothing", "/compact now", "/compact", "b\n\nc"];
    let expected: Vec<Item> = turns
        .into_iter()
        .flat_map(|turn| [user(turn), reply(turn, true)])
        .collect();
    assert_eq!(window.items(id), expected);
}

#[test]
fn a_cancelled_or_failed_turn_holds_the_queue_until_the_next_prompt() {
    let home = Home::new(
        r#"[{"load_session": []},
            {"when": ["cancel", [{"wait": 60000}]]},
            {"when": ["fail", [{"await_file": "shown"}, {"fail": "boom"}]]},
            "prompt"]"#,
    );
    let mut window = home.window();
    let id = window.open_session(&home);

    for turn in ["cancel", "fail"] {
        let before = window.items(id).len();
        window.prompt(id, turn);
        window.prompt(id, "two");
        window.until(id, |s| queued(s).eq(["two"]));
        if turn == "cancel" {
            window.client.send(Request::Cancel { session: id });
        } else {
            std::fs::write(home.0.path().join("shown"), "").unwrap();
        }
        window.until(id, |s| s.queue.held && done(s));
        window.settled(&home);
        assert!(!window.items(id)[before..].contains(&user("two")));
        assert_eq!(window.queued(id), ["two"]);

        window.prompt(id, "three");

        let sent = reply("two\n\nthree", true);
        window.until(id, |s| {
            s.conversation.items()[before..].contains(&sent) && done(s)
        });
        let items = window.items(id);
        assert_eq!(items[items.len() - 2..], [user("two\n\nthree"), sent]);
        assert_eq!(window.queued(id), [""; 0]);
        assert!(!window.session(id).queue.held);
    }
}

#[test]
fn a_prompt_sent_right_after_a_cancel_goes_out_once_the_cancelled_turn_is_over() {
    let home = Home::new(
        r#"[{"load_session": []},
            {"when": ["cancel", ["await_cancel", {"await_file": "stopped"}]]},
            "prompt"]"#,
    );
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "cancel");
    window.prompt(id, "two");

    window.client.send(Request::Cancel { session: id });
    window.prompt(id, "three");
    window.until(id, |s| queued(s).eq(["two", "three"]) && !s.queue.held);
    std::fs::write(home.0.path().join("stopped"), "").unwrap();

    let sent = reply("two\n\nthree", true);
    window.until(id, |s| s.conversation.items().contains(&sent) && done(s));
    assert_eq!(window.queued(id), [""; 0]);
}

#[test]
fn a_turn_that_its_agent_cancels_by_itself_holds_the_queue() {
    let home = Home::new(r#"[{"load_session": []}, {"await_file": "shown"}, "cancelled"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt(id, "two");
    window.until(id, |s| queued(s).eq(["two"]));

    std::fs::write(home.0.path().join("shown"), "").unwrap();

    window.until(id, |s| s.queue.held && done(s));
    assert_eq!(window.queued(id), ["two"]);
}

#[test]
fn a_prompt_that_no_agent_can_take_comes_back_and_leaves_the_queue_held() {
    let home = Home::new(r#"[{"load_session": []}, {"await_file": "shown"}, {"exit": 3}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt(id, "two");
    window.until(id, |s| queued(s).eq(["two"]));
    std::fs::write(home.0.path().join("shown"), "").unwrap();
    window.until(id, |s| s.queue.held);
    std::fs::write(home.directory().join("config.toml"), "agents = []\n").unwrap();

    window.prompt(id, "three");

    let unsent = Change::Unsent {
        session: id,
        prompt: "three".into(),
    };
    while window.next() != unsent {}
    assert_eq!(window.queued(id), ["two"]);
    assert!(window.session(id).queue.held);
}

#[test]
fn held_prompts_go_out_at_once_when_sent_on() {
    let home = Home::new(r#"[{"when": ["cancel", [{"wait": 60000}]]}, "prompt"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "cancel");
    window.prompt(id, "two");
    window.client.send(Request::Cancel { session: id });
    window.until(id, |s| s.queue.held && done(s));

    window.client.send(Request::SendQueued { session: id });
    // A second press before the windows hear of the first sends nothing twice.
    window.client.send(Request::SendQueued { session: id });

    window.until(id, |s| {
        s.conversation.items().contains(&reply("two", true)) && done(s)
    });
    window.settled(&home);
    let items = window.items(id);
    let turns = [
        user("cancel"),
        reply("cancelled", true),
        user("two"),
        reply("two", true),
    ];
    assert_eq!(items, turns);
    assert_eq!(window.queued(id), [""; 0]);
}

#[test]
fn queued_prompts_are_held_after_a_server_stop_and_keep_their_own_ids() {
    let home =
        Home::new(r#"[{"load_session": []}, {"when": ["long", [{"wait": 60000}]]}, "prompt"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "long");
    window.prompt(id, "two");
    window.until(id, |s| queued(s).eq(["two"]));
    home.stop();

    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    assert_eq!(window.queued(id), ["two"]);
    assert!(window.session(id).queue.held);

    // One queued now, here in another Session, has an id of its own.
    let other = window.open_session(&home);
    window.prompt(other, "long");
    window.prompt(other, "three");
    window.until(other, |s| queued(s).eq(["three"]));
    let first_id = |id| window.session(id).queue.prompts[0].id;
    assert_ne!(first_id(other), first_id(id));
}

#[test]
fn queued_prompts_of_a_killed_server_are_restored_held_and_can_be_sent_on() {
    let home = Home::new(r#"[{"load_session": []}, {"wait": 60000}]"#);
    let mut server = home.command(&["server"]).spawn().unwrap();
    // So that the window attaches to this one and starts none.
    while !home.has_socket() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt(id, "two");
    window.until(id, |s| queued(s).eq(["two"]));
    // Longer than a change waits to be saved.
    std::thread::sleep(Duration::from_secs(1));
    server.kill().unwrap();
    server.wait().unwrap();

    home.play(r#"[{"load_session": []}, "prompt"]"#);
    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    assert_eq!(window.queued(id), ["two"]);
    assert!(window.session(id).queue.held);

    // The Agent is started again for it.
    window.client.send(Request::SendQueued { session: id });

    window.until(id, |s| {
        s.conversation.items().contains(&reply("two", true)) && done(s)
    });
    assert_eq!(window.queued(id), [""; 0]);
    home.stop();
    assert_eq!(home.window().queued(id), [""; 0]);
}

#[test]
fn a_held_command_goes_out_alone_before_the_restarted_agent_lists_it() {
    let scenario = r#"[{"load_session": []}, {"commands": [["compact", "Compact"]]}, {"when": ["long", [{"wait": 60000}]]}, "prompt"]"#;
    // Sent on by the button, or by a new prompt behind the held ones.
    for (held, new, turns) in [
        (&["one", "/compact"][..], None, &["one", "/compact"][..]),
        (&["/compact", "after"], None, &["/compact", "after"]),
        (&["one"], Some("/compact"), &["one", "/compact"]),
        (&["/compact"], Some("after"), &["/compact", "after"]),
    ] {
        let home = Home::new(scenario);
        let mut window = home.window();
        let id = window.open_session(&home);
        window.prompt(id, "long");
        for text in held {
            window.prompt(id, text);
        }
        window.until(id, |s| queued(s).eq(held.iter().copied()));
        home.stop();
        let mut window = home.window();
        let id = window.registry.latest().unwrap();

        match new {
            Some(text) => window.prompt(id, text),
            None => window.client.send(Request::SendQueued { session: id }),
        }

        let last = reply(turns[turns.len() - 1], true);
        window.until(id, |s| s.conversation.items().contains(&last) && done(s));
        let sent: Vec<&Item> = window
            .items(id)
            .iter()
            .filter(|item| matches!(item, Item::User(prompt) if prompt.text != "long"))
            .collect();
        let expected: Vec<Item> = turns.iter().map(|turn| user(turn)).collect();
        assert_eq!(sent, expected.iter().collect::<Vec<_>>());
    }
}

#[test]
fn held_prompts_stay_held_when_no_agent_can_take_them_and_the_user_is_told_why() {
    let home = Home::new(r#"[{"load_session": []}, {"await_file": "never"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt(id, "two");
    window.until(id, |s| queued(s).eq(["two"]));
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    std::fs::write(home.directory().join("config.toml"), "agents = []\n").unwrap();

    window.client.send(Request::SendQueued { session: id });

    while !matches!(window.next(), Change::Problem(why) if why.contains("Fake")) {}
    window.settled(&home);
    assert_eq!(window.queued(id), ["two"]);
    assert!(window.session(id).queue.held);
}

#[test]
fn a_queued_prompt_is_deleted_or_returns_to_the_window_that_edits_it() {
    let home = Home::new(r#"[{"await_file": "shown"}, "prompt"]"#);
    let mut window = home.window();
    let mut second = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    for text in ["two", "three", "four"] {
        window.prompt(id, text);
    }
    window.until(id, |s| queued(s).count() == 3);
    let ids: Vec<u64> = window
        .session(id)
        .queue
        .prompts
        .iter()
        .map(|p| p.id)
        .collect();
    let unqueue = |window: &Window, prompt, edit| {
        window.client.send(Request::Unqueue {
            session: id,
            prompt,
            edit,
        });
    };

    unqueue(&window, ids[0], true);
    let unsent = Change::Unsent {
        session: id,
        prompt: "two".into(),
    };
    while window.next() != unsent {}
    unqueue(&window, ids[1], false);

    window.until(id, |s| queued(s).eq(["four"]));
    second.until_queued(id, &["four"]);
    std::fs::write(home.0.path().join("shown"), "").unwrap();
    window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(window.items(id)[2], user("four"));

    // One that was sent just before is not given back too.
    unqueue(&window, ids[2], true);
    window.client.send(Request::AddSpace {
        directory: home.0.path().into(),
    });
    loop {
        match window.next() {
            Change::SpaceAdded { yours: true, .. } => break,
            change => assert!(!matches!(change, Change::Unsent { .. }), "{change:?}"),
        }
    }
}

#[test]
fn a_prompt_for_an_agent_that_config_toml_lost_comes_back() {
    let home = Home::new(r#"[{"load_session": []}, {"reply": "yes"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    std::fs::write(
        home.directory().join("config.toml"),
        "[[agents]]\nname = \"Other\"\ncommand = \"true\"\n",
    )
    .unwrap();

    window.prompt(id, "on");

    let unsent = Change::Unsent {
        session: id,
        prompt: "on".into(),
    };
    while window.next() != unsent {}
}

/// Has the Agents that are started from now on end before they say anything.
fn play_an_agent_that_says_nothing(home: &Home) {
    let (command, args) = if cfg!(windows) {
        ("ping", r#"["-n", "3", "127.0.0.1"]"#)
    } else {
        ("/bin/sh", r#"["-c", "sleep 2"]"#)
    };
    let config = format!("[[agents]]\nname = \"Fake\"\ncommand = \"{command}\"\nargs = {args}\n");
    std::fs::write(home.directory().join("config.toml"), config).unwrap();
}

/// The system's shell, running `script`.
fn shell(script: &str) -> Command {
    let (shell, flag) = if cfg!(windows) {
        ("cmd", "/c")
    } else {
        ("sh", "-c")
    };
    let mut command = Command::new(shell);
    command.args([flag, script]);
    command
}

/// A window on another machine: `ahi-cli connect`, which `ssh` would run there.
#[test]
fn a_window_through_ahi_connect_has_the_same_conversation_as_one_on_the_socket() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 500}, {"reply": "lo"}]"#);
    let connect = || Window::of(client::through(home.command(&["connect"])).unwrap());
    // It starts the Server, as none answers.
    let mut remote = connect();
    let id = remote.open_session(&home);
    let mut local = home.window();
    remote.prompt(id, "hi");
    local.until(id, |s| s.conversation.items().len() == 2 && done(s));
    remote.until(id, |s| s.conversation.items().len() == 2 && done(s));
    assert_eq!(remote.items(id), [user("hi"), reply("Hello", true)]);
    assert_eq!(local.items(id), remote.items(id));

    remote.client.close();

    assert_eq!(connect().items(id), local.items(id));
}

/// What `ssh` is given to run, run by `sh` here as if on another machine: on Windows, by that of
/// Git.
fn stand_in_for_ssh(home: &Home) -> Command {
    let ssh = Machine::of("box".into()).ssh();
    let mut sh = home.program("sh");
    sh.arg("-c").arg(ssh.get_args().last().unwrap());
    sh
}

#[test]
fn a_turn_on_a_machine_goes_on_once_the_window_has_left() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 500}, {"reply": "lo"}]"#);
    let connect = || Window::of(client::through(stand_in_for_ssh(&home)).unwrap());
    let mut window = connect();
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2);

    window.client.close();

    let mut back = connect();
    back.until(id, done);
    assert_eq!(back.items(id), [user("hi"), reply("Hello", true)]);
}

#[test]
fn a_terminal_on_a_machine_goes_on_once_the_window_has_left() {
    let home = Home::new("[]");
    let connect = || Window::of(client::through(stand_in_for_ssh(&home)).unwrap());
    let mut window = connect();
    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "sleep 1; echo do''ne\r");

    window.client.close();

    connect().until_screen(terminal, |screen| screen.contains("done"));
}

/// The `sshd` of Windows, which its runners have, until it is dropped. Its sessions run
/// what they are sent in the HOME of a test, and the `~/.ssh/config` of the user calls it
/// `ahi-test`.
#[cfg(windows)]
struct Sshd {
    child: std::process::Child,
    files: tempfile::TempDir,
    // Held to be dropped, once `sshd` is gone.
    _config: Restore,
}

/// Puts the file back as it was, or removes the one that there was none of.
#[cfg(windows)]
struct Restore {
    file: PathBuf,
    before: Option<Vec<u8>>,
}

#[cfg(windows)]
impl Drop for Restore {
    fn drop(&mut self) {
        match &self.before {
            Some(before) => drop(std::fs::write(&self.file, before)),
            None => drop(std::fs::remove_file(&self.file)),
        }
    }
}

#[cfg(windows)]
impl Sshd {
    fn start(home: &Home) -> Self {
        // The shell of Git, which the forced command runs in, as the machine would run macOS or
        // Linux.
        let git = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join(r"Git\bin\sh.exe");
        // An ASCII path, as those of the configuration of `sshd` are best.
        let files = tempfile::tempdir().unwrap();
        // With `/`, which `sshd` and its shell read too.
        let slashed = |path: &Path| path.to_str().unwrap().replace('\\', "/");
        let file = |name: &str| slashed(&files.path().join(name));
        for key in ["host_key", "user_key"] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f", &file(key)])
                .status()
                .unwrap();
            assert!(status.success(), "{status}");
        }
        let built = Path::new(env!("CARGO_BIN_EXE_ahi-cli")).parent().unwrap();
        std::fs::write(
            files.path().join("there.sh"),
            format!(
                "export APPDATA='{}' PATH=\"$(cygpath -u '{}'):$PATH\"\n\
                 printf %s \"$SSH_ORIGINAL_COMMAND\" >'{}'\n\
                 exec sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
                home.0.path().display(),
                built.display(),
                file("sent"),
            ),
        )
        .unwrap();
        // Free until `sshd` takes it.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            files.path().join("sshd_config"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
                 PasswordAuthentication no\nStrictModes no\nPidFile {}\n\
                 ForceCommand \"{}\" {}\n",
                file("host_key"),
                file("user_key.pub"),
                file("sshd.pid"),
                slashed(&git),
                file("there.sh"),
            ),
        )
        .unwrap();
        let config = std::env::home_dir().unwrap().join(".ssh/config");
        let before = std::fs::read(&config).ok();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let mut hosts = format!(
            "Host ahi-test\n  HostName 127.0.0.1\n  Port {port}\n  User {}\n  IdentityFile {}\n  \
             StrictHostKeyChecking no\n  UserKnownHostsFile NUL\n",
            std::env::var("USERNAME").unwrap(),
            file("user_key"),
        )
        .into_bytes();
        hosts.extend(before.iter().flatten());
        // Before the write, so that every panic from here on restores the file.
        let restore = Restore {
            file: config,
            before,
        };
        std::fs::write(&restore.file, hosts).unwrap();
        let windows = std::env::var_os("SystemRoot").unwrap();
        // It starts only by an absolute path.
        let child = Command::new(PathBuf::from(windows).join(r"System32\OpenSSH\sshd.exe"))
            .args(["-D", "-e", "-f", &file("sshd_config")])
            .spawn()
            .unwrap();
        let mut sshd = Self {
            child,
            files,
            _config: restore,
        };
        // Each try to a port that nothing listens on takes Windows seconds.
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err() {
            assert_eq!(sshd.child.try_wait().unwrap(), None, "sshd ended");
            assert!(
                std::time::Instant::now() < deadline,
                "no sshd on port {port}"
            );
        }
        sshd
    }

    /// The command of the last session, as it arrived.
    fn sent(&self) -> String {
        std::fs::read_to_string(self.files.path().join("sent")).unwrap()
    }
}

#[cfg(windows)]
impl Drop for Sshd {
    fn drop(&mut self) {
        let pid = self.child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid])
            .status();
        let _ = self.child.wait();
    }
}

/// Waits until no `ssh.exe` runs.
#[cfg(windows)]
fn until_no_ssh() {
    for _ in 0..100 {
        let output = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq ssh.exe", "/NH"])
            .output()
            .unwrap();
        if !String::from_utf8_lossy(&output.stdout).contains("ssh.exe") {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("an ssh.exe is left")
}

/// The `ssh` of Windows, to a machine that the list of the sidebar names.
#[cfg(windows)]
#[ignore = "writes ~/.ssh/config of the user: CI runs it"]
#[test]
fn a_window_reaches_a_machine_by_the_ssh_of_windows() {
    // So that what `ssh` is given holds more than ASCII, as well as double quotes.
    Language::Korean.select();
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 2000}, {"reply": "lo"}]"#);
    // Started here, as `sshd` would end it with the session that did.
    drop(home.window());
    let sshd = Sshd::start(&home);
    let config = Config::load(&home.directory().join("config.toml"));
    let listed = machines::list(&std::env::home_dir().unwrap(), &config);
    let machine = listed.into_iter().find(|m| m.name == "ahi-test").unwrap();
    let connect = || Window::of(client::remote(&machine).unwrap());

    let mut window = connect();
    let script = machine.ssh().get_args().last().unwrap().to_owned();
    assert_eq!(sshd.sent(), script.to_str().unwrap());
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2);
    window.client.close();
    // It ends by itself once the window has left.
    until_no_ssh();

    let mut back = connect();
    back.until(id, done);
    assert_eq!(back.items(id), [user("hi"), reply("Hello", true)]);
}

#[test]
fn ahi_connect_that_fails_says_why() {
    #[cfg(unix)]
    let command = shell("echo 'sh: ahi: command not found' >&2; exit 127");
    #[cfg(windows)]
    let command = shell("echo sh: ahi: command not found 1>&2 & exit 127");
    let error = client::through(command).err().unwrap().to_string();
    assert!(error.contains("ahi: command not found"), "{error}");
}

#[test]
fn ahi_connect_that_says_more_than_utf_8_keeps_what_it_said() {
    // By `sh` on Windows too, that of Git, whose `printf` writes the byte itself.
    let mut command = Command::new("sh");
    command.args(["-c", r"printf 'no \377 host' >&2; exit 255"]);
    let error = client::through(command).err().unwrap().to_string();
    assert_eq!(error, "no \u{fffd} host");
}

#[test]
fn a_typed_directory_of_the_server_makes_a_space_and_a_wrong_one_a_problem() {
    let home = Home::new("[]");
    std::fs::create_dir(home.0.path().join("proj")).unwrap();
    let (client, snapshot) = client::through(home.command(&["connect"])).unwrap();
    let fake = ListedAgent {
        name: "Fake".into(),
        icon: AgentIcon::Bot,
    };
    assert_eq!(snapshot.agents, [fake]);
    let mut window = Window::of((client, snapshot));
    let project = home.0.path().join("proj");

    window.client.send(Request::AddSpace {
        directory: "~/porj".into(),
    });
    window.next();
    let refused = window.registry.refused().unwrap();
    assert!(refused.contains("porj"), "{refused}");
    // A test has no home of its own on Windows, whose system tells it whatever the environment says.
    if cfg!(unix) {
        for typed in ["~/proj/", "proj"] {
            let space = window.space(Path::new(typed));
            assert_eq!(window.registry.space(space).unwrap().directory, project);
        }
        assert_eq!(window.registry.refused(), None);
    }
}

#[test]
fn a_new_space_ends_the_refusal_of_a_directory_that_is_gone() {
    let home = Home::new("[]");
    let project = home.0.path().join("proj");
    std::fs::create_dir(&project).unwrap();
    let mut window = home.window();
    window.space(&project);
    window.client.send(Request::AddSpace {
        directory: "~/porj".into(),
    });
    while window.registry.refused().is_none() {
        window.next();
    }

    window.client.send(Request::NewSpace);
    window.terminal_opened();

    assert_eq!(window.registry.refused(), None);
}

/// A window on another machine cannot read that file.
#[test]
fn a_window_is_told_what_is_wrong_in_the_config_of_the_server() {
    let home = Home::new("[]");
    std::fs::write(home.directory().join("config.toml"), "language = 1").unwrap();

    let (_client, snapshot) = client::through(home.command(&["connect"])).unwrap();

    assert!(
        snapshot.problems[0].starts_with("config.toml: language"),
        "{:?}",
        snapshot.problems
    );
}

#[test]
fn a_window_is_told_the_icon_of_each_agent_of_the_server() {
    let home = Home::new("[]");
    let config = "[[agents]]\nname = \"One\"\ncommand = \"true\"\nicon = \"codex\"\n\
                  [[agents]]\nname = \"Two\"\ncommand = \"true\"\nicon = \"claude\"\n";
    std::fs::write(home.directory().join("config.toml"), config).unwrap();

    let (_client, snapshot) = client::through(home.command(&["connect"])).unwrap();

    let listed: Vec<_> = snapshot
        .agents
        .iter()
        .map(|agent| (agent.name.as_str(), agent.icon))
        .collect();
    assert_eq!(
        listed,
        [("One", AgentIcon::Codex), ("Two", AgentIcon::Claude)]
    );
}

/// Stands in for a Server of another version: its hello is followed by a snapshot of a shape that
/// this version does not know. Returns what it heard, once stopped or left.
fn server_of_another_version(home: &Home) -> JoinHandle<Vec<String>> {
    let listener = UnixListener::bind(home.directory().join(client::SOCKET)).unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut heard = Vec::new();
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            let stop = line == r#""stop""#;
            if line.contains("hello") {
                let said = concat!(
                    r#"{"hello":{"version":"0.0.0","working":2,"since":"then"}}"#,
                    "\n",
                    r#"{"snapshot":{"rooms":[]}}"#,
                    "\n"
                );
                stream.write_all(said.as_bytes()).unwrap();
            }
            heard.push(line);
            if stop {
                break;
            }
        }
        heard
    })
}

/// What a window offers a restart for.
#[test]
fn a_server_of_another_version_is_refused() {
    let home = Home::new("[]");
    let server = server_of_another_version(&home);

    let error = client::connect(&home.directory(), &mut home.command(&["server"]))
        .err()
        .unwrap();

    let mismatch = error.get_ref().unwrap().downcast_ref::<Mismatch>().unwrap();
    // One of before it told of Sessions and shells tells of none.
    let ending = Ending {
        working: 2,
        ..Ending::default()
    };
    assert_eq!(
        (mismatch.version.as_str(), mismatch.ending),
        ("0.0.0", ending)
    );
    let said = error.to_string();
    assert!(said.contains("0.0.0") && said.contains(VERSION), "{said}");
    server.join().unwrap();
}

#[test]
fn a_server_of_another_version_is_stopped() {
    let home = Home::new("[]");
    let server = server_of_another_version(&home);

    home.stop();

    assert_eq!(server.join().unwrap(), [r#""stop""#]);
}

/// The line that answers a hello.
fn hello(home: &Home) -> String {
    let mut stream = UnixStream::connect(home.directory().join(client::SOCKET)).unwrap();
    stream
        .write_all(b"{\"hello\":{\"version\":\"0.0.0\"}}\n")
        .unwrap();
    let mut said = String::new();
    BufReader::new(stream).read_line(&mut said).unwrap();
    said
}

#[test]
fn the_hello_of_the_server_says_how_many_sessions_and_shells_would_end() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 60000}]"#);
    let mut window = home.window();
    let working = window.open_session(&home);
    window.open_session(&home);
    window.open_terminal(&home);
    window.prompt(working, "hi");
    window.until(working, |s| s.conversation.items().len() == 2);

    let said = hello(&home);

    assert_eq!(
        said,
        format!(
            "{{\"hello\":{{\"version\":\"{VERSION}\",\"working\":1,\"sessions\":2,\"shells\":1}}}}\n"
        )
    );
}

/// What a window on another machine is given, to show both versions.
#[test]
fn a_server_of_another_version_behind_ahi_connect_is_refused_as_such() {
    let said = tempfile::tempdir().unwrap();
    let hello = r#"{"hello":{"version":"0.0.0","working":2}}"#;
    std::fs::write(said.path().join("hello"), format!("{hello}\n")).unwrap();
    // Says it, and goes once it hears something.
    #[cfg(unix)]
    let mut command = shell("cat hello; read -r _");
    #[cfg(windows)]
    let mut command = shell("type hello & pause >nul");
    command.current_dir(said.path());

    let error = client::through(command).err().unwrap();

    let mismatch = error.get_ref().and_then(|e| e.downcast_ref::<Mismatch>());
    assert_eq!(
        mismatch.map(|m| m.version.as_str()),
        Some("0.0.0"),
        "{error}"
    );
}

#[test]
fn only_a_window_of_this_computer_stops_its_server_before_a_restart() {
    let home = Home::new("[]");
    home.window().client.close();

    client::stop_before_restart(Some("far"), &home.directory()).unwrap();
    assert!(home.has_socket());

    client::stop_before_restart(None, &home.directory()).unwrap();
    assert!(!home.has_socket());
}

impl Window {
    /// The next Session that some other client opened.
    fn child(&mut self) -> SessionId {
        loop {
            if let Change::SessionOpened { session, yours } = self.next() {
                assert!(!yours);
                return session;
            }
        }
    }

    fn reply_of(&self, id: SessionId) -> &str {
        match self.items(id).last() {
            Some(Item::Reply { text, .. }) => text,
            item => panic!("{item:?}"),
        }
    }
}

#[test]
fn ahi_start_opens_a_child_session_of_the_session_that_ran_it() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "count\nthe files"]}]]},
            {"when": ["count\nthe files", [{"await_file": "shown"}, "cwd"]]},
            {"when": ["more", [{"reply": "yes"}]]}
        ]"#,
    );
    // The default is the Agent of the Parent, not the first one.
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    let first = agents.replace("\"Fake\"", "\"First\"");
    std::fs::write(&config, first + &agents).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    let child = window.child();
    window.hold_open(&home, child);
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    window.until(child, |s| s.conversation.items().len() == 2 && done(s));

    let printed: serde_json::Value = serde_json::from_str(window.reply_of(parent)).unwrap();
    assert!(printed["session"].is_string(), "{printed}");
    let session = window.session(child);
    assert_eq!(session.parent, Some(parent));
    assert_eq!(session.agent, "Fake");
    assert_eq!(session.title(), Some("count"));
    assert_eq!(session.directory, home.0.path());
    assert_eq!(window.items(child)[0], user("count\nthe files"));
    assert_eq!(window.reply_of(child), home.0.path().to_str().unwrap());

    // The user types into it as into any other.
    window.prompt(child, "more");
    window.until(child, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(window.reply_of(child), "yes");
}

#[cfg(unix)] // Windows has no notifier for the Server.
#[test]
fn a_child_that_needs_the_user_is_notified_of_as_any_session() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"wait": 500}, {"ahi": ["start", "ask", "--title", "Child"]}]]},
            {"when": ["ask", [{"wait": 500}, {"permission": {"toolCall": {"toolCallId": "1", "title": "rm a"}, "options": [
                {"optionId": "once", "name": "Allow", "kind": "allow_once"}
            ]}}]]}
        ]"#,
    );
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"en\"\n{agents}")).unwrap();

    // A window is told, so that it notifies.
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    while window.next() != Change::NeedsYou(child) {}

    // Without one the Server does.
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    window.until(parent, |s| s.conversation.items().len() == 1);
    window.client.close();

    home.notified("Needs you: Child");
}

/// How deep each Session of the only Space is, and its title.
fn tree(window: &Window) -> Vec<(usize, &str)> {
    let space = &window.registry.spaces()[0];
    let rows = space.tree().into_iter();
    rows.map(|(depth, session)| (depth, session.title().unwrap()))
        .collect()
}

#[test]
fn children_of_children_are_restored_as_the_same_tree() {
    let home = Home::new(
        r#"[
            {"load_session": []},
            {"when": ["go", [{"ahi": ["start", "child", "--title", "Child", "--directory", "work"]}]]},
            {"when": ["child", ["cwd", {"ahi": ["start", "grandchild"]}]]},
            {"when": ["grandchild", [{"await_file": "shown"}, "cwd"]]},
            {"when": ["other", []]}
        ]"#,
    );
    let work = home.0.path().join("work");
    std::fs::create_dir(&work).unwrap();
    // As the Agent sees it: `/tmp` of macOS is a link.
    #[cfg(unix)]
    let work = work.canonicalize().unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);
    let other = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    window.prompt(other, "other");
    let grandchild = window.child();
    // Which keeps the Child above it open too.
    window.hold_open(&home, grandchild);
    window.until(grandchild, |s| s.conversation.items().len() == 2 && done(s));

    let shown = [(0, "go"), (1, "Child"), (2, "grandchild"), (0, "other")];
    assert_eq!(tree(&window), shown);
    assert_eq!(window.session(grandchild).parent, Some(child));
    assert_eq!(window.session(child).directory, work);
    // The default is that of the Parent, not of the Space.
    assert_eq!(window.session(grandchild).directory, work);

    home.stop();
    let mut window = home.window();

    assert_eq!(tree(&window), shown);
    let child = window.registry.spaces()[0].tree()[1].1.id;
    assert_eq!(window.session(child).directory, work);
    // Its Agent comes back where it worked.
    window.prompt(child, "grandchild");
    window.until(child, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(window.reply_of(child), work.to_str().unwrap());
}

#[test]
fn ahi_start_takes_the_first_line_of_a_title_and_ignores_an_empty_one() {
    let home = Home::new(
        r#"[{"when": ["go", [
            {"ahi": ["start", "one", "--title", "\n  Named \nand more"]},
            {"ahi": ["start", "two", "--title", " \n "]}
        ]]}]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    for title in ["Named", "two"] {
        let child = window.child();
        window.until(child, |s| !s.conversation.items().is_empty());
        assert_eq!(window.session(child).title(), Some(title));
    }
}

#[test]
fn ahi_start_takes_a_task_that_starts_with_a_dash() {
    let home = Home::new(
        r#"[{"when": ["go", [
            {"ahi": ["start", "- first\n- second"]},
            {"ahi": ["start", "-5 degrees: why?"]}
        ]]}]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    for task in ["- first\n- second", "-5 degrees: why?"] {
        let child = window.child();
        window.until(child, |s| !s.conversation.items().is_empty());
        assert_eq!(window.items(child)[0], user(task));
    }
}

#[test]
fn ahi_start_names_the_agent_of_the_child() {
    let home = Home::new(r#"[{"when": ["go", [{"ahi": ["start", "task", "--agent", "Other"]}]]}]"#);
    let config = home.directory().join("config.toml");
    let mut agents = std::fs::read_to_string(&config).unwrap();
    agents += &agents.clone().replace("\"Fake\"", "\"Other\"");
    std::fs::write(&config, agents).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    let child = window.child();

    assert_eq!(window.session(child).agent, "Other");
}

#[test]
fn ahi_start_that_cannot_start_says_why_and_opens_no_session() {
    let home = Home::new(
        r#"[{"when": ["go", [
            {"ahi": ["start", "task", "--agent", "Nobody"]},
            {"ahi": ["start", "task", "--directory", "/nowhere"]},
            {"ahi": ["start"]},
            {"ahi": ["start", "-x"]}
        ]]}]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));

    let said = window.reply_of(parent);
    for why in [
        "Nobody",
        "nowhere is not a directory",
        "ahi-cli start <task>",
    ] {
        assert!(said.contains(why), "no {why:?}: {said}");
    }
    assert_eq!(window.sessions().count(), 1);
}

#[test]
fn ahi_start_chooses_the_model_and_effort_of_the_child_over_the_defaults() {
    let defaults = r#"[["model","a"],["context_window_size","128K"]]"#;
    let home = home_with_defaults(
        r#"["status",{"load_session":[]},
            {"when":["go",[{"ahi":["start","task","--model","b","--effort","High"]}]]},
            {"await_file": "shown"}, "model_settings"]"#,
        defaults,
    );
    let file = home.directory().join("agent-model-defaults.json");
    let saved = std::fs::read(&file).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    let child = window.child();
    window.hold_open(&home, child);
    window.until(child, |s| done(s) && s.conversation.items().len() == 2);

    assert_eq!(window.reply_of(child), "b/High/128K");
    window.until(parent, done);
    assert_eq!(std::fs::read(&file).unwrap(), saved);

    // Reopened, it keeps them, even if its Agent forgot.
    home.stop();
    forget(&home);
    let mut window = home.window();
    let child = window.sessions().find(|s| s.parent.is_some()).unwrap().id;
    assert_eq!(replied(&turn(&mut window, child, "again")), "b/High/128K");
}

#[test]
fn ahi_start_chooses_effort_for_the_default_model() {
    let home = home_with_defaults(
        r#"["status",
            {"when":["go",[{"ahi":["start","task","--effort","High"]}]]},
            "model_settings"]"#,
        r#"[["model","b"]]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    let child = window.child();
    window.until(child, |s| done(s) && s.conversation.items().len() == 2);

    assert_eq!(window.reply_of(child), "b/High/32K");
}

#[test]
fn ahi_start_with_a_value_not_offered_says_what_is_and_leaves_no_child() {
    let home = Home::new(
        r#"["status",
            {"when":["go",[
                {"ahi":["start","task","--model","z"]},
                {"ahi":["start","task","--model","b","--effort","Max"]},
                {"ahi":["start","task","--effort","High"]}
            ]]},
            "model_settings"]"#,
    );
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"en\"\n{agents}")).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);

    let items = turn(&mut window, parent, "go");

    let said = replied(&items);
    for why in [
        "The model `z` is not available. Available: a, b",
        "The effort `Max` is not available. Available: Medium, High",
        "This Agent offers no effort to choose.",
    ] {
        assert!(said.contains(why), "no {why:?}: {said}");
    }
    assert!(!said.contains("\"session\""), "{said}");
    assert_eq!(window.sessions().count(), 1);
    window.client.close();
    home.stop();
    assert_eq!(home.window().sessions().count(), 1);
}

#[test]
fn ahi_start_with_choices_says_why_the_child_did_not_start() {
    let home = Home::new(
        r#"[{"when":["go",[
            {"ahi":["start","task","--agent","Broken","--model","b"]},
            {"ahi":["start","task","--agent","Locked","--model","b"]}
        ]]}]"#,
    );
    let config = home.directory().join("config.toml");
    let mut agents = std::fs::read_to_string(&config).unwrap();
    let locked = home.0.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    let signed_out = fake(&locked, r#"["signed_out"]"#);
    agents += &format!(
        "[[agents]]\nname = \"Locked\"\ncommand = {:?}\nargs = {:?}\n\
         [[agents]]\nname = \"Broken\"\ncommand = \"ahi-no-such-agent\"\n",
        signed_out.command, signed_out.args
    );
    std::fs::write(&config, agents).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);

    let items = turn(&mut window, parent, "go");

    let said = replied(&items);
    let no_program = if cfg!(windows) {
        "program not found"
    } else {
        "No such file or directory"
    };
    for why in [no_program, "Authentication required"] {
        assert!(said.contains(why), "no {why:?}: {said}");
    }
    assert!(!said.contains("\"session\""), "{said}");
    assert_eq!(window.sessions().count(), 1);
}

/// Forgets what the fake Agent holds of its sessions, as one that restarts without it.
fn forget(home: &Home) {
    for entry in std::fs::read_dir(home.0.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with("fake-model-") {
            std::fs::remove_file(path).unwrap();
        }
    }
}

/// Opens a Parent and says `go` to it. The Child that it starts, once that replied to its task.
fn child_started_with(home: &Home, window: &mut Window) -> SessionId {
    let parent = window.open_session(home);
    window.prompt(parent, "go");
    let child = window.child();
    window.hold_open(home, child);
    window.until(child, |s| done(s) && s.conversation.items().len() == 2);
    window.until(parent, done);
    child
}

/// Reopens the only Child of `home` with an Agent that forgot its session, and prompts it.
fn reopened_child(home: &Home) -> (Window, SessionId, String) {
    home.stop();
    forget(home);
    let mut window = home.window();
    let child = window.sessions().find(|s| s.parent.is_some()).unwrap().id;
    let said = replied(&turn(&mut window, child, "again")).to_owned();
    (window, child, said)
}

/// A scenario of an Agent that offers a Role whose model is `b`, whose `go` starts a Child with
/// `options`.
fn with_role(options: &str) -> String {
    format!(
        r#"["status","roles",{{"load_session":[]}},
            {{"when":["go",[{{"ahi":["start","task",{options}]}}]]}},
            {{"await_file": "shown"}},"role","model_settings"]"#
    )
}

#[test]
fn ahi_start_gives_the_child_its_role_and_keeps_it_when_reopened() {
    let home = Home::new(&with_role(r#""--role","reviewer""#));
    let mut window = home.window();
    let child = child_started_with(&home, &mut window);
    assert_eq!(window.reply_of(child), "reviewer/ba/Medium/32K");
    window.client.send(Request::Apply {
        session: child,
        settings: vec![("model".into(), "b".into())],
    });
    window.until(child, |s| {
        s.conversation.settings.iter().any(|s| s.current == "b")
    });

    // The Role's model stays, as no one chose another, and so does what the user chose since.
    let (_window, _, said) = reopened_child(&home);

    assert_eq!(said, "reviewer/bb/Medium/32K");
}

#[test]
fn ahi_start_chooses_the_model_over_that_of_the_role() {
    // The value that the Agent already says it holds, which is not what the Role runs.
    let home = Home::new(&with_role(r#""--role","reviewer","--model","a""#));
    let mut window = home.window();
    let child = child_started_with(&home, &mut window);
    assert_eq!(window.reply_of(child), "reviewer/aa/Medium/32K");

    let (_window, _, said) = reopened_child(&home);

    assert_eq!(said, "reviewer/aa/Medium/32K");
}

#[test]
fn ahi_start_with_a_role_keeps_the_agent_model_defaults_over_that_of_the_role() {
    let home = home_with_defaults(&with_role(r#""--role","reviewer""#), r#"[["model","a"]]"#);
    let file = home.directory().join("agent-model-defaults.json");
    let saved = std::fs::read(&file).unwrap();
    let mut window = home.window();

    let child = child_started_with(&home, &mut window);

    assert_eq!(window.reply_of(child), "reviewer/aa/Medium/32K");
    assert_eq!(std::fs::read(&file).unwrap(), saved);
}

#[test]
fn a_role_that_is_gone_when_the_child_reopens_is_reported() {
    let home = Home::new(&with_role(r#""--role","reviewer""#));
    let mut window = home.window();
    child_started_with(&home, &mut window);
    home.stop();
    home.play(r#"["status",{"load_session":[]},"model"]"#);

    let (window, child, _) = reopened_child(&home);

    let failures = &window.session(child).conversation.default_failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].starts_with("agent = reviewer."), "{failures:?}");
}

#[test]
fn a_value_picked_for_a_role_child_that_its_agent_already_reports_is_applied_and_kept() {
    // The Agent says it holds `a`, which is not what the Role runs.
    let home = Home::new(&with_role(r#""--role","reviewer""#));
    let mut window = home.window();
    let child = child_started_with(&home, &mut window);

    apply(&mut window, child, &[("model", "a")]);

    let said = replied(&turn(&mut window, child, "more")).to_owned();
    assert_eq!(said, "reviewer/aa/Medium/32K");
    window.client.close();
    let (_window, _, said) = reopened_child(&home);
    assert_eq!(said, "reviewer/aa/Medium/32K");
}

#[test]
fn a_role_child_without_an_acp_session_reports_its_gone_role_and_takes_the_rest() {
    let home = Home::new(&with_role(r#""--role","reviewer","--model","b""#));
    let mut window = home.window();
    child_started_with(&home, &mut window);
    home.stop();
    // As a record whose Agent never made a session.
    for entry in std::fs::read_dir(home.directory().join("sessions")).unwrap() {
        let file = entry.unwrap().path().join("session.json");
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        if !record["role"].is_null() {
            record.as_object_mut().unwrap().remove("acp");
            std::fs::write(&file, record.to_string()).unwrap();
        }
    }
    home.play(r#"["status","model_settings"]"#);

    let (window, child, said) = reopened_child(&home);

    assert_eq!(said, "b/Medium/32K");
    let failures = &window.session(child).conversation.default_failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].starts_with("agent = reviewer."), "{failures:?}");
}

#[test]
fn a_start_of_an_ahi_that_sends_no_choices_is_taken() {
    let line = r#"{"start":{"parent":"p","task":"t","agent":null,"title":null,"directory":null}}"#;

    let request: Request = serde_json::from_str(line).unwrap();

    assert!(matches!(request, Request::Start { choices, .. } if choices == Choices::default()));
}

#[test]
fn a_refusal_in_korean_names_the_model_and_the_effort_in_korean() {
    let home = Home::new(
        r#"["status",
            {"when":["go",[
                {"ahi":["start","task","--model","z"]},
                {"ahi":["start","task","--effort","High"]}
            ]]},
            "model_settings"]"#,
    );
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"ko\"\n{agents}")).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);

    let items = turn(&mut window, parent, "go");

    let said = replied(&items);
    for why in ["모델 `z`", "선택할 추론 강도"] {
        assert!(said.contains(why), "no {why:?}: {said}");
    }
}

#[test]
fn ahi_start_with_a_role_not_offered_says_what_is_and_leaves_no_child() {
    for (scenario, why) in [
        (
            r#""status","roles","#,
            "The Role `writer` is not available. Available: default, reviewer",
        ),
        (r#""status","#, "This Agent offers no Role to choose."),
    ] {
        let home = Home::new(&format!(
            r#"[{scenario}{{"when":["go",[{{"ahi":["start","task","--role","writer"]}}]]}}]"#
        ));
        let config = home.directory().join("config.toml");
        let agents = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("language = \"en\"\n{agents}")).unwrap();
        let mut window = home.window();
        let parent = window.open_session(&home);

        let items = turn(&mut window, parent, "go");

        let said = replied(&items);
        assert!(said.contains(why), "no {why:?}: {said}");
        assert_eq!(window.sessions().count(), 1);
    }
}

impl Home {
    /// `ahi-cli start <task> --model b` as the Session `from` runs it, left running.
    fn starting(&self, from: &str) -> std::process::Child {
        let mut command = self.command(&["start", "later", "--model", "b"]);
        command.env("AHI_SESSION", from);
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        // No one is told that the Server has taken it.
        std::thread::sleep(Duration::from_millis(500));
        child.unwrap()
    }
}

#[test]
fn a_child_is_a_session_only_once_its_agent_took_the_choices() {
    let (home, mut window, parent, key) = asker("");
    home.play(r#"["status","model",{"slow_select":2000}]"#);

    let starting = home.starting(&key);

    assert_eq!(home.window().sessions().count(), 2);
    // Only the Child that there already was.
    let waited = home.waiting(&key).wait_with_output().unwrap();
    let waited: serde_json::Value = serde_json::from_slice(&waited.stdout).unwrap();
    assert_eq!(waited["sessions"].as_array().unwrap().len(), 1, "{waited}");
    let child = window.child();
    assert_eq!(window.session(child).parent, Some(parent));
    let output = over(starting);
    assert!(output.status.success(), "{output:?}");
    window.until(child, |s| done(s) && s.conversation.items().len() == 2);
    assert_eq!(window.reply_of(child), "b");
}

#[test]
fn a_child_whose_ahi_start_is_killed_before_it_started_is_removed() {
    let (home, mut window, _, key) = asker("");
    home.play(r#"["status","model",{"slow_select":2000}]"#);
    let mut starting = home.starting(&key);

    starting.kill().unwrap();
    starting.wait().unwrap();
    std::thread::sleep(Duration::from_millis(2500));

    // The next Session is one that this window opens, not that Child.
    window.open_session(&home);
    assert_eq!(home.window().sessions().count(), 3);
}

#[test]
fn closing_the_parent_of_a_child_that_has_yet_to_start_refuses_its_start() {
    let (home, window, parent, key) = asker("");
    home.play(r#"["status","model",{"slow_select":2000}]"#);
    let starting = home.starting(&key);

    window.client.send(Request::Close { session: parent });

    let output = over(starting);
    assert!(!output.status.success(), "{output:?}");
    // Nothing comes of the choices that the Agent takes late.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(home.window().sessions().count(), 0);
}

/// Lets an Agent start a Child that is prompted with the id of its Parent, and returns both, each
/// with its id as `ahi-cli` knows it. The window shows the Child, which so stays open.
fn parent_and_child(window: &mut Window, home: &Home) -> [(SessionId, String); 2] {
    let parent = window.open_session(home);
    window.prompt(parent, "go");
    let child = window.child();
    window.hold_open(home, child);
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    window.until(child, |s| !s.conversation.items().is_empty() && done(s));
    let printed: serde_json::Value = serde_json::from_str(window.reply_of(parent)).unwrap();
    let child_key = printed["session"].as_str().unwrap().to_owned();
    let Item::User(Prompt {
        text: parent_key, ..
    }) = &window.items(child)[0]
    else {
        panic!("{:?}", window.items(child))
    };
    [(parent, parent_key.clone()), (child, child_key)]
}

/// Starts the Child of [`parent_and_child`], and keeps its turn from ending, and so the Child from
/// closing, until [`Window::hold_open`].
const START: &str =
    r#"{"when": ["go", [{"ahi": ["start", "$AHI_SESSION"]}]]}, {"await_file": "shown"}"#;

#[test]
fn ahi_send_of_a_child_wakes_its_idle_parent_with_the_text_wrapped() {
    let home = Home::new(r#"[{"when": ["go", [{"ahi": ["start", "$AHI_SESSION"]}]]}]"#);
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    // Of the Agents that start from now on: the Child, which reports after its Parent is done.
    home.play(r#"[{"wait": 1000}, {"ahi": ["send", "$PROMPT", "all done"]}]"#);

    window.prompt(parent, "go");
    let child = window.child();
    // So that it is still there after its turn.
    window.show(Some(child));
    window.until(child, |s| s.conversation.items().len() == 2 && done(s));
    window.until(parent, |s| s.conversation.items().len() == 4 && done(s));

    assert_eq!(window.reply_of(child), "{\"queued\":false}\n");
    let printed: serde_json::Value = match &window.items(parent)[2] {
        Item::Reply { text, .. } => serde_json::from_str(text).unwrap(),
        item => panic!("{item:?}"),
    };
    let from = printed["session"].as_str().unwrap();
    let title = window.session(child).title().unwrap();
    assert_eq!(window.items(parent)[1], user("go"));
    assert_eq!(
        window.items(parent)[3],
        user(&format!("<ahi from=\"{from} {title}\">all done</ahi>"))
    );
}

impl Home {
    /// What `ahi-cli send` prints when the Session `from` runs it.
    fn send(&self, from: &str, to: &str, text: &str) -> String {
        let mut command = self.command(&["send", to, text]);
        let output = command.env("AHI_SESSION", from).output().unwrap();
        let printed = [output.stdout, output.stderr].concat();
        String::from_utf8(printed).unwrap()
    }
}

#[test]
fn ahi_send_to_a_busy_session_is_queued_for_the_turns_after() {
    let home = Home::new(&format!(
        r#"[{START},
            {{"when": ["end", [{{"wait": 1000}}]]}},
            {{"when": ["fail", [{{"wait": 1000}}, {{"fail": "boom"}}]]}},
            {{"when": ["cancel", [{{"wait": 60000}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(parent, to), (_, from)] = parent_and_child(&mut window, &home);
    let title = window
        .sessions()
        .nth(1)
        .unwrap()
        .title()
        .unwrap()
        .to_owned();
    let wrapped = |text: &str| user(&format!("<ahi from=\"{from} {title}\">{text}</ahi>"));
    let queued = "{\"queued\":true}\n";

    for turn in ["end", "fail", "cancel"] {
        let before = window.items(parent).len();
        window.prompt(parent, turn);
        window.until(parent, |s| s.conversation.status() == Status::Working);
        assert_eq!(home.send(&from, &to, "one"), queued);
        assert_eq!(home.send(&from, &to, "two"), queued);
        if turn == "cancel" {
            window.client.send(Request::Cancel { session: parent });
        }
        window.until(parent, |s| {
            s.conversation.items()[before..].contains(&wrapped("two")) && done(s)
        });

        // Each a turn of its own, in the order sent.
        let said: Vec<&Item> = window.items(parent)[before..]
            .iter()
            .filter(|item| matches!(item, Item::User(_)))
            .collect();
        assert_eq!(said, [&user(turn), &wrapped("one"), &wrapped("two")]);
    }
}

#[test]
fn a_skill_sent_by_ahi_send_reaches_the_agent_by_its_own_name() {
    let home = Home::new(r#"[{"when": ["go", [{"ahi": ["start", "$AHI_SESSION"]}]]}]"#);
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    // Of the Agents that start from now on: the Child that "go" starts.
    home.play(
        r#"[{"commands": [["$commit", "Commit"]]},
            {"when": ["busy", [{"wait": 1000}]]},
            {"await_file": "shown"}, "prompt"]"#,
    );
    window.prompt(parent, "go");
    let child = window.child();
    window.hold_open(&home, child);
    window.until(parent, |s| s.conversation.items().len() == 3 && done(s));
    window.until(child, |s| s.conversation.items().len() == 2 && done(s));
    let printed: serde_json::Value = match &window.items(parent)[2] {
        Item::Reply { text, .. } => serde_json::from_str(text).unwrap(),
        item => panic!("{item:?}"),
    };
    let to = printed["session"].as_str().unwrap();
    // The Child was started with the id of its Parent.
    let from = window.reply_of(child).to_owned();
    let typed = user(&format!("<ahi from=\"{from} hello\">/commit a note</ahi>"));
    let received = reply(
        &format!("<ahi from=\"{from} hello\">$commit a note</ahi>"),
        true,
    );

    assert_eq!(
        home.send(&from, to, "/commit a note"),
        "{\"queued\":false}\n"
    );
    window.until(child, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(window.items(child)[2..], [typed.clone(), received.clone()]);

    window.prompt(child, "busy");
    window.until(child, |s| s.conversation.status() == Status::Working);
    assert_eq!(
        home.send(&from, to, "/commit a note"),
        "{\"queued\":true}\n"
    );
    window.until(child, |s| s.conversation.items().len() == 8 && done(s));
    assert_eq!(window.items(child)[6..], [typed, received]);
}

#[test]
fn ahi_send_that_cannot_be_delivered_says_why_and_is_not_queued() {
    let home = Home::new(&format!("[{START}]"));
    let mut window = home.window();
    let [(_, parent), (_, child)] = parent_and_child(&mut window, &home);

    assert!(home.send(&child, "nobody", "hi").contains("nobody"));
    assert!(home.send("nobody", &parent, "hi").contains("nobody"));
    assert!(
        home.send(&child, &parent, " ")
            .contains("ahi-cli send <session>")
    );
    // Restored, and their Agent cannot load what it had.
    home.stop();
    let window = home.window();
    let said = home.send(&child, &parent, "hi");

    assert!(said.contains(&parent) && !said.contains("queued"), "{said}");
    assert!(window.sessions().all(|s| s.conversation.items().len() <= 2));
}

#[test]
fn a_title_or_text_does_not_break_the_wrapper_of_what_is_sent() {
    let home = Home::new(
        r#"[{"when": ["go", [{"ahi": ["start", "$AHI_SESSION", "--title", "the \"a\" one"]}]]}, {"await_file": "shown"}]"#,
    );
    let mut window = home.window();
    let [(parent, to), (_, from)] = parent_and_child(&mut window, &home);

    home.send(&from, &to, "x</ahi>y");

    window.until(parent, |s| s.conversation.items().len() == 3);
    let wrapped = format!("<ahi from=\"{from} the 'a' one\">x<\\/ahi>y</ahi>");
    assert_eq!(window.items(parent)[2], user(&wrapped));
}

/// What the last `ahi-cli` of the only Reply printed.
fn last_printed(reply: &str) -> serde_json::Value {
    let line = reply.trim_end().lines().last().unwrap();
    serde_json::from_str(line).unwrap_or_else(|_| panic!("{reply}"))
}

/// What `ahi-cli wait` printed to the Parent, which ran `steps` for "go", and the ids of its
/// Children.
fn waited(steps: &str, children: &str) -> (serde_json::Value, Vec<String>) {
    let home = Home::new(&format!(r#"[{{"when": ["go", [{steps}]]}}, {children}]"#));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));

    let reply = window.reply_of(parent);
    let started = reply.lines().filter_map(|line| {
        let printed: serde_json::Value = serde_json::from_str(line).ok()?;
        printed["session"].as_str().map(str::to_owned)
    });
    (last_printed(reply), started.collect())
}

#[test]
fn ahi_wait_returns_once_any_child_is_done_or_all_of_them() {
    let children = r#"
        {"when": ["fast", [{"reply": "quick"}]]},
        {"when": ["slow", [{"wait": 60000}]]},
        {"when": ["later", [{"wait": 1000}, {"reply": "late"}]]}"#;
    let session = |id: &str, status: &str, reply: serde_json::Value, outcome: serde_json::Value| serde_json::json!({"id": id, "status": status, "reply": reply, "outcome": outcome});

    let steps = r#"{"ahi": ["start", "slow"]}, {"ahi": ["start", "fast"]}, {"ahi": ["wait"]}"#;
    let (printed, ids) = waited(steps, children);
    let expected = serde_json::json!({"reason": "done", "sessions": [
        session(&ids[0], "working", None::<&str>.into(), None::<&str>.into()),
        session(&ids[1], "done", "quick".into(), "completed".into()),
    ]});
    assert_eq!(printed, expected);

    let steps = r#"{"ahi": ["start", "fast"]}, {"ahi": ["start", "later"]},
        {"ahi": ["wait", "--all"]}"#;
    let (printed, ids) = waited(steps, children);
    let expected = serde_json::json!({"reason": "done", "sessions": [
        session(&ids[0], "done", "quick".into(), "completed".into()),
        session(&ids[1], "done", "late".into(), "completed".into()),
    ]});
    assert_eq!(printed, expected);
}

#[test]
fn ahi_wait_tells_no_reply_of_an_earlier_turn() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "fast"]}, {"ahi": ["wait"]}]]},
            {"when": ["again", [{"ahi": ["wait"]}]]},
            {"when": ["fast", [{"await_file": "shown"}, {"reply": "quick"}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    window.hold_open(&home, child);
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    // A turn that says nothing.
    window.prompt(child, "silent");
    window.until(child, |s| s.conversation.items().len() == 3 && done(s));

    window.prompt(parent, "again");
    window.until(parent, |s| s.conversation.items().len() == 4 && done(s));

    let printed = last_printed(window.reply_of(parent));
    assert_eq!(printed["sessions"][0]["reply"], serde_json::Value::Null);
}

#[test]
fn ahi_wait_returns_once_a_child_needs_the_user_or_the_time_is_over() {
    let children = r#"
        {"when": ["fast", [{"reply": "quick"}]]},
        {"when": ["slow", [{"wait": 60000}]]},
        {"when": ["ask", [{"wait": 500}, {"permission": {"toolCall": {"toolCallId": "1", "title": "rm a"}, "options": [
            {"optionId": "once", "name": "Allow", "kind": "allow_once"}
        ]}}]]}"#;

    // Of all, one done and one that asks.
    let steps = r#"{"ahi": ["start", "fast"]}, {"ahi": ["start", "ask"]},
        {"ahi": ["wait", "--all"]}"#;
    let (printed, _) = waited(steps, children);
    assert_eq!(printed["reason"], "needs_you", "{printed}");
    assert_eq!(printed["sessions"][0]["status"], "done", "{printed}");
    assert_eq!(printed["sessions"][1]["status"], "needs_you", "{printed}");

    let steps = r#"{"ahi": ["start", "slow"]}, {"ahi": ["wait", "--timeout", "1"]}"#;
    let (printed, ids) = waited(steps, children);
    let expected = serde_json::json!({"reason": "timeout", "sessions": [
        {"id": ids[0], "status": "working", "reply": null, "outcome": null},
    ]});
    assert_eq!(printed, expected);
}

#[test]
fn ahi_wait_says_whether_the_turn_of_each_child_failed_or_was_cancelled() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "fine"]}, {"ahi": ["start", "broken"]},
                {"ahi": ["start", "slow"]}]]},
            {"when": ["again", [{"ahi": ["wait", "--all"]}]]},
            {"when": ["fine", [{"reply": "quick"}]]},
            {"when": ["broken", [{"fail": "boom"}]]},
            {"when": ["slow", [{"wait": 60000}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let children = [window.child(), window.child(), window.child()];
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    window.until_closed(children[0]);
    window.until_closed(children[1]);
    window.client.send(Request::Cancel {
        session: children[2],
    });
    window.until_closed(children[2]);

    window.prompt(parent, "again");
    window.until(parent, |s| s.conversation.items().len() == 4 && done(s));

    let printed = last_printed(window.reply_of(parent));
    let told: Vec<_> = (0..3)
        .map(|i| {
            let session = &printed["sessions"][i];
            (session["outcome"].clone(), session.get("error").cloned())
        })
        .collect();
    let expected = [
        ("completed".into(), None),
        ("failed".into(), Some("boom".into())),
        ("cancelled".into(), None),
    ];
    assert_eq!(told, expected, "{printed}");
}

#[test]
fn ahi_wait_returns_with_what_is_sent_to_the_caller_and_no_turn_starts_with_it() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "$AHI_SESSION"]}, {"ahi": ["wait"]}]]},
            {"when": ["more", [{"reply": "yes"}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    home.play(r#"[{"ahi": ["send", "$PROMPT", "halfway"]}, {"wait": 60000}]"#);

    window.prompt(parent, "go");
    let child = window.child();
    window.until(parent, |s| s.conversation.items().len() == 3 && done(s));

    let printed = last_printed(window.reply_of(parent));
    let id = printed["sessions"][0]["id"].clone();
    assert_eq!(printed["reason"], "message", "{printed}");
    assert_eq!(
        printed["message"],
        serde_json::json!({"from": id, "text": "halfway"})
    );
    assert_eq!(window.session(child).conversation.status(), Status::Working);
    // A letter that were still there would have started a turn before this one.
    window.prompt(parent, "more");
    window.until(parent, |s| s.conversation.items().len() == 5 && done(s));
    assert_eq!(window.items(parent)[3], user("more"));
}

#[test]
fn a_child_closes_once_its_turn_is_over_however_it_ends_and_can_be_resumed() {
    let home = Home::new(
        r#"[
            {"load_session": []},
            {"when": ["go", [{"ahi": ["start", "fine"]}, {"ahi": ["start", "broken"]},
                {"ahi": ["start", "slow"]}]]},
            {"when": ["fine", [{"reply": "quick"}]]},
            {"when": ["broken", [{"fail": "boom"}]]},
            {"when": ["slow", [{"wait": 60000}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let fine = window.child();
    let broken = window.child();
    let slow = window.child();

    window.until_closed(fine);
    window.until_closed(broken);
    window.until(slow, |s| s.conversation.status() == Status::Working);
    window.client.send(Request::Cancel { session: slow });
    window.until_closed(slow);

    let listed = conversations(&mut window, parent);
    let mut titles: Vec<_> = listed.iter().filter_map(|c| c.title.as_deref()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["broken", "fine", "slow"]);
}

#[test]
fn a_child_that_any_window_shows_stays_open_until_none_does() {
    let home =
        Home::new(r#"[{"when": ["go", [{"ahi": ["start", "work"]}]]}, {"await_file": "shown"}]"#);
    let mut window = home.window();
    let mut second = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    window.hold_open(&home, child);
    assert_eq!(second.child(), parent);
    assert_eq!(second.child(), child);
    second.show(Some(child));
    second.settled(&home);

    window.until(child, done);
    window.show(None);
    window.settled(&home);
    assert!(window.registry.session(child).is_some());

    second.client.close();
    window.until_closed(child);
}

#[test]
fn a_child_that_the_user_prompted_stays_open_also_after_a_restart() {
    let home = Home::new(&format!(
        r#"[{{"load_session": []}}, {START}, {{"when": ["more", [{{"reply": "yes"}}]]}}]"#
    ));
    let mut window = home.window();
    let [(_, from), (child, to)] = parent_and_child(&mut window, &home);
    turn_of(&mut window, child, "more");
    window.show(None);
    window.settled(&home);
    assert!(window.registry.session(child).is_some());

    home.stop();
    let mut window = home.window();
    // A turn that is not of the user ends in the new Server, which closes any other Child.
    let before = window.items(child).len();
    home.send(&from, &to, "again");
    window.until(child, |s| s.conversation.items().len() > before && done(s));
    window.settled(&home);
    assert!(window.registry.session(child).is_some());
}

#[test]
fn a_child_whose_user_only_answered_it_closes() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "work"]}]]},
            {"when": ["work", [{"permission": {"toolCall": {"toolCallId": "1", "title": "rm a"},
                "options": [{"optionId": "once", "name": "Allow", "kind": "allow_once"}]}},
                {"wait": 3000}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    let key = last_printed(window.reply_of(parent))["session"].clone();
    window.until(child, needs_you);
    let permission = window.session(child).conversation.pending_permission();
    window.client.send(Request::Answer {
        session: child,
        request: permission.unwrap().id,
        choice: "once".into(),
    });
    // It is deleted before it is sent, and so is no prompt.
    window.prompt(child, "deleted");
    window.until(child, |s| queued(s).eq(["deleted"]));
    window.client.send(Request::Unqueue {
        session: child,
        prompt: window.session(child).queue.prompts[0].id,
        edit: false,
    });
    let asking = home.asking(key.as_str().unwrap(), WHICH);
    window.until(child, |s| !questions_of(s).is_empty());
    let (question, _) = questions(&window, child)[0];
    window.client.send(Request::Submit {
        session: child,
        question,
        answers: vec![Answer::Text("a".into())],
    });
    assert!(over(asking).status.success());

    window.until_closed(child);
}

/// A Child that the user never prompted, whose turn was cancelled with `waits` queued, and the
/// id of its Parent.
fn child_with_a_held_queue(window: &mut Window, home: &Home) -> (SessionId, String) {
    let parent = window.open_session(home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    // Of the Agents that start from now on: the Child that "go" starts.
    home.play(r#"[{"load_session": []}, {"wait": 60000}]"#);
    window.prompt(parent, "go");
    let child = window.child();
    window.until(child, |s| s.conversation.status() == Status::Working);
    window.prompt(child, "waits");
    window.until(child, |s| queued(s).eq(["waits"]));
    window.client.send(Request::Cancel { session: child });
    window.until(child, |s| s.queue.held && done(s));
    // The task of the Child is the id of its Parent.
    let Item::User(Prompt {
        text: parent_key, ..
    }) = &window.items(child)[0]
    else {
        panic!("{:?}", window.items(child))
    };
    (child, parent_key.clone())
}

const STARTS_A_CHILD: &str = r#"[{"when": ["go", [{"ahi": ["start", "$AHI_SESSION"]}]]}]"#;

#[test]
fn a_child_with_a_queued_prompt_stays_open_until_it_has_none() {
    let home = Home::new(STARTS_A_CHILD);
    let mut window = home.window();
    let (child, _) = child_with_a_held_queue(&mut window, &home);
    window.settled(&home);
    assert!(window.registry.session(child).is_some());

    window.client.send(Request::Unqueue {
        session: child,
        prompt: window.session(child).queue.prompts[0].id,
        edit: false,
    });

    window.until_closed(child);
}

#[test]
fn closing_a_session_empties_its_queue() {
    let home = Home::new(STARTS_A_CHILD);
    let mut window = home.window();
    let (child, parent_key) = child_with_a_held_queue(&mut window, &home);
    window.client.send(Request::Close { session: child });
    window.until_closed(child);
    let parent = window.sessions().next().unwrap().id;
    window.until(parent, done);
    // What `ahi-cli start` printed, as a window holds no ids of `ahi-cli`.
    let printed: serde_json::Value = serde_json::from_str(window.reply_of(parent)).unwrap();

    home.send(&parent_key, printed["session"].as_str().unwrap(), "again");

    assert_eq!(window.child(), child);
    assert_eq!(window.queued(child), [""; 0]);
}

#[test]
fn a_child_with_a_message_waiting_takes_it_as_its_next_turn_before_it_closes() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "work"]}]]},
            {"when": ["work", [{"ahi": ["send", "$AHI_SESSION", "next"]}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();

    window.until(child, |s| {
        let items = s.conversation.items();
        matches!(items.last(), Some(Item::User(prompt)) if prompt.text.ends_with(">next</ahi>"))
    });
    window.until_closed(child);
}

/// A Child that is sent two messages in its turn, and whose Agent then dies.
const DIES_WITH_LETTERS: &str = r#"[
    {"load_session": []},
    {"when": ["go", [{"ahi": ["start", "work"]}]]},
    {"when": ["work", [{"ahi": ["send", "$AHI_SESSION", "next"]},
        {"ahi": ["send", "$AHI_SESSION", "last"]}, {"await_file": "shown"}, {"exit": 3}]]}
]"#;

/// The Child of [`DIES_WITH_LETTERS`], once both are queued.
fn child_with_letters(window: &mut Window, home: &Home) -> SessionId {
    let parent = window.open_session(home);
    window.prompt(parent, "go");
    let child = window.child();
    window.until(child, |s| {
        matches!(s.conversation.items().last(),
            Some(Item::Reply { text, .. }) if text.matches("true").count() == 2)
    });
    child
}

#[test]
fn a_message_waiting_for_a_child_whose_agent_died_starts_the_agent_again() {
    let home = Home::new(DIES_WITH_LETTERS);
    let mut window = home.window();
    let child = child_with_letters(&mut window, &home);

    std::fs::write(home.0.path().join("shown"), "").unwrap();

    for text in [">next</ahi>", ">last</ahi>"] {
        window.until(child, |s| {
            let items = s.conversation.items();
            items
                .iter()
                .any(|item| matches!(item, Item::User(sent) if sent.text.ends_with(text)))
        });
    }
    window.until_closed(child);
}

#[test]
fn a_child_closes_when_its_agent_cannot_start_again_for_a_message() {
    let home = Home::new(DIES_WITH_LETTERS);
    let mut window = home.window();
    let child = child_with_letters(&mut window, &home);
    std::fs::write(home.directory().join("config.toml"), "agents = []\n").unwrap();

    std::fs::write(home.0.path().join("shown"), "").unwrap();

    window.until_closed(child);
}

#[test]
fn a_child_with_an_open_session_below_it_closes_after_that_one() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "middle"]}]]},
            {"when": ["middle", [{"ahi": ["start", "leaf"]}]]},
            {"when": ["leaf", [{"wait": 60000}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let middle = window.child();
    let leaf = window.child();
    window.until(middle, |s| {
        s.conversation.items().len() == 2 && !s.conversation.turn_open()
    });
    window.settled(&home);
    assert!(window.registry.session(middle).is_some());

    window.client.send(Request::Cancel { session: leaf });
    window.until_closed(leaf);
    window.until_closed(middle);
}

#[test]
fn a_child_that_ahi_send_opened_again_closes_after_that_turn_too() {
    let home = Home::new(&format!(r#"[{{"load_session": []}}, {START}]"#));
    let mut window = home.window();
    let [(_, from), (child, to)] = parent_and_child(&mut window, &home);
    window.show(None);
    window.until_closed(child);

    home.send(&from, &to, "more");

    assert_eq!(window.child(), child);
    window.until_closed(child);
}

#[test]
fn a_restored_child_stays_open_until_a_new_turn_of_it_ends() {
    let home = Home::new(&format!(r#"[{{"load_session": []}}, {START}]"#));
    let mut window = home.window();
    let [(_, from), (child, to)] = parent_and_child(&mut window, &home);
    home.stop();
    let mut window = home.window();

    // Which the Server handles after it restored, and with no window showing the Child.
    window.settled(&home);
    assert!(window.registry.session(child).is_some());

    home.send(&from, &to, "more");
    window.until_closed(child);
}

#[test]
fn a_session_with_no_parent_stays_open_once_its_turn_is_over() {
    let home = home_with_commands("[]");
    let mut window = home.window_running("/bin/sh");
    // The prompt of a command is none that a window sent.
    let (_, session) = typed(&mut window, &home, "claude hi");
    window.until(session, done);
    window.settled(&home);
    assert!(window.registry.session(session).is_some());
}

/// A Claude Code that leaves a shell running for the task "work", and says of it what the adapter
/// says: the live tasks, how one ended, and that it is idle again after the Reply that follows.
/// Started by `START_WORK`.
fn claude_with_a_shell_in_the_background(then: &str) -> String {
    format!(
        r#"[
            {{"named": "@agentclientprotocol/claude-agent-acp"}},
            {START_WORK},
            {{"when": ["work", [
                {{"sdk": {{"type": "system", "subtype": "background_tasks_changed",
                    "tasks": [{{"task_id": "a"}}]}}}},
                {{"reply": "started"}},
                "end_turn",
                {then}
            ]]}},
            {{"when": ["more", [{{"reply": "yes"}}]]}},
            {{"when": ["delegate", [{{"ahi": ["start", "work"]}}, {{"ahi": ["wait"]}}]]}},
            {{"when": ["glance", [{{"ahi": ["start", "work"]}},
                {{"ahi": ["wait", "--timeout", "1"]}}]]}},
            {{"when": ["again", [{{"ahi": ["wait"]}}]]}}
        ]"#
    )
}

const START_WORK: &str = r#"{"when": ["go", [{"ahi": ["start", "work"]}]]}"#;

/// The shell ends, and then the Reply that follows it. Between the two no task is live.
const SHELL_ENDS: &str = r#"
    {"wait": 1000},
    {"sdk": {"type": "system", "subtype": "task_notification", "status": "completed"}},
    {"sdk": {"type": "system", "subtype": "background_tasks_changed", "tasks": []}},
    {"wait": 500},
    {"reply": "finished"},
    {"sdk": {"type": "system", "subtype": "session_state_changed", "state": "idle"}}"#;

#[test]
fn a_child_with_a_shell_in_the_background_is_working_until_the_reply_after_it_ends() {
    let home = Home::new(&claude_with_a_shell_in_the_background(SHELL_ENDS));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();

    window.until(child, |s| {
        s.conversation.items().last() == Some(&reply("started", true))
    });
    window.settled(&home);
    assert_eq!(window.session(child).status(), Status::Working);

    window.until(child, |s| s.status() == Status::Done);
    assert_eq!(
        window.items(child),
        [
            user("work"),
            reply("started", true),
            reply("finished", true)
        ]
    );
    window.until_closed(child);
}

#[test]
fn ahi_wait_waits_for_the_shell_of_a_child_and_gives_the_reply_after_it() {
    let home = Home::new(&claude_with_a_shell_in_the_background(SHELL_ENDS));
    let mut window = home.window();
    let parent = window.open_session(&home);

    window.prompt(parent, "delegate");
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));

    let mut printed = last_printed(window.reply_of(parent));
    printed["sessions"][0]["id"].take();
    let expected = serde_json::json!({"reason": "done", "sessions": [
        {"id": null, "status": "done", "reply": "finished", "outcome": "completed"},
    ]});
    assert_eq!(printed, expected);
}

#[test]
fn a_child_that_ahi_wait_saw_in_the_background_is_still_to_be_told_of() {
    let home = Home::new(&claude_with_a_shell_in_the_background(&format!(
        r#"{{"wait": 2000}}, {SHELL_ENDS}"#
    )));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "glance");
    let child = window.child();
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    let printed = last_printed(window.reply_of(parent));
    assert_eq!(printed["reason"], "timeout", "{printed}");
    assert_eq!(printed["sessions"][0]["status"], "working", "{printed}");

    window.until_closed(child);
    window.prompt(parent, "again");
    window.until(parent, |s| s.conversation.items().len() == 4 && done(s));

    let printed = last_printed(window.reply_of(parent));
    assert_eq!(printed["sessions"][0]["reply"], "finished", "{printed}");
}

#[test]
fn a_child_with_a_shell_in_the_background_takes_a_prompt_and_what_is_sent_at_once() {
    // The shell never ends.
    let home = Home::new(&claude_with_a_shell_in_the_background(r#"{"wait": 0}"#));
    let mut window = home.window();
    let [_, (child, key)] = parent_and_child(&mut window, &home);

    window.prompt(child, "more");
    window.until(child, |s| {
        s.conversation.items().last() == Some(&reply("yes", true))
    });
    assert_eq!(window.session(child).status(), Status::Working);
    assert_eq!(home.send(&key, &key, "more"), "{\"queued\":false}\n");
}

#[test]
fn the_background_work_of_a_child_ends_with_its_agent() {
    let home = Home::new(&claude_with_a_shell_in_the_background(
        r#"{"await_file": "shown"}, {"wait": 1000}, {"exit": 0}"#,
    ));
    let mut window = home.window();
    let [_, (child, _)] = parent_and_child(&mut window, &home);

    window.until(child, |s| s.status() == Status::Done);
    assert!(matches!(window.items(child).last(), Some(Item::Error(_))));
}

#[test]
fn ahi_wait_says_failed_for_a_child_whose_agent_died_during_background_work() {
    let home = Home::new(&claude_with_a_shell_in_the_background(
        r#"{"wait": 1000}, {"exit": 3}"#,
    ));
    let mut window = home.window();
    let parent = window.open_session(&home);

    window.prompt(parent, "delegate");
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));

    let printed = last_printed(window.reply_of(parent));
    let child = &printed["sessions"][0];
    assert_eq!(child["outcome"], "failed", "{printed}");
    let exit = if cfg!(windows) { "code" } else { "status" };
    assert_eq!(
        child["error"],
        format!("Process exited with exit {exit}: 3"),
        "{printed}"
    );
}

#[test]
fn a_restored_child_that_had_background_work_is_not_cancelled() {
    // The shell never ends.
    let home = Home::new(&claude_with_a_shell_in_the_background(r#"{"wait": 0}"#));
    let mut window = home.window();
    let [(_, _), (_, to)] = parent_and_child(&mut window, &home);
    home.stop();
    home.play(&format!(r#"[{{"ahi": ["wait", "{to}"]}}]"#));
    let mut window = home.window();
    let other = window.open_session(&home);

    turn_of(&mut window, other, "one");

    assert_eq!(told(&window, other), [(to, "completed".into())]);
}

#[test]
fn a_command_of_codex_that_goes_on_after_the_turn_keeps_the_child_working() {
    let home = Home::new(&format!(
        r#"[
            {{"named": "@agentclientprotocol/codex-acp"}},
            {START_WORK},
            {{"when": ["work", [
                {{"tool": {{"toolCallId": "1", "title": "sleep 9", "kind": "execute",
                    "status": "in_progress"}}}},
                "end_turn",
                {{"wait": 1000}},
                {{"tool_update": {{"toolCallId": "1", "status": "completed"}}}}
            ]]}}
        ]"#
    ));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();

    window.until(child, |s| {
        s.conversation.items().len() == 2 && !s.conversation.turn_open()
    });
    assert_eq!(window.session(child).status(), Status::Working);
    window.until(child, |s| s.status() == Status::Done);
    // The command is told first, so that nothing that follows the work finds it running.
    let Item::ToolCall(call) = &window.items(child)[1] else {
        panic!("{:?}", window.items(child))
    };
    assert_eq!(call.status, ToolStatus::Completed);
    window.until_closed(child);
}

#[test]
fn a_command_of_codex_that_goes_on_after_a_failed_turn_keeps_the_child_working() {
    let home = Home::new(&format!(
        r#"[
            {{"named": "@agentclientprotocol/codex-acp"}},
            {START_WORK},
            {{"when": ["work", [
                {{"tool": {{"toolCallId": "1", "title": "sleep 9", "kind": "execute",
                    "status": "in_progress"}}}},
                {{"fail": "boom"}}
            ]]}}
        ]"#
    ));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();

    window.until(child, |s| {
        matches!(s.conversation.items().last(), Some(Item::Error(_)))
    });
    window.settled(&home);
    assert_eq!(window.session(child).status(), Status::Working);
}

#[test]
fn a_session_with_no_parent_is_done_while_its_shell_runs() {
    let home = Home::new(&claude_with_a_shell_in_the_background(SHELL_ENDS));
    let mut window = home.window();
    let session = window.open_session(&home);

    window.prompt(session, "work");
    window.until(session, |s| {
        !s.conversation.items().is_empty() && !s.conversation.turn_open()
    });
    assert_eq!(window.session(session).status(), Status::Done);
    // And the Reply after the shell is no turn of its own.
    window.until(session, |s| {
        s.conversation.items().last() == Some(&reply("finished", true))
    });
    assert_eq!(window.session(session).status(), Status::Done);
}

impl Home {
    /// `ahi-cli wait` as the Session `from` runs it, left running.
    fn waiting(&self, from: &str) -> std::process::Child {
        let mut command = self.command(&["wait"]);
        command.env("AHI_SESSION", from);
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        // No one is told that the Server has taken it.
        std::thread::sleep(Duration::from_millis(500));
        child.unwrap()
    }
}

#[test]
fn cancelling_the_parent_ends_its_wait_and_not_the_child() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "child"]}, {"ahi": ["wait"]}]]},
            {"when": ["child", [{"wait": 3000}, {"reply": "still here"}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    std::thread::sleep(Duration::from_millis(500));

    window.client.send(Request::Cancel { session: parent });
    window.until(parent, done);

    assert!(window.reply_of(parent).contains("wait"), "no why");
    assert_eq!(window.session(child).conversation.status(), Status::Working);
    window.until(child, |s| s.conversation.items().len() == 2 && done(s));
    assert_eq!(window.reply_of(child), "still here");
}

#[test]
fn a_wait_that_is_over_without_an_answer_takes_nothing_that_is_sent() {
    let home = Home::new(&format!(
        r#"[{START},
            {{"when": ["end", [{{"wait": 1500}}]]}},
            {{"when": ["long", [{{"wait": 3000}}]]}},
            {{"when": ["child", [{{"wait": 60000}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(parent, to), (child, from)] = parent_and_child(&mut window, &home);
    window.prompt(child, "child");
    let title = window.session(child).title().unwrap().to_owned();
    let wrapped = |text: &str| user(&format!("<ahi from=\"{from} {title}\">{text}</ahi>"));

    // Its turn ends.
    window.prompt(parent, "end");
    let waiting = home.waiting(&to);
    window.until(parent, done);
    let output = waiting.wait_with_output().unwrap();
    assert!(!output.status.success(), "{output:?}");

    // Its `ahi-cli wait` is killed.
    window.prompt(parent, "long");
    let mut waiting = home.waiting(&to);
    waiting.kill().unwrap();
    waiting.wait().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(home.send(&from, &to, "kept"), "{\"queued\":true}\n");
    window.until(parent, |s| {
        s.conversation.items().contains(&wrapped("kept")) && done(s)
    });
}

#[test]
fn ahi_wait_that_cannot_wait_says_why() {
    let home = Home::new(
        r#"[{"when": ["go", [
            {"ahi": ["wait"]},
            {"ahi": ["wait", "nobody"]},
            {"ahi": ["wait", "--timeout", "soon"]}
        ]]}]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));

    let said = window.reply_of(parent);
    for why in ["no Child Session", "nobody", "ahi-cli wait [<session>...]"] {
        assert!(said.contains(why), "no {why:?}: {said}");
    }
}

/// A Question of one single choice.
const WHICH: &str = r#"{"body": "Pick one.", "questions": [{"prompt": "Which?", "kind": "single", "options": ["a", "b"]}]}"#;

impl Home {
    /// `ahi-cli ask` as the Session `from` runs it with `question` on its input, left running.
    fn asking(&self, from: &str, question: &str) -> std::process::Child {
        let mut command = self.command(&["ask"]);
        command.env("AHI_SESSION", from);
        command.stdin(Stdio::piped());
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(question.as_bytes()).unwrap();
        child
    }
}

/// A Child that is prompted with the id of its Parent, and a Parent with a turn open that stays.
fn asker(scenario: &str) -> (Home, Window, SessionId, String) {
    let home = Home::new(&format!(
        r#"[{START}, {{"when": ["long", [{{"wait": 60000}}]]}}{scenario}]"#
    ));
    let mut window = home.window();
    let [(parent, key), _] = parent_and_child(&mut window, &home);
    window.prompt(parent, "long");
    window.until(parent, |s| s.conversation.status() == Status::Working);
    (home, window, parent, key)
}

/// The id, and the outcome, of each Question of the Session.
fn questions(window: &Window, id: SessionId) -> Vec<(u64, Option<QuestionOutcome>)> {
    questions_of(window.session(id))
}

fn questions_of(session: &Session) -> Vec<(u64, Option<QuestionOutcome>)> {
    let items = session.conversation.items().iter();
    items
        .filter_map(|item| match item {
            Item::Question { id, outcome, .. } => Some((*id, outcome.clone())),
            _ => None,
        })
        .collect()
}

/// Waits until the Session has the Question that `asking` asks, unless that ends first.
fn until_asked(
    window: &mut Window,
    session: SessionId,
    mut asking: std::process::Child,
) -> std::process::Child {
    // No message follows one that ends without asking, which `Window::until` would wait for.
    for _ in 0..1000 {
        while let Ok(message) = window.client.messages().try_recv() {
            window.registry.follow(message);
        }
        if !questions(window, session).is_empty() || asking.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if questions(window, session).is_empty() {
        panic!("{:?}", over(asking));
    }
    asking
}

#[test]
fn ahi_ask_reads_a_question_after_a_byte_order_mark() {
    let (home, mut window, session, key) = asker("");

    let asking = home.asking(&key, &format!("\u{feff}{WHICH}"));

    let mut asking = until_asked(&mut window, session, asking);
    asking.kill().unwrap();
}

/// What an Agent types into its PowerShell as the instructions say, with Korean both ways.
#[cfg(windows)]
#[test]
fn korean_reaches_ahi_ask_from_powershell_as_the_instructions_say() {
    let instructions = ahi::mcp::instructions();
    let from = instructions
        .find("$OutputEncoding")
        .expect("no PowerShell in the instructions");
    let to =
        from + instructions[from..].find("'@ | ahi-cli ask").unwrap() + "'@ | ahi-cli ask".len();
    let typed = instructions[from..to].replace(
        "<JSON>",
        r#"{"body": "한글 본문", "questions": [{"prompt": "어느 것?", "kind": "text"}]}"#,
    );
    assert!(typed.contains("어느 것?"), "{typed}");
    let path = std::env::var_os("PATH").unwrap();
    let pwsh = std::env::split_paths(&path)
        .map(|directory| directory.join("pwsh.exe"))
        .find(|file| file.is_file());
    let shells = [Some("powershell.exe".into()), pwsh];

    for shell in shells.into_iter().flatten() {
        let shell = shell.to_str().unwrap();
        let (home, mut window, session, key) = asker("");
        let mut command = home.program(shell);
        command.args(["-NoProfile", "-NonInteractive", "-Command", &typed]);
        command.env("AHI_SESSION", &key);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let asking = command.spawn().unwrap();

        let asking = until_asked(&mut window, session, asking);
        let question = format!("{:?}", window.items(session).last().unwrap());
        println!("{shell}: {question}");
        window.client.send(Request::Submit {
            session,
            question: questions(&window, session)[0].0,
            answers: vec![Answer::Text("네, 그것".into())],
        });
        let output = over(asking);
        let printed = String::from_utf8_lossy(&output.stdout);
        println!("{shell}: {printed}");
        assert!(question.contains("한글 본문"), "{shell}: {question}");
        assert!(question.contains("어느 것?"), "{shell}: {question}");
        assert!(printed.contains("네, 그것"), "{shell}: {output:?}");
    }
}

#[test]
fn ahi_ask_prints_the_answers_that_a_window_submits() {
    let (home, mut window, session, key) = asker("");
    let first = home.asking(&key, WHICH);
    window.until(session, |s| s.conversation.status() == Status::NeedsYou);
    // Several of one Session may be open.
    let second = home.asking(
        &key,
        r#"{"questions": [{"prompt": "Sure?", "kind": "confirm"}]}"#,
    );
    let open = |s: &Session| s.conversation.items().len() == 5;
    window.until(session, open);
    let asked = questions(&window, session);
    let submit = |question, answers| Request::Submit {
        session,
        question,
        answers,
    };

    // Of no Question: ignored.
    window
        .client
        .send(submit(999, vec![Answer::Confirm(false)]));
    window
        .client
        .send(submit(asked[1].0, vec![Answer::Confirm(true)]));
    let output = over(second);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"answers\":[true]}\n"
    );
    window
        .client
        .send(submit(asked[0].0, vec![Answer::Text("b".into())]));
    let output = over(first);

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"answers\":[\"b\"]}\n"
    );
    window.until(session, |s| s.conversation.status() == Status::Working);
    assert_eq!(
        questions(&window, session)[0].1,
        Some(QuestionOutcome::Answered(vec![Answer::Text("b".into())]))
    );
}

/// What `ahi-cli ask` came to, which is not to wait for ever.
fn over(mut asking: std::process::Child) -> std::process::Output {
    for _ in 0..1000 {
        if asking.try_wait().unwrap().is_some() {
            return asking.wait_with_output().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    asking.kill().unwrap();
    panic!("`ahi-cli ask` still waits")
}

/// What an `ahi-cli ask` that got no Answers said.
fn refused(asking: std::process::Child) -> String {
    let output = over(asking);
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn needs_you(session: &Session) -> bool {
    session.conversation.status() == Status::NeedsYou
}

#[test]
fn cancelling_the_turn_cancels_its_question() {
    // Its turn goes on after the cancel, as that of an Agent whose `ahi-cli ask` has yet to return.
    let (home, mut window, session, key) =
        asker(r#", {"when": ["stubborn", ["await_cancel", {"wait": 60000}]]}"#);
    window.client.send(Request::Cancel { session });
    window.until(session, done);
    window.prompt(session, "stubborn");
    let asking = home.asking(&key, WHICH);
    window.until(session, needs_you);
    let question = questions(&window, session)[0].0;

    window.client.send(Request::Cancel { session });

    assert!(refused(asking).contains("cancelled"));
    window.until(session, |s| s.conversation.status() == Status::Working);
    let cancelled = (question, Some(QuestionOutcome::Cancelled));
    assert_eq!(
        questions(&window, session),
        std::slice::from_ref(&cancelled)
    );
    // Too late: ignored.
    window.client.send(Request::Submit {
        session,
        question,
        answers: vec![Answer::Text("a".into())],
    });
    let mut asking = home.asking(&key, WHICH);
    window.until(session, needs_you);
    assert_eq!(questions(&window, session)[0], cancelled);
    asking.kill().unwrap();
    asking.wait().unwrap();
}

#[test]
fn a_question_whose_ahi_ask_is_killed_is_cancelled() {
    let (home, mut window, session, key) = asker("");
    let mut asking = home.asking(&key, WHICH);
    window.until(session, needs_you);

    asking.kill().unwrap();
    asking.wait().unwrap();

    window.until(session, |s| s.conversation.status() == Status::Working);
    assert_eq!(
        questions(&window, session)[0].1,
        Some(QuestionOutcome::Cancelled)
    );
}

#[test]
fn the_end_of_the_turn_cancels_its_question() {
    let (home, mut window, session, key) = asker(r#", {"when": ["end", [{"wait": 1500}]]}"#);
    window.client.send(Request::Cancel { session });
    window.until(session, done);
    window.prompt(session, "end");
    let asking = home.asking(&key, WHICH);
    window.until(session, needs_you);

    window.until(session, done);

    assert!(refused(asking).contains("turn"));
    assert_eq!(
        questions(&window, session)[0].1,
        Some(QuestionOutcome::Cancelled)
    );
    // With no turn open, nothing would end a Question.
    assert!(refused(home.asking(&key, WHICH)).contains("turn"));
    assert_eq!(questions(&window, session).len(), 1);
}

#[test]
fn a_question_that_waited_as_the_server_stopped_is_restored_as_cancelled() {
    let (home, mut window, session, key) = asker("");
    let asking = home.asking(&key, WHICH);
    window.until(session, needs_you);

    home.stop();

    refused(asking);
    let window = home.window();
    let outcomes: Vec<_> = window
        .sessions()
        .flat_map(|s| questions(&window, s.id))
        .map(|(_, outcome)| outcome)
        .collect();
    assert_eq!(outcomes, [Some(QuestionOutcome::Cancelled)]);
}

#[test]
fn ahi_ask_refuses_a_question_that_cannot_be_answered() {
    let (home, mut window, session, key) = asker("");
    let bad = r#"{"questions": [{"prompt": "Which?", "kind": "single"}]}"#;

    assert!(refused(home.asking(&key, bad)).contains("options"));
    assert!(refused(home.asking(&key, "not JSON")).contains("ahi-cli ask"));
    assert!(refused(home.asking("nobody", WHICH)).contains("nobody"));
    let broken =
        r#"{"body": "```mockup\n{\n```", "questions": [{"prompt": "Which?", "kind": "text"}]}"#;
    assert!(refused(home.asking(&key, broken)).contains("Mockup 1: "));
    // The Server looks too, for an `ahi-cli` that does not.
    window.client.send(Request::Ask {
        from: key.clone(),
        question: serde_json::from_str(broken).unwrap(),
    });
    assert_eq!(window.next(), Change::Nothing);
    let why = window.registry.refused().unwrap_or_default();
    assert!(why.starts_with("Mockup 1: "), "{why}");

    // What comes after them is the next that the window is told of.
    window.client.send(Request::Cancel { session });
    window.until(session, done);
    assert!(questions(&window, session).is_empty());
}

#[test]
fn ahi_wait_of_a_parent_returns_once_a_child_asks() {
    let home = Home::new(&format!(
        r#"[{START}, {{"when": ["long", [{{"wait": 60000}}]]}}]"#
    ));
    let mut window = home.window();
    let [(parent, to), (child, from)] = parent_and_child(&mut window, &home);
    window.prompt(parent, "long");
    window.prompt(child, "long");
    window.until(child, |s| s.conversation.status() == Status::Working);
    let waiting = home.waiting(&to);

    let mut asking = home.asking(&from, WHICH);

    let output = waiting.wait_with_output().unwrap();
    let printed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed["reason"], "needs_you", "{printed}");
    assert_eq!(printed["sessions"][0]["status"], "needs_you", "{printed}");
    asking.kill().unwrap();
    asking.wait().unwrap();
}

/// Prompts, and returns the items once the turn is over.
fn turn(window: &mut Window, id: SessionId, text: &str) -> Vec<Item> {
    let before = window.items(id).len();
    window.prompt(id, text);
    window.until(id, |s| s.conversation.items().len() > before && done(s));
    window.items(id)[before..].to_vec()
}

fn replied(items: &[Item]) -> &str {
    match items {
        [Item::User(_), Item::Reply { text, .. }] => text,
        items => panic!("no reply: {items:?}"),
    }
}

#[test]
fn the_prompt_after_an_agent_died_starts_another_that_loads_the_session() {
    let scenario = r#"[{"load_session": []}, {"when": ["die", [{"exit": 1}]]}, "pid"]"#;
    let home = Home::new(scenario);
    let mut window = home.window();
    let id = window.open_session(&home);
    let first = replied(&turn(&mut window, id, "one")).to_owned();
    turn(&mut window, id, "die");
    let kept = window.items(id).to_vec();

    let second = turn(&mut window, id, "two");

    assert_ne!(replied(&second), first);
    assert_eq!(window.items(id)[..kept.len()], kept);
}

#[test]
fn the_prompt_after_an_agent_failed_to_start_tries_again() {
    let home = Home::new(r#"[{"reply": "yes"}]"#);
    std::fs::write(
        home.directory().join("config.toml"),
        "[[agents]]\nname = \"Fake\"\ncommand = \"ahi-no-such-agent\"\n",
    )
    .unwrap();
    let mut window = home.window();
    let id = window.open_session(&home);
    let guided = |s: &Session| matches!(s.conversation.items().last(), Some(Item::Guidance(_)));
    window.until(id, guided);
    // Nothing starts it again by itself, and another failure says so again.
    window.prompt(id, "one");
    window.until(id, |s| s.conversation.items().len() == 5);

    // Set up, in a Server that has only the transcript of the Session.
    home.stop();
    home.play(r#"[{"reply": "yes"}]"#);
    let mut window = home.window();
    let id = window.registry.latest().unwrap();

    assert_eq!(replied(&turn(&mut window, id, "two")), "yes");
}

#[test]
fn the_prompt_after_a_session_failed_to_load_loads_it_again() {
    let home = Home::new(r#"[{"load_session": [{"fail": "gone"}]}, {"reply": "yes"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    turn(&mut window, id, "one");
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    let failed = turn(&mut window, id, "two");
    assert_eq!(failed.last(), Some(&Item::Error("gone".into())));

    home.play(r#"[{"load_session": []}, {"reply": "back"}]"#);

    assert_eq!(replied(&turn(&mut window, id, "three")), "back");
}

#[test]
fn an_agent_that_exited_is_told_of_in_the_language_of_config_toml() {
    let home = Home::new(r#"[{"exit": 0}]"#);
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"ko\"\n{agents}")).unwrap();
    let mut window = home.window();
    let id = window.open_session(&home);

    let items = turn(&mut window, id, "hi");

    let why = "Agent 프로세스가 종료됐습니다.".into();
    assert_eq!(items, [user("hi"), Item::Error(why)]);
}

#[test]
fn a_stale_model_choice_reports_an_error_and_model_commands_still_reach_the_agent() {
    let home = Home::new(r#"["status","prompt"]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| !s.conversation.settings.is_empty());
    send_apply(&window, session, &[("model", "removed")]);
    window.prompt(session, "/model");
    window.until(session, |s| done(s) && !s.conversation.items().is_empty());
    assert!(window.items(session).contains(&reply("/model", true)));
    let c = &window.session(session).conversation;
    assert_eq!(c.settings[0].current, "a");
    assert!(c.setting_error.is_some());
}

#[test]
fn stored_agent_defaults_are_applied_before_the_first_prompt() {
    let home = Home::new(r#"["status","model_settings",{"model_id":"engine"}]"#);
    std::fs::write(
        home.directory().join("agent-model-defaults.json"),
        r#"{"Fake":[["effort","High"],["engine","b"],["context_window_size","128K"]]}"#,
    )
    .unwrap();
    let mut window = home.window();
    let session = window.open_session(&home);

    assert_eq!(replied(&turn(&mut window, session, "first")), "b/High/128K");
}

fn send_apply(window: &Window, session: SessionId, settings: &[(&str, &str)]) {
    let settings = settings
        .iter()
        .map(|&(id, value)| (id.into(), value.into()))
        .collect();
    window.client.send(Request::Apply { session, settings });
}

/// Applies what the picker of a window asks for once the user picked `picks`.
fn send_picks(window: &Window, session: SessionId, values: &[(&str, &str)]) {
    let mut picks = Picks::default();
    for &(id, value) in values {
        picks.pick(id, value.into(), id == "model");
    }
    let settings = picks.wanted(&window.session(session).conversation.settings);
    window.client.send(Request::Apply { session, settings });
}

/// Applies `settings` and waits until the Server has saved what the Agent confirmed.
fn apply(window: &mut Window, session: SessionId, settings: &[(&str, &str)]) {
    send_apply(window, session, settings);
    window.until(session, |s| s.conversation.applying());
    window.until(session, |s| !s.conversation.applying());
}

fn defaults_feedback(window: &mut Window, session: SessionId, expected: &str) {
    window.until(session, |s| {
        s.conversation
            .defaults_feedback
            .as_ref()
            .is_some_and(|message| message.starts_with(expected))
    });
}

#[test]
fn defaults_survive_a_restart_for_new_sessions_but_resume_uses_its_own_settings() {
    let home = Home::new(
        r#"[
            "status", {"load_session":[]},
            {"when":["spawn",[{"ahi":["start","Child first"]}]]},
            "model_settings"
        ]"#,
    );
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        format!(
            "language = \"en\"\n{agents}{}",
            agents.replace("\"Fake\"", "\"Other\"")
        ),
    )
    .unwrap();
    let config_before = std::fs::read(&config).unwrap();
    let mut window = home.window();
    let source = window.open_session(&home);
    window.until(source, |s| !s.conversation.settings.is_empty());
    assert_eq!(window.session(source).conversation.settings[0].current, "a");
    apply(
        &mut window,
        source,
        &[
            ("model", "b"),
            ("effort", "Medium"),
            ("context_window_size", "64K"),
        ],
    );
    // A Session that is open when another applies keeps its own.
    let chooser = window.open_session(&home);
    window.until(chooser, |s| !s.conversation.settings.is_empty());
    // The model comes first, whatever the order.
    apply(
        &mut window,
        chooser,
        &[
            ("context_window_size", "128K"),
            ("effort", "High"),
            ("model", "b"),
        ],
    );
    defaults_feedback(&mut window, chooser, "Agent Model Defaults saved for Fake.");
    assert_eq!(window.session(chooser).conversation.setting_error, None);
    assert_eq!(
        replied(&turn(&mut window, source, "source")),
        "b/Medium/64K"
    );
    window.prompt(source, "spawn");
    let child = window.child();
    window.until(child, |s| done(s) && s.conversation.items().len() == 2);
    assert_eq!(window.reply_of(child), "b/High/128K");
    window.until(source, done);
    window.client.close();
    home.stop();

    let mut window = home.window();
    let source = window
        .sessions()
        .find(|s| s.conversation.items().first() == Some(&user("source")))
        .unwrap()
        .id;
    window.client.send(Request::Inspect { session: source });
    window.until(source, |s| !s.conversation.settings.is_empty());
    assert_eq!(window.session(source).conversation.settings[0].current, "b");
    assert_eq!(
        replied(&turn(&mut window, source, "after restart")),
        "b/Medium/64K"
    );
    let regular = window.open_session(&home);
    assert_eq!(replied(&turn(&mut window, regular, "first")), "b/High/128K");
    let other = window.open_session_as(&home, "Other");
    assert_eq!(replied(&turn(&mut window, other, "first")), "a/Medium/32K");

    window
        .client
        .send(Request::ClearAgentDefaults { session: regular });
    defaults_feedback(
        &mut window,
        regular,
        "Agent Model Defaults cleared for Fake.",
    );
    assert_eq!(
        replied(&turn(&mut window, regular, "still running")),
        "b/High/128K"
    );
    assert_eq!(std::fs::read(&config).unwrap(), config_before);
    window.client.close();
    home.stop();

    let mut window = home.window();
    let fresh = window.open_session(&home);
    assert_eq!(replied(&turn(&mut window, fresh, "first")), "a/Medium/32K");
}

#[test]
fn unavailable_or_rejected_defaults_leave_the_session_usable_and_identify_each_failure() {
    let home = Home::new(r#"["status","model"]"#);
    std::fs::write(
        home.directory().join("agent-model-defaults.json"),
        r#"{"Fake":[["retired","x"],["model","b"],["effort","High"],["context_window_size","256K"]]}"#,
    )
    .unwrap();
    let mut window = home.window();
    let session = window.open_session(&home);

    assert_eq!(replied(&turn(&mut window, session, "first")), "b");
    let failures = &window.session(session).conversation.default_failures;
    assert_eq!(failures.len(), 3);
    for pair in [
        // Never offered, so there is no name for it.
        "retired = x",
        "Reasoning effort = High",
        "Context window size = 256K",
    ] {
        assert!(
            failures.iter().any(|failure| failure.starts_with(pair)),
            "{failures:?}"
        );
    }
}

#[test]
fn a_failed_defaults_write_is_reported_and_keeps_the_previous_defaults() {
    let home = Home::new(r#"["status","model"]"#);
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(config, format!("language = \"en\"\n{agents}")).unwrap();
    std::fs::write(
        home.directory().join("agent-model-defaults.json"),
        r#"{"Fake":[["model","b"]]}"#,
    )
    .unwrap();
    std::fs::create_dir(home.directory().join("agent-model-defaults.json.tmp")).unwrap();
    let mut window = home.window();
    let session = window.open_session(&home);
    assert_eq!(replied(&turn(&mut window, session, "first")), "b");
    apply(&mut window, session, &[("model", "a")]);
    let error = window.session(session).conversation.setting_error.clone();
    assert!(
        error
            .as_ref()
            .is_some_and(|e| e.starts_with("Could not save")),
        "{error:?}"
    );
    defaults_feedback(
        &mut window,
        session,
        "Could not save Agent Model Defaults for Fake.",
    );
    window.client.send(Request::ClearAgentDefaults { session });
    defaults_feedback(
        &mut window,
        session,
        "Could not clear Agent Model Defaults for Fake.",
    );

    let next = window.open_session(&home);
    assert_eq!(replied(&turn(&mut window, next, "first")), "b");
}

/// A Home whose stored Agent Model Defaults for the fake Agent are `settings`, as JSON pairs.
fn home_with_defaults(scenario: &str, settings: &str) -> Home {
    let home = Home::new(scenario);
    std::fs::write(
        home.directory().join("agent-model-defaults.json"),
        format!(r#"{{"Fake":{settings}}}"#),
    )
    .unwrap();
    home
}

#[test]
fn a_reopened_session_keeps_a_setting_its_agent_forgot() {
    let home = Home::new(r#"["status",{"load_session":[]},"model_settings"]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    turn(&mut window, session, "one");
    apply(&mut window, session, &[("model", "b")]);
    window.client.close();
    home.stop();

    let mut window = home.window();
    let session = window.registry.latest().unwrap();

    assert_eq!(replied(&turn(&mut window, session, "two")), "b/Medium/32K");
    assert_eq!(
        window.session(session).conversation.settings[0].current,
        "b"
    );
}

#[test]
fn a_session_that_failed_before_it_had_an_acp_session_keeps_its_defaults() {
    let home = home_with_defaults(r#"["status","model"]"#, r#"[["model","b"]]"#);
    std::fs::write(
        home.directory().join("config.toml"),
        "[[agents]]\nname = \"Fake\"\ncommand = \"ahi-no-such-agent\"\n",
    )
    .unwrap();
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| {
        matches!(s.conversation.items().last(), Some(Item::Guidance(_)))
    });

    home.play(r#"["status","model"]"#);

    assert_eq!(replied(&turn(&mut window, session, "first")), "b");
}

#[test]
fn a_default_that_is_valid_only_after_a_later_one_is_applied() {
    let home = home_with_defaults(
        r#"["status","model_settings"]"#,
        r#"[["model","b"],["context_window_size","128K"],["effort","High"]]"#,
    );
    let mut window = home.window();
    let session = window.open_session(&home);

    assert_eq!(replied(&turn(&mut window, session, "first")), "b/High/128K");
    let failures = &window.session(session).conversation.default_failures;
    assert_eq!(failures, &Vec::<String>::new());
}

#[test]
fn a_default_that_a_later_one_reset_is_reported() {
    let home = home_with_defaults(
        r#"["status","model_settings"]"#,
        r#"[["model","b"],["context_window_size","64K"],["effort","High"]]"#,
    );
    let mut window = home.window();
    let session = window.open_session(&home);

    assert_eq!(replied(&turn(&mut window, session, "first")), "b/High/32K");
    let failures = &window.session(session).conversation.default_failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].starts_with("Context window size = 64K"));
}

#[test]
fn a_clear_waits_for_the_apply_before_it() {
    let home = Home::new(r#"["status","model",{"slow_select":500}]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| !s.conversation.settings.is_empty());

    send_apply(&window, session, &[("model", "b")]);
    window.client.send(Request::ClearAgentDefaults { session });
    defaults_feedback(&mut window, session, "Agent Model Defaults cleared");

    let next = window.open_session(&home);
    assert_eq!(replied(&turn(&mut window, next, "first")), "a");
}

#[test]
fn a_value_that_the_new_model_lacks_is_skipped_told_and_not_saved() {
    let home = Home::new(r#"["status","model_settings"]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| !s.conversation.settings.is_empty());
    apply(&mut window, session, &[("model", "b"), ("effort", "High")]);

    apply(&mut window, session, &[("model", "a"), ("effort", "High")]);

    // By the names that the picker shows.
    let error = window.session(session).conversation.setting_error.clone();
    assert!(
        error
            .as_ref()
            .is_some_and(|e| e.starts_with("Reasoning effort = High")),
        "{error:?}"
    );
    let next = window.open_session(&home);
    assert_eq!(replied(&turn(&mut window, next, "first")), "a/Medium/32K");
}

#[test]
fn an_apply_during_a_turn_waits_for_its_end_and_every_window_knows() {
    let home = Home::new(r#"["status",{"wait":1500},"model_settings"]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| !s.conversation.settings.is_empty());
    window.prompt(session, "one");

    send_apply(&window, session, &[("model", "b")]);
    window.until(session, |s| s.conversation.applying());
    let mut second = home.window();
    assert!(second.session(session).conversation.applying());
    assert_eq!(second.status(session), Status::Working);

    second.until(session, |s| !s.conversation.applying());
    assert_eq!(second.status(session), Status::Done);
    assert_eq!(
        second.session(session).conversation.settings[0].current,
        "b"
    );
    assert_eq!(replied(&turn(&mut second, session, "two")), "b/Medium/32K");
}

#[test]
fn an_apply_during_a_turn_leaves_alone_what_the_user_did_not_pick() {
    let home = Home::new(r#"["status","toggle",{"wait":1500},"model_settings"]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| !s.conversation.settings.is_empty());
    window.prompt(session, "one");

    send_picks(&window, session, &[("model", "b")]);
    window.until(session, |s| s.conversation.applying());
    // The Session still has the old model, which the user does not ask for again.
    send_picks(&window, session, &[("fast", "true")]);
    window.until(session, |s| done(s) && !s.conversation.applying());

    let next = window.open_session(&home);
    assert_eq!(
        replied(&turn(&mut window, next, "first")),
        "b/Medium/32K/fast"
    );
}

#[test]
fn a_boolean_model_setting_is_selected_saved_and_restored() {
    let home = Home::new(r#"["status","toggle",{"load_session":[]},"model_settings"]"#);
    let mut window = home.window();
    let source = window.open_session(&home);
    window.until(source, |s| !s.conversation.settings.is_empty());
    assert!(
        window
            .session(source)
            .conversation
            .settings
            .iter()
            .any(|o| o.id == "fast" && o.current == "false"),
        "{:?}",
        window.session(source).conversation.settings
    );
    turn(&mut window, source, "one");
    apply(&mut window, source, &[("fast", "true")]);
    window.client.close();
    home.stop();

    let mut window = home.window();
    let source = window.registry.latest().unwrap();
    assert_eq!(
        replied(&turn(&mut window, source, "two")),
        "a/Medium/32K/fast"
    );
    let next = window.open_session(&home);
    assert_eq!(
        replied(&turn(&mut window, next, "first")),
        "a/Medium/32K/fast"
    );
}

#[test]
fn a_finished_turn_is_done_until_seen_and_idle_for_every_window() {
    let home = Home::new(r#"[{"load_session": []}, {"reply": "Hello"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    assert_eq!(window.status(id), Status::Idle);
    window.prompt(id, "hi");
    window.until(id, done);
    let mut other = home.window();
    assert_eq!(other.status(id), Status::Done);

    window.client.send(Request::Seen { session: id });

    window.until(id, |s| s.conversation.status() == Status::Idle);
    other.until(id, |s| s.conversation.status() == Status::Idle);

    // Seen also holds after a restart.
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    assert_eq!(window.status(id), Status::Idle);
    window.prompt(id, "again");
    window.until(id, done);
}

#[test]
fn closing_a_session_closes_its_children_and_ends_their_agents_for_good() {
    let home = Home::new(&format!(
        r#"[{{"load_session": []}}, {START}, {{"when": ["pid", ["pid"]]}}]"#
    ));
    let mut window = home.window();
    let [(parent, _), (child, _)] = parent_and_child(&mut window, &home);
    let pids: Vec<String> = [parent, child]
        .into_iter()
        .map(|id| {
            let before = window.items(id).len();
            window.prompt(id, "pid");
            window.until(id, |s| {
                s.conversation.items().len() == before + 2 && done(s)
            });
            window
                .session(id)
                .conversation
                .latest_reply()
                .unwrap()
                .into()
        })
        .collect();
    let other = window.open_session(&home);
    window.prompt(other, "stay");
    window.until(other, done);
    let mut second = home.window();

    window.client.send(Request::Close { session: parent });

    for window in [&mut window, &mut second] {
        while window.sessions().count() > 1 {
            window.next();
        }
        assert_eq!(window.sessions().next().unwrap().id, other);
    }
    for pid in &pids {
        for _ in 0..500 {
            if is_running(pid) {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(!is_running(pid), "{pid} is running");
    }
    // A prompt for a closed one starts nothing.
    window.prompt(parent, "on");
    loop {
        if let Change::Unsent { session, .. } = window.next() {
            assert_eq!(session, parent);
            break;
        }
    }

    // They stay closed, with their records kept.
    home.stop();
    let window = home.window();
    let titles: Vec<_> = window.sessions().map(|s| s.title().unwrap()).collect();
    assert_eq!(titles, ["stay"]);
    let sessions = std::fs::read_dir(home.directory().join("sessions")).unwrap();
    assert_eq!(sessions.count(), 3);
}

#[test]
fn a_closed_child_answers_its_waiting_parent_and_takes_nothing_more() {
    let home = Home::new(&format!(
        r#"[{START},
            {{"when": ["busy", [{{"wait": 60000}}]]}},
            {{"when": ["await", [{{"ahi": ["wait"]}}]]}}
        ]"#
    ));
    let mut window = home.window();
    let [(parent, from), (child, to)] = parent_and_child(&mut window, &home);
    window.prompt(child, "busy");
    window.until(child, |s| s.conversation.status() == Status::Working);
    window.prompt(parent, "await");
    window.until(parent, |s| s.conversation.status() == Status::Working);
    thread::sleep(Duration::from_millis(500));

    window.client.send(Request::Close { session: child });

    window.until(parent, |s| s.conversation.items().len() == 4 && done(s));
    let waited: serde_json::Value = serde_json::from_str(window.reply_of(parent)).unwrap();
    assert_eq!(waited["reason"], "done");
    assert_eq!(waited["sessions"][0]["id"], to.as_str());
    assert_eq!(waited["sessions"][0]["status"], "done");

    let refused = home.send(&from, &to, "one");
    assert!(refused.contains("is closed"), "{refused}");
    // Without ids, only the open Children.
    window.prompt(parent, "await");
    window.until(parent, |s| s.conversation.items().len() == 6 && done(s));
    let said = window.reply_of(parent);
    assert!(said.contains("no Child Session"), "{said}");
}

#[test]
fn ahi_send_opens_a_closed_child_again_under_its_parent() {
    let home =
        Home::new(r#"[{"when":["go",[{"ahi":["start","$AHI_SESSION","--role","reviewer"]}]]}]"#);
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    // Of the Agents that start from now on: the Child.
    home.play(
        r#"["status","roles",{"load_session":[]},{"await_file": "shown"},"role","model_settings"]"#,
    );
    window.prompt(parent, "go");
    let child = window.child();
    window.hold_open(&home, child);
    window.until(parent, |s| s.conversation.items().len() == 3 && done(s));
    window.until(child, |s| s.conversation.items().len() == 2 && done(s));
    let printed: serde_json::Value = match &window.items(parent)[2] {
        Item::Reply { text, .. } => serde_json::from_str(text).unwrap(),
        item => panic!("{item:?}"),
    };
    let to = printed["session"].as_str().unwrap().to_owned();
    let Item::User(Prompt { text: from, .. }) = &window.items(child)[0] else {
        panic!("{:?}", window.items(child))
    };
    let from = from.clone();
    let mut second = home.window();
    let before = window.items(child).to_vec();
    window.client.send(Request::Close { session: child });
    for window in [&mut window, &mut second] {
        while window.sessions().count() > 1 {
            window.next();
        }
    }

    assert_eq!(home.send(&from, &to, "more"), "{\"queued\":false}\n");

    for window in [&mut window, &mut second] {
        let reopened = window.child();
        assert_eq!(reopened, child);
        window.until(child, |s| done(s) && s.conversation.items().len() == 4);
        assert_eq!(window.session(child).parent, Some(parent));
        assert_eq!(window.items(child)[..2], before);
        let title = window.session(parent).title().unwrap();
        assert_eq!(
            window.items(child)[2],
            user(&format!("<ahi from=\"{from} {title}\">more</ahi>"))
        );
        // The Agent goes on with its session, which had the Role.
        assert_eq!(window.reply_of(child), "reviewer/ba/Medium/32K");
    }
}

/// A Parent with a Child that the user closed, each as [`parent_and_child`] gives it. The Agents
/// can load what they had.
fn closed_child() -> (Home, Window, [(SessionId, String); 2]) {
    let home = Home::new(&format!(r#"[{{"load_session": []}}, {START}]"#));
    let mut window = home.window();
    let both = parent_and_child(&mut window, &home);
    window.client.send(Request::Close { session: both[1].0 });
    while window.sessions().count() > 1 {
        window.next();
    }
    (home, window, both)
}

/// An Agent that takes a while to load a session, and then replies with each prompt.
const SLOW_LOAD: &str = r#"[{"load_session": [{"wait": 2000}]}, "prompt"]"#;

impl Home {
    /// `ahi-cli send` as the Session `from` runs it, left running.
    fn sending(&self, from: &str, to: &str, text: &str) -> std::process::Child {
        let mut command = self.command(&["send", to, text]);
        command.env("AHI_SESSION", from);
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        // No one is told that the Server has taken it.
        std::thread::sleep(Duration::from_millis(500));
        child.unwrap()
    }
}

#[test]
fn what_is_sent_while_a_child_reopens_starts_its_turns_in_order() {
    let (home, mut window, [(parent, from), (child, to)]) = closed_child();
    assert_eq!(conversations(&mut window, parent).len(), 1);
    home.play(SLOW_LOAD);

    let mut one = home.sending(&from, &to, "one");
    // Its sender is gone, and what it sent is not.
    one.kill().unwrap();
    one.wait().unwrap();
    let two = home.sending(&from, &to, "two");
    let three = home.sending(&from, &to, "three");

    // Nothing of it is there until its Agent is.
    assert_eq!(home.window().sessions().count(), 1);
    assert!(hello(&home).contains("\"sessions\":1,"));
    assert_eq!(conversations(&mut window, parent), []);
    for sent in [two, three] {
        assert_eq!(over(sent).stdout, b"{\"queued\":true}\n");
    }
    assert_eq!(window.child(), child);
    window.until(child, |s| done(s) && s.conversation.items().len() == 7);
    let said: Vec<String> = window.items(child)[1..]
        .iter()
        .filter_map(|item| match item {
            Item::User(Prompt { text, .. }) => {
                Some(text.split(['>', '<']).nth(2).unwrap().to_owned())
            }
            _ => None,
        })
        .collect();
    assert_eq!(said, ["one", "two", "three"]);
}

/// A Parent in a long turn, as `ahi-cli wait` needs, whose Child the user closed and whose `ahi-cli
/// send` another Session is about to run.
fn waiting_parent_of_a_closed_child() -> (Home, Window, [(SessionId, String); 2]) {
    let home = Home::new(&format!(
        r#"[{{"load_session": []}}, {START}, {{"when": ["long", [{{"wait": 60000}}]]}}]"#
    ));
    let mut window = home.window();
    let [(parent, from), (child, to)] = parent_and_child(&mut window, &home);
    window.client.send(Request::Close { session: child });
    window.until_closed(child);
    window.prompt(parent, "long");
    window.until(parent, |s| s.conversation.status() == Status::Working);
    (home, window, [(parent, from), (child, to)])
}

#[test]
fn ahi_wait_waits_for_the_new_turn_of_a_child_that_is_reopening() {
    let (home, _window, [(_, from), (_, to)]) = waiting_parent_of_a_closed_child();
    home.play(SLOW_LOAD);
    let sent = home.sending(&to, &to, "more");

    let without = home.waiting(&from);
    let by_id = home
        .command(&["wait", &to])
        .env("AHI_SESSION", &from)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    for waiting in [without, by_id] {
        let printed = String::from_utf8(over(waiting).stdout).unwrap();
        let printed = last_printed(&printed);
        let child = &printed["sessions"][0];
        assert_eq!(child["status"], "done", "{printed}");
        let reply = child["reply"].as_str().unwrap();
        assert!(reply.ends_with(">more</ahi>"), "{printed}");
    }
    assert!(over(sent).status.success());
}

#[test]
fn ahi_wait_is_settled_when_a_child_cannot_reopen() {
    let (home, _window, [(_, from), (_, to)]) = waiting_parent_of_a_closed_child();
    home.play(r#"[{"load_session": [{"wait": 2000}, {"fail": "boom"}]}]"#);
    let sent = home.sending(&to, &to, "more");

    let waiting = home.waiting(&from);

    let printed = String::from_utf8(over(waiting).stdout).unwrap();
    let printed = last_printed(&printed);
    assert_eq!(printed["reason"], "done", "{printed}");
    assert_eq!(printed["sessions"][0]["outcome"], "completed", "{printed}");
    assert!(refused(sent).contains("boom"));
}

#[test]
fn ahi_send_to_a_closed_session_without_an_open_parent_is_refused() {
    let (home, mut window, [(parent, from), (_, to)]) = closed_child();
    window.client.send(Request::Close { session: parent });
    while window.sessions().count() > 0 {
        window.next();
    }

    for (from, to) in [(&from, &to), (&to, &from)] {
        let said = home.send(from, to, "more");
        assert!(said.contains("is closed"), "{said}");
    }

    assert_eq!(home.window().sessions().count(), 0);
}

#[test]
fn a_child_whose_agent_cannot_start_again_stays_closed_and_ahi_send_says_why() {
    let (home, mut window, [(_, from), (child, to)]) = closed_child();

    home.play(r#"[{"load_session": [{"fail": "boom"}]}]"#);
    let said = home.send(&from, &to, "lost");
    assert!(said.contains("boom"), "{said}");
    std::fs::write(home.directory().join("config.toml"), "agents = []\n").unwrap();
    let said = home.send(&from, &to, "lost");
    assert!(said.contains("no Agent named Fake"), "{said}");
    assert_eq!(home.window().sessions().count(), 1);

    // Nothing of either is in what it had.
    home.play(r#"[{"load_session": []}, "prompt"]"#);
    assert_eq!(home.send(&from, &to, "again"), "{\"queued\":false}\n");
    assert_eq!(window.child(), child);
    window.until(child, |s| done(s) && s.conversation.items().len() >= 3);
    assert_eq!(window.items(child).len(), 3, "{:?}", window.items(child));
}

#[test]
fn closing_the_parent_of_a_child_that_is_reopening_refuses_what_was_sent() {
    let (home, window, [(parent, from), (_, to)]) = closed_child();
    home.play(SLOW_LOAD);
    let sent = home.sending(&from, &to, "more");

    window.client.send(Request::Close { session: parent });

    let said = refused(sent);
    assert!(said.contains("closed before it started"), "{said}");
    home.stop();
    assert_eq!(home.window().sessions().count(), 0);
}

#[test]
fn ahi_send_to_the_closed_child_of_a_child_that_is_only_reopening_is_refused() {
    let home = Home::new(
        r#"[{"load_session": []},
            {"when": ["go", [{"ahi": ["start", "child"]}]]},
            {"when": ["child", [{"ahi": ["start", "grand"]}]]},
            {"await_file": "shown"}]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    let grand = window.child();
    // Which keeps the Child above it open too.
    window.hold_open(&home, grand);
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    window.until(child, |s| s.conversation.items().len() == 2 && done(s));
    window.until(grand, |s| !s.conversation.items().is_empty() && done(s));
    let started = |window: &Window, by| -> String {
        let printed: serde_json::Value = serde_json::from_str(window.reply_of(by)).unwrap();
        printed["session"].as_str().unwrap().to_owned()
    };
    let (of_child, of_grand) = (started(&window, parent), started(&window, child));
    // Closing the Child closes what is below it.
    window.client.send(Request::Close { session: child });
    while window.sessions().count() > 1 {
        window.next();
    }
    home.play(r#"[{"load_session": [{"wait": 2000}, {"fail": "boom"}]}]"#);
    let one = home.sending(&of_child, &of_child, "one");

    home.play(SLOW_LOAD);
    let two = home.sending(&of_child, &of_grand, "two");

    let said = refused(two);
    assert!(said.contains("is closed"), "{said}");
    assert!(refused(one).contains("boom"));
    assert!(hello(&home).contains("\"sessions\":1,"));
}

#[test]
fn a_child_that_was_reopening_as_the_server_stopped_stays_closed() {
    let (home, _window, [(_, from), (_, to)]) = closed_child();
    home.play(SLOW_LOAD);
    let sent = home.sending(&from, &to, "more");

    home.stop();

    assert!(!over(sent).status.success());
    assert_eq!(home.window().sessions().count(), 1);
}

#[test]
fn a_terminal_runs_a_shell_in_its_space_and_shows_its_colors() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);

    window.type_in(
        id,
        in_shell(
            "printf '\\033[31mred\\033[0m\\n'; pwd -P\r",
            "echo \"$([char]27)[31mred$([char]27)[0m\"; (Get-Location).ProviderPath\r",
        ),
    );

    // As given on Windows, where the canonical form is not what a shell says.
    let directory = if cfg!(windows) {
        home.0.path().to_owned()
    } else {
        real(home.0.path())
    };
    let directory = directory.to_str().unwrap();
    window.until_screen(id, |screen| {
        screen.lines().any(|line| line == "red") && screen.replace('\n', "").contains(directory)
    });
    let red = window.spans(id).find(|span| span.text == "red").unwrap();
    assert_eq!(red.fg, Color::Indexed(1));
}

#[test]
fn korean_text_typed_into_a_terminal_reaches_its_shell_and_shows() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);

    window.type_in(id, "echo '한글 입력'\r");

    window.until_screen(id, |screen| screen.lines().any(|line| line == "한글 입력"));
}

#[test]
fn ctrl_c_stops_the_program_in_front_of_a_terminal() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    window.type_in(id, in_shell("sleep 60\r", "ping -n 60 127.0.0.1\r"));
    // Until it runs.
    thread::sleep(Duration::from_secs(1));

    window.type_in(id, "\u{3}");
    // What is typed before the prompt is back would be dropped along with the program.
    let stopped = in_shell("^C", "Control-C");
    window.until_screen(id, |screen| {
        let after = screen.split_once(stopped).map(|(_, after)| after);
        after.is_some_and(|after| after.contains(in_shell("$", ">")))
    });
    // Quoted, so that only what it prints is the word.
    window.type_in(id, "echo stop''ped\r");

    window.until_screen(id, |screen| screen.contains("stopped"));
}

#[test]
#[cfg(unix)] // What it types is of `sh`, and ConPTY keeps such a query to itself.
fn a_shell_that_asks_for_the_background_is_told_that_of_the_theme() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    // The answer is 24 bytes, which come as what is typed does.
    let ask = "stty raw -echo; printf '\\033]11;?\\007'; \
               a=$(dd bs=1 count=24 2>/dev/null | tr -d '\\007'); stty sane; echo \"bg=${a#*:}\"\r";

    window.type_in(id, ask);
    window.until_line(id, "bg=ffff/ffff/ffff");

    window.client.send(Request::Theme { dark: true });
    window.type_in(id, ask);
    window.until_line(id, "bg=2626/2626/2424");
}

#[test]
fn a_terminal_takes_the_size_of_the_window_that_typed_last() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    let second = home.window();
    let wide = Size {
        cols: 100,
        rows: 30,
    };
    let narrow = Size { cols: 60, rows: 10 };
    let size = in_shell(
        "stty size",
        "echo \"$([Console]::WindowHeight) $([Console]::WindowWidth)\"",
    );
    let asked = format!("{size}\r");
    let cleared = format!("clear; {size}\r");
    window.type_at(id, &asked, wide);
    window.until_screen(id, |screen| screen.lines().any(|line| line == "30 100"));

    // One that only shows it does not change it.
    second.client.send(Request::Resize {
        terminal: id,
        size: narrow,
    });
    thread::sleep(Duration::from_millis(200));
    window.type_at(id, &cleared, wide);
    window.until_screen(id, |screen| screen.starts_with("30 100"));

    second.type_at(id, &cleared, narrow);
    window.until_screen(id, |screen| screen.starts_with("10 60"));
    // Once the one that typed is gone, the other may resize it.
    second.client.close();
    window.client.send(Request::Resize {
        terminal: id,
        size: wide,
    });
    window.type_at(id, &cleared, wide);
    window.until_screen(id, |screen| screen.starts_with("30 100"));
    assert_eq!(
        window.registry.terminal(id).unwrap().screen.rows.len(),
        usize::from(wide.rows)
    );
}

/// The id of the process of the shell, as it says.
fn shell_pid(window: &mut Window, id: TerminalId) -> String {
    let printed = |screen: &str| {
        let line = screen
            .lines()
            .find_map(|line| line.strip_prefix("pid="))
            .map(str::to_owned);
        line.filter(|pid| pid.parse::<u32>().is_ok())
    };
    window.type_in(id, in_shell("echo pid=$$\r", "echo pid=$PID\r"));
    window.until_screen(id, |screen| printed(screen).is_some());
    printed(&window.screen(id)).unwrap()
}

#[test]
fn a_shell_and_its_screen_go_on_while_the_window_is_closed() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    let pid = shell_pid(&mut window, id);
    window.type_in(id, "sleep 1; echo slept\r");
    window.client.close();

    let mut window = home.window();

    assert!(window.screen(id).contains(&format!("pid={pid}")));
    window.until_screen(id, |screen| screen.lines().any(|line| line == "slept"));
    window.type_in(id, "clear\r");
    window.until_screen(id, |screen| !screen.contains("pid="));
    assert_eq!(shell_pid(&mut window, id), pid);

    home.stop();
    for _ in 0..500 {
        if is_running(&pid) {
            thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(!is_running(&pid), "{pid} is running");
}

#[test]
fn a_terminal_closes_in_every_window_once_its_shell_is_over() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    let other = window.open_terminal(&home);
    let mut second = home.window();

    window.type_in(id, "exit\r");

    for window in [&mut window, &mut second] {
        while window.registry.terminal(id).is_some() {
            window.next();
        }
        assert!(window.registry.terminal(other).is_some());
    }
    assert!(home.window().registry.terminal(id).is_none());
}

#[cfg(unix)] // What it types is of `sh`; the Server does the same for any shell.
#[test]
fn a_flood_of_output_reaches_a_window_as_few_screens() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);

    window.type_in(id, "yes | head -n 300000; echo flooded\r");

    let mut changes = 0;
    while !window.screen(id).lines().any(|line| line == "flooded") {
        window.next();
        changes += 1;
    }
    assert!(changes < 1000, "{changes} changes");
    // One that attaches then has the same screen.
    window.type_in(id, "clear; echo still\r");
    window.until_screen(id, |screen| screen.starts_with("still\n"));
    assert_eq!(home.window().screen(id), window.screen(id));
}

#[cfg(unix)] // What it types is of `sh`; the Server does the same for any shell.
#[test]
fn a_window_that_reads_nothing_does_not_multiply_the_screens_of_the_others() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    let mut stalled = UnixStream::connect(home.directory().join(client::SOCKET)).unwrap();
    let hello = Request::Hello {
        version: VERSION.into(),
    };
    writeln!(stalled, "{}", serde_json::to_string(&hello).unwrap()).unwrap();

    window.type_in(id, "seq 1 1000000000\r");
    // Long enough for the stalled one to be held back.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        window.next();
    }

    let (start, mut screens) = (Instant::now(), 0);
    while start.elapsed() < Duration::from_secs(1) {
        window.next();
        screens += 1;
    }
    // One a frame is about 60.
    assert!(screens < 120, "{screens} screens in a second");
}

#[test]
fn a_window_scrolls_back_and_typing_returns_to_the_bottom() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    window.type_in(id, in_shell("seq 1 100\r", "1..100\r"));
    window.until_screen(id, |screen| screen.lines().any(|line| line == "100"));

    window.client.send(Request::Scroll {
        terminal: id,
        lines: 1000,
    });
    window.until_screen(id, |screen| screen.lines().any(|line| line == "1"));
    assert!(
        window
            .registry
            .terminal(id)
            .unwrap()
            .screen
            .cursor
            .is_none()
    );
    // Another window is shown the same.
    let shown = window.screen(id);
    assert_eq!(home.window().screen(id), shown);

    window.type_in(id, "\r");
    window.until_screen(id, |screen| screen.lines().any(|line| line == "100"));
    assert!(
        window
            .registry
            .terminal(id)
            .unwrap()
            .screen
            .cursor
            .is_some()
    );
}

#[test]
fn the_text_between_two_cells_is_copied_as_it_was_written() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    // A line that wraps once, then one of wide characters, then both scroll out of sight.
    let long = "x".repeat(100);
    let numbers = in_shell("seq 1 40", "1..40");
    window.type_in(
        id,
        &format!("clear; echo {long}; echo '한글 끝'; {numbers}\r"),
    );
    window.until_screen(id, |screen| screen.lines().any(|line| line == "40"));
    window.client.send(Request::Scroll {
        terminal: id,
        lines: 1000,
    });
    window.until_screen(id, |screen| screen.contains("한글 끝"));
    let screen = &window.registry.terminal(id).unwrap().screen;
    let at = |wanted: &str| {
        let row = screen.rows.iter().position(|row| row.text() == wanted);
        screen.top + row.unwrap()
    };
    let from = Place {
        line: at(&"x".repeat(80)),
        col: 0,
    };
    // The second column of `글`.
    let to = Place {
        line: at("한글 끝"),
        col: 3,
    };
    // Dragged upwards.
    window.client.send(Request::Copy {
        terminal: id,
        from: to,
        to: from,
    });

    let copied = loop {
        if let Change::Copied { text, .. } = window.next() {
            break text;
        }
    };

    assert_eq!(copied, format!("{long}\n한글"));
}

#[cfg(unix)] // What it types is of `sh`; the Server does the same for any shell.
#[test]
fn a_place_keeps_its_line_as_the_scrollback_drops_older_ones() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    // More than the scrollback keeps.
    window.type_in(id, "seq 1 12000\r");
    window.until_screen(id, |screen| screen.lines().any(|line| line == "12000"));
    let screen = &window.registry.terminal(id).unwrap().screen;
    let row = screen.rows.iter().position(|row| row.text() == "11990");
    let line = screen.top + row.unwrap();
    let (from, to) = (Place { line, col: 0 }, Place { line, col: 4 });
    let copy = |window: &mut Window| {
        window.client.send(Request::Copy {
            terminal: id,
            from,
            to,
        });
        loop {
            if let Change::Copied { text, .. } = window.next() {
                return text;
            }
        }
    };

    window.type_in(id, "seq 20001 20500\r");
    window.until_screen(id, |screen| screen.lines().any(|line| line == "20500"));

    assert_eq!(copy(&mut window), "11990");

    // Once the line itself is dropped, there is nothing to copy.
    window.type_in(id, "seq 30001 42000\r");
    window.until_screen(id, |screen| screen.lines().any(|line| line == "42000"));

    assert_eq!(copy(&mut window), "");
}

#[cfg(unix)] // What it types is of `sh`, and ConPTY keeps some of this to itself.
#[test]
fn a_window_learns_what_the_program_asked_of_its_cursor_mouse_and_paste() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);

    // Held on, as the shell asks for its own once it has the terminal again.
    window.type_in(
        id,
        "printf '\\033[?1002h\\033[?1006h\\033[?2004h\\033[?1049h\\033[5 q한\\b\\b'; sleep 30\r",
    );

    let asked = Modes {
        app_cursor: false,
        bracketed_paste: true,
        mouse: Some(Mouse {
            report: Report::Drags,
            sgr: true,
        }),
        wheel_arrows: true,
    };
    // Over the wide character, as a bar.
    let cursor = |screen: &Screen| {
        let cursor = screen.cursor?;
        Some((cursor.col, cursor.cols, cursor.shape))
    };
    loop {
        let screen = &window.registry.terminal(id).unwrap().screen;
        if screen.modes == asked && cursor(screen) == Some((0, 2, Shape::Bar)) {
            break;
        }
        window.next();
    }
}

/// Opens a Session, has it say the id that its Agent knows it by, and closes it.
fn closed_session(window: &mut Window, home: &Home) -> String {
    let id = window.open_session(home);
    let conversation = turn(window, id, "session");
    let acp = replied(&conversation).to_owned();
    window.client.send(Request::Close { session: id });
    while window.registry.session(id).is_some() {
        window.next();
    }
    acp
}

/// The past conversations that the Server lists for the Session.
fn conversations(window: &mut Window, session: SessionId) -> Vec<PastConversation> {
    window.client.send(Request::Conversations { session });
    loop {
        if let Change::Conversations {
            session: of,
            conversations,
            problem,
        } = window.next()
        {
            assert_eq!((of, problem), (session, None));
            return conversations;
        }
    }
}

impl Window {
    /// Says that the window has the Session in front of the user, or none.
    fn show(&self, session: Option<SessionId>) {
        self.client.send(Request::Showing { session });
    }

    /// Waits until the Server has handled what this window sent, and the window has what came of
    /// what was handled before.
    fn settled(&mut self, home: &Home) {
        self.space(home.0.path());
    }

    /// Shows the Child, which so stays open, and then lets its turn, which awaits the file `shown`, go on.
    fn hold_open(&mut self, home: &Home, child: SessionId) {
        self.show(Some(child));
        self.settled(home);
        std::fs::write(home.0.path().join("shown"), "").unwrap();
    }

    /// Waits until the Session is closed, as a window no longer holds it then.
    fn until_closed(&mut self, id: SessionId) {
        while self.registry.session(id).is_some() {
            self.next();
        }
    }
}

const SESSIONS: &str = r#"[{"load_session": []}, {"when": ["session", ["session"]]}]"#;

#[test]
fn closed_sessions_and_conversations_made_outside_are_listed_once_newest_first() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let acp = closed_session(&mut window, &home);
    let current = window.open_session(&home);
    home.play(&format!(
        r#"[{{"load_session": []}}, {{"listed": [
            ["outside-old", "Long ago", "2000-01-01T00:00:00Z"],
            ["{acp}", "As the Agent calls it", "2001-01-01T00:00:00Z"],
            ["outside-new", "Later", "2999-01-01T00:00:00+09:00"]
        ]}}]"#
    ));

    let listed = conversations(&mut window, current);

    let listed: Vec<_> = listed
        .iter()
        .map(|c| (c.id.as_str(), c.title.as_deref(), c.open))
        .collect();
    assert_eq!(
        listed,
        [
            ("outside-new", Some("Later"), false),
            (acp.as_str(), Some("session"), false),
            ("outside-old", Some("Long ago"), false),
        ]
    );
}

#[test]
fn an_agent_that_cannot_list_gives_only_what_ahi_stored() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let acp = closed_session(&mut window, &home);
    // Kept across a restart.
    home.stop();
    let mut window = home.window();
    let current = window.open_session(&home);

    let listed = conversations(&mut window, current);

    let listed: Vec<_> = listed.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(listed, [acp.as_str()]);
}

#[test]
fn a_conversation_that_cannot_be_read_is_told_of_and_the_session_stays_open() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let closed = window.open_session(&home);
    turn_of(&mut window, closed, "session");
    let past = window.session(closed).conversation.latest_reply().unwrap();
    window.close(closed);
    home.stop();
    let sessions = home.directory().join("sessions");
    let session = std::fs::read_dir(sessions).unwrap().next().unwrap();
    // A directory in its place fails to read.
    let transcript = session.unwrap().path().join("transcript.jsonl");
    std::fs::remove_file(&transcript).unwrap();
    std::fs::create_dir(&transcript).unwrap();
    let mut window = home.window();
    let current = window.open_session(&home);

    window.client.send(Request::Resume {
        session: current,
        conversation: past,
    });

    let problem = loop {
        if let Change::Problem(problem) = window.next() {
            break problem;
        }
    };
    assert!(problem.contains("transcript.jsonl"), "{problem}");
    window.settled(&home);
    assert_eq!(
        window.sessions().map(|s| s.id).collect::<Vec<_>>(),
        [current]
    );
}

/// Chooses `conversation` in place of the Session, and returns what the window is then to show.
fn resume_in_place(window: &mut Window, session: SessionId, conversation: &str) -> SessionId {
    window.client.send(Request::Resume {
        session,
        conversation: conversation.into(),
    });
    loop {
        match window.next() {
            Change::SessionOpened {
                session,
                yours: true,
            } => {
                while window.sessions().count() > 1 {
                    window.next();
                }
                return session;
            }
            Change::Resumed(session) => return session,
            _ => {}
        }
    }
}

#[test]
fn a_closed_session_is_reopened_in_the_place_of_the_current_one() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let acp = closed_session(&mut window, &home);
    let current = window.open_session(&home);
    window.prompt(current, "stay");
    window.until(current, done);

    let resumed = resume_in_place(&mut window, current, &acp);

    assert_eq!(window.items(resumed)[0], user("session"));
    assert!(window.registry.session(current).is_none());
    // It goes on in the session it had, and stays open while the other stays closed.
    assert_eq!(replied(&turn(&mut window, resumed, "session")), acp);
    home.stop();
    let mut window = home.window();
    let titles: Vec<_> = window.sessions().map(|s| s.title().unwrap()).collect();
    assert_eq!(titles, ["session"]);
    let open = window.registry.latest().unwrap();
    // The one that was closed for it can be chosen again.
    let listed = conversations(&mut window, open);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title.as_deref(), Some("stay"));
}

#[test]
fn a_resumed_conversation_takes_the_tab_of_the_current_session() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let acp = closed_session(&mut window, &home);
    let before = window.open_terminal(&home);
    let current = window.open_session(&home);
    let after = window.open_terminal(&home);

    let resumed = resume_in_place(&mut window, current, &acp);

    let tabs = [
        Tab::Terminal(before),
        Tab::Session(resumed),
        Tab::Terminal(after),
    ];
    let tabs_in_it = |window: &Window| window.registry.space_of(resumed).unwrap().tabs();
    assert_eq!(tabs_in_it(&window), tabs);
    // So does a window that attaches later.
    assert_eq!(tabs_in_it(&home.window()), tabs);
}

#[test]
fn a_conversation_of_another_space_is_reopened_in_the_space_of_the_current_session() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let sub = home.0.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    // Added before the shell of another Space moves there, which would be the one to take.
    let space = window.space(&sub);
    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "cd sub; claude session\r");
    let session = window.opened_by_command();
    let acp = answered(&mut window, session, "session");
    window.close(session);
    window.client.send(Request::OpenSession {
        space,
        agent: "Claude Code".into(),
        from: None,
    });
    let current = loop {
        if let Change::SessionOpened { session, .. } = window.next() {
            break session;
        }
    };

    let resumed = resume_in_place(&mut window, current, &acp);

    let space = window.registry.space_of(resumed).unwrap();
    assert_eq!(space.directory, sub);
    assert_eq!(space.tabs(), [Tab::Session(resumed)]);
    home.stop();
    let window = home.window_running("/bin/sh");
    let open = window.registry.latest().unwrap();
    assert_eq!(window.registry.space_of(open).unwrap().directory, sub);
}

#[test]
fn a_reopened_child_has_a_tab_of_its_own_and_keeps_it() {
    let home = Home::new(&format!(
        r#"[{{"load_session": []}}, {START}, {{"when": ["session", ["session"]]}}]"#
    ));
    let mut window = home.window();
    let [_, (child, _)] = parent_and_child(&mut window, &home);
    let before = window.items(child).len();
    window.prompt(child, "session");
    window.until(child, |s| {
        s.conversation.items().len() == before + 2 && done(s)
    });
    let conversation = window.session(child).conversation.latest_reply();
    let acp = conversation.unwrap();
    window.client.send(Request::Close { session: child });
    while window.registry.session(child).is_some() {
        window.next();
    }
    let current = window.open_session(&home);

    window.client.send(Request::Resume {
        session: current,
        conversation: acp,
    });
    while window.registry.session(current).is_some() {
        window.next();
    }

    assert!(
        window.registry.spaces()[0]
            .tabs()
            .contains(&Tab::Session(child))
    );
    home.stop();
    let window = home.window();
    let tabs = window.registry.spaces()[0].tabs();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
}

#[test]
fn a_conversation_made_outside_is_opened_with_its_history() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let current = window.open_session(&home);
    home.play(
        r#"[{"load_session": [{"said": "Fix it"}, {"thought": "Where?"}, {"reply": "Fixed."},
            {"said": "Thanks"}]},
            {"when": ["session", ["session"]]}]"#,
    );

    let resumed = resume_in_place(&mut window, current, "outside-1");
    window.until(resumed, |s| s.conversation.status() == Status::Idle);

    let thought = Item::Thought {
        text: "Where?".into(),
        ended: true,
    };
    let history = [
        user("Fix it"),
        thought,
        reply("Fixed.", true),
        user("Thanks"),
    ];
    assert_eq!(window.items(resumed), history);
    assert!(window.registry.session(current).is_none());
    assert_eq!(replied(&turn(&mut window, resumed, "session")), "outside-1");
    // The history is ahi's from now on.
    home.stop();
    let window = home.window();
    let resumed = window.registry.latest().unwrap();
    assert_eq!(window.items(resumed).len(), 6);
    assert_eq!(window.items(resumed)[..4], history);
}

#[test]
fn a_prompt_while_a_history_is_read_is_queued_and_sent_after_it() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let current = window.open_session(&home);
    home.play(r#"[{"load_session": [{"said": "Fix it"}, {"wait": 1000}]}, "prompt"]"#);
    let resumed = resume_in_place(&mut window, current, "outside-1");
    window.until(resumed, |s| s.conversation.status() == Status::Working);

    window.prompt(resumed, "then this");

    window.until(resumed, |s| queued(s).eq(["then this"]));
    window.until(resumed, |s| s.conversation.items().len() == 3 && done(s));
    assert_eq!(
        window.items(resumed),
        [user("Fix it"), user("then this"), reply("then this", true)]
    );
}

#[test]
fn a_conversation_that_is_open_is_only_selected() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let first = window.open_session(&home);
    let acp = replied(&turn(&mut window, first, "session")).to_owned();
    let current = window.open_session(&home);
    let listed = conversations(&mut window, current);
    assert_eq!(
        (listed[0].id.as_str(), listed[0].open),
        (acp.as_str(), true)
    );

    assert_eq!(resume_in_place(&mut window, current, &acp), first);

    assert_eq!(window.sessions().count(), 2);
}

#[test]
fn a_window_closes_a_terminal_and_ends_its_shell() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    let pid = shell_pid(&mut window, id);
    let mut second = home.window();

    window.client.send(Request::CloseTerminal { terminal: id });

    for window in [&mut window, &mut second] {
        while window.registry.terminal(id).is_some() {
            window.next();
        }
    }
    for _ in 0..500 {
        if !is_running(&pid) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!is_running(&pid), "{pid} is running");
}

#[cfg(windows)] // Elsewhere it is the shell that ends its jobs, and not all shells do.
#[test]
fn closing_a_terminal_ends_what_runs_in_its_shell() {
    let home = Home::new("[]");
    let mut window = home.window();
    let id = window.open_terminal(&home);
    window.type_in(
        id,
        "$p = Start-Process ping '-n 60 127.0.0.1' -NoNewWindow -PassThru; echo pid=$($p.Id); \
         ping -n 60 127.0.0.1\r",
    );
    let printed = |screen: &str| {
        let line = screen.lines().find_map(|line| line.strip_prefix("pid="));
        line.filter(|pid| pid.parse::<u32>().is_ok())
            .map(str::to_owned)
    };
    window.until_screen(id, |screen| printed(screen).is_some());
    let pid = printed(&window.screen(id)).unwrap();
    assert!(is_running(&pid));

    window.client.send(Request::CloseTerminal { terminal: id });

    let gone = (0..500).any(|_| {
        thread::sleep(Duration::from_millis(20));
        !is_running(&pid)
    });
    assert!(gone, "{pid} is still running");
}

#[cfg(windows)] // Elsewhere the directories that installers use are searched from the start.
#[ignore = "writes the PATH of the user in the registry"]
#[test]
fn an_agent_installed_after_the_server_started_is_found() {
    let home = Home::new("[]");
    let agent = fake(&home.directory(), r#"[{"reply": "here"}]"#);
    let installed = home.0.path().join("installed");
    std::fs::create_dir(&installed).unwrap();
    std::fs::copy(&agent.command, installed.join("later-agent.exe")).unwrap();
    let config = format!(
        "[[agents]]\nname = \"Later\"\ncommand = \"later-agent\"\nargs = {:?}\n",
        agent.args
    );
    std::fs::write(home.directory().join("config.toml"), config).unwrap();
    let mut window = home.window();
    let powershell = |script: &str| {
        let output = Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .env("ADDED", &installed)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    // Not there yet, which the user is told, with what to do.
    let id = window.open_session_as(&home, "Later");
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() >= 2 && done(s));
    assert_eq!(window.session(id).conversation.latest_reply(), None);

    // As an installer does.
    powershell(
        "$old = [Environment]::GetEnvironmentVariable('Path', 'User'); \
         [Environment]::SetEnvironmentVariable('Path', $old + ';' + $env:ADDED, 'User')",
    );
    let before = window.items(id).len();
    window.prompt(id, "again");
    window.until(id, |s| {
        s.conversation.items().len() >= before + 2 && done(s)
    });

    powershell(
        "$old = [Environment]::GetEnvironmentVariable('Path', 'User'); \
         [Environment]::SetEnvironmentVariable('Path', $old.Replace(';' + $env:ADDED, ''), 'User')",
    );
    assert_eq!(window.items(id).last(), Some(&reply("here", true)));
}

#[test]
fn closing_a_space_ends_its_terminals_and_sessions_and_no_others() {
    let home = Home::new("[]");
    let mut window = home.window();
    let terminal = window.open_terminal(&home);
    let session = window.open_session(&home);
    let elsewhere = tempfile::tempdir().unwrap();
    let space = window.space(elsewhere.path());
    window
        .client
        .send(Request::OpenTerminal { space, from: None });
    let kept = loop {
        if let Change::TerminalOpened { terminal, .. } = window.next() {
            break terminal;
        }
    };

    let space = window.space(home.0.path());
    window.client.send(Request::CloseSpace { space });

    while window.registry.terminal(terminal).is_some() || window.registry.session(session).is_some()
    {
        window.next();
    }
    assert!(window.registry.terminal(kept).is_some());
    let attached = home.window();
    assert!(attached.registry.terminal(terminal).is_none());
    assert!(attached.registry.session(session).is_none());
}

impl Window {
    /// The shell of a new Space, which this window asked for.
    fn new_space(&mut self) -> TerminalId {
        self.client.send(Request::NewSpace);
        self.terminal_opened()
    }

    /// A new Session in the Space.
    fn session_in(&mut self, space: SpaceId) -> SessionId {
        self.client.send(Request::OpenSession {
            space,
            agent: "Fake".into(),
            from: None,
        });
        loop {
            if let Change::SessionOpened { session, yours } = self.next() {
                assert!(yours);
                return session;
            }
        }
    }

    #[cfg(unix)]
    /// The Terminals of each Space.
    fn terminals(&self) -> Vec<Vec<TerminalId>> {
        let spaces = self.registry.spaces().iter();
        spaces
            .map(|space| space.terminals.iter().map(|t| t.id).collect())
            .collect()
    }
}

#[cfg(unix)] // Windows takes the home directory from the system, so a test has none of its own.
#[test]
fn two_new_spaces_are_both_in_the_home_directory_and_every_window_sees_two() {
    let home = Home::new("[]");
    let mut window = home.window();
    let mut second = home.window();

    let first = window.new_space();
    let other = window.new_space();

    while second.registry.terminal(other).is_none() {
        second.next();
    }
    for window in [&window, &second, &home.window()] {
        assert_eq!(window.terminals(), [vec![first], vec![other]]);
        for space in window.registry.spaces() {
            assert_eq!(space.directory, home.0.path());
        }
    }
}

#[test]
fn closing_one_of_two_spaces_of_a_directory_leaves_the_terminal_and_session_of_the_other() {
    let home = Home::new("[]");
    let mut window = home.window();
    let closed = window.new_space();
    let kept = window.new_space();
    let [first, other] = window.registry.spaces() else {
        panic!("two Spaces")
    };
    let (first, other) = (first.id, other.id);
    let [ended, session] = [first, other].map(|space| window.session_in(space));

    window.client.send(Request::CloseSpace { space: first });

    while window.registry.terminal(closed).is_some() || window.registry.session(ended).is_some() {
        window.next();
    }
    for window in [&window, &home.window()] {
        let space = window.registry.space(other).unwrap();
        assert_eq!(space.tabs(), [Tab::Terminal(kept), Tab::Session(session)]);
        assert!(window.registry.space(first).unwrap().tabs().is_empty());
    }
}

/// What each tab of each Space is called, a Terminal by its name and a Session by its title.
fn tab_names(window: &Window) -> Vec<(SpaceId, Vec<String>)> {
    let named = |tab| match tab {
        Tab::Terminal(id) => window.registry.terminal(id).unwrap().name.clone(),
        Tab::Session(id) => window.session(id).title().map(str::to_owned),
    };
    let spaces = window.registry.spaces().iter();
    spaces
        .map(|space| {
            let tabs = space.tabs().into_iter();
            (space.id, tabs.map(|tab| named(tab).unwrap()).collect())
        })
        .collect()
}

#[test]
fn two_spaces_of_a_directory_keep_their_tabs_and_order_over_a_restart() {
    let home = Home::new(r#"[{"reply": "yes"}]"#);
    let mut window = home.window();
    let build = window.new_space();
    let test = window.new_space();
    let spaces: Vec<SpaceId> = window.registry.spaces().iter().map(|s| s.id).collect();
    // Opened across the two in turn, so that their order is not that of the Spaces.
    let review = window.session_in(spaces[1]);
    let fix = window.session_in(spaces[0]);
    window.client.send(Request::OpenTerminal {
        space: spaces[0],
        from: None,
    });
    let logs = window.terminal_opened();
    for (tab, name) in [
        (Tab::Terminal(build), "build"),
        (Tab::Terminal(test), "test"),
        (Tab::Terminal(logs), "logs"),
        (Tab::Session(review), "review"),
        (Tab::Session(fix), "fix"),
    ] {
        window.client.send(Request::Rename {
            tab,
            name: name.into(),
        });
    }
    // A Session that nothing was said in is not kept.
    turn(&mut window, review, "hi");
    turn(&mut window, fix, "hi");
    while window.registry.terminal(logs).unwrap().name.is_none() {
        window.next();
    }
    let expected = [
        (spaces[0], ["build", "fix", "logs"]),
        (spaces[1], ["test", "review", ""]),
    ]
    .map(|(space, names)| {
        let names = names.into_iter().filter(|name| !name.is_empty());
        (space, names.map(str::to_owned).collect::<Vec<_>>())
    });
    assert_eq!(tab_names(&window), expected);

    home.stop();

    assert_eq!(tab_names(&home.window()), expected);
}

/// What ahi stored while a directory was one Space: a shell named `build` and an open
/// conversation in `one`, a shell named `logs` in `two`, and a closed conversation in `one`.
fn stored_without_space_ids(home: &Home) -> (PathBuf, PathBuf) {
    let (one, two) = (home.0.path().join("one"), home.0.path().join("two"));
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    let write = |file: &str, value: serde_json::Value| {
        let file = home.directory().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, value.to_string()).unwrap();
    };
    write("spaces.json", serde_json::json!([one, two]));
    let shell = |directory: &Path, name: &str| serde_json::json!({"terminal": {"directory": directory, "name": name, "session": null}});
    write(
        "layout.json",
        serde_json::json!([
            {"directory": one, "tabs": [shell(&one, "build"), {"session": "1-1-1"}]},
            {"directory": two, "tabs": [shell(&two, "logs")]},
        ]),
    );
    for (key, title, open) in [("1-1-1", "open", true), ("1-1-2", "closed", false)] {
        write(
            &format!("sessions/{key}/session.json"),
            serde_json::json!({
                "directory": one, "agent": "Fake", "acp": {"id": title, "loads": true},
                "title": title, "status": "Idle", "open": open, "created": 1, "changed": 1
            }),
        );
        write(
            &format!("sessions/{key}/transcript.jsonl"),
            serde_json::json!({"user": title}),
        );
    }
    (one, two)
}

#[test]
fn what_was_stored_without_space_ids_is_restored_as_a_space_a_directory() {
    let home = Home::new("[]");
    let (one, two) = stored_without_space_ids(&home);

    // Again from what the first run stored, with ids.
    for run in ["first", "second"] {
        let mut window = home.window();

        let [first, second] = window.registry.spaces() else {
            panic!("{run}: two Spaces")
        };
        assert_eq!([&first.directory, &second.directory], [&one, &two], "{run}");
        let names: Vec<_> = tab_names(&window).into_iter().map(|(_, t)| t).collect();
        assert_eq!(names, [vec!["build", "open"], vec!["logs"]], "{run}");
        let session = window.registry.latest().unwrap();
        let past = conversations(&mut window, session);
        let past: Vec<_> = past.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(past, ["closed"], "{run}");
        home.stop();
    }
}

#[test]
fn conversations_stored_without_space_ids_stay_in_their_space_when_it_moves() {
    let home = Home::new("[]");
    let (one, _) = stored_without_space_ids(&home);
    let sub = one.join("sub");
    let mut window = home.window();
    let space = &window.registry.spaces()[0];
    let (id, build) = (space.id, space.terminals[0].id);
    window.until_prompt(build);
    window.type_in(build, "mkdir sub; cd sub; echo moved\r");
    while window.registry.space(id).unwrap().directory.file_name() != sub.file_name() {
        window.next();
    }
    home.stop();

    let mut window = home.window();

    let [moved, _] = window.registry.spaces() else {
        let spaces = window.registry.spaces().iter();
        let spaces: Vec<_> = spaces.map(|s| &s.directory).collect();
        panic!("not the two Spaces that there were: {spaces:?}")
    };
    assert_eq!(moved.id, id);
    assert_eq!(tab_names(&window)[0].1, ["build", "open"]);
    let session = window.registry.latest().unwrap();
    let past = conversations(&mut window, session);
    let past: Vec<_> = past.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(past, ["closed"]);
}

#[test]
fn a_child_session_is_opened_in_the_space_of_its_parent() {
    let home = Home::new(&format!("[{START}]"));
    let mut window = home.window();
    window.new_space();
    window.new_space();
    // The younger of two in one directory, which the directory alone would not pick.
    let space = window.registry.spaces()[1].id;
    let parent = window.session_in(space);

    window.prompt(parent, "go");
    let child = window.child();

    for window in [&window, &home.window()] {
        assert_eq!(window.registry.space_of(child).unwrap().id, space);
    }
}

#[cfg(unix)] // Windows takes the home directory from the system, so a test has none of its own.
#[test]
fn a_directory_is_added_as_the_oldest_open_space_that_is_in_it() {
    let home = Home::new("[]");
    let mut window = home.window();
    window.new_space();
    window.new_space();
    let spaces: Vec<SpaceId> = window.registry.spaces().iter().map(|s| s.id).collect();

    assert_eq!(window.space(home.0.path()), spaces[0]);
    window.client.send(Request::CloseSpace { space: spaces[0] });
    assert_eq!(window.space(home.0.path()), spaces[1]);
    // A closed one does not count.
    window.client.send(Request::CloseSpace { space: spaces[1] });
    let added = window.space(home.0.path());
    assert!(!spaces.contains(&added), "{added:?}");
}

#[cfg(unix)] // Windows does not go by `SHELL`.
#[test]
fn a_new_space_whose_shell_does_not_start_is_not_there_and_the_window_is_told_why() {
    let home = Home::new("[]");
    // A directory passes for an executable, and its name has ahi run it as `sh`.
    let shell = home.0.path().join("sh");
    std::fs::create_dir(&shell).unwrap();
    let mut server = home.command(&["server"]);
    let mut window =
        Window::of(client::connect(&home.directory(), server.env("SHELL", &shell)).unwrap());

    window.client.send(Request::NewSpace);

    let Change::Problem(why) = window.next() else {
        panic!("no Problem")
    };
    assert!(why.contains("shell"), "{why}");
    assert!(window.registry.spaces().is_empty());
    assert!(home.window().registry.spaces().is_empty());
}

#[cfg(unix)]
/// What each Space is called, in the order they were made.
fn space_names(window: &Window) -> Vec<String> {
    window.registry.spaces().iter().map(Space::name).collect()
}

impl Window {
    #[cfg(unix)]
    fn until_names(&mut self, expected: &[&str]) {
        while space_names(self) != expected {
            self.next();
        }
    }
}

#[cfg(unix)] // Windows takes the home directory from the system, so a test has none of its own.
#[test]
fn a_space_is_named_after_where_its_first_tab_now_is_and_home_is_a_tilde() {
    let home = Home::new("[]");
    let mut window = home.window();
    let mut second = home.window();
    let first = window.new_space();
    assert_eq!(space_names(&window), ["~"]);

    window.type_in(first, "mkdir sub && cd sub\r");

    window.until_names(&["sub"]);
    second.until_names(&["sub"]);
    assert_eq!(space_names(&home.window()), ["sub"]);
    window.type_in(first, "cd\r");
    window.until_names(&["~"]);
}

#[cfg(unix)] // Windows takes the home directory from the system, so a test has none of its own.
#[test]
fn a_space_keeps_its_name_while_another_tab_moves_and_takes_that_of_the_next_without_its_first() {
    let home = Home::new("[]");
    let mut window = home.window();
    let first = window.new_space();
    let space = window.registry.spaces()[0].id;
    // It works where the Space now is, which is home.
    let session = window.session_in(space);
    window
        .client
        .send(Request::OpenTerminal { space, from: None });
    let last = window.terminal_opened();

    window.type_in(last, "mkdir other && cd other && echo moved\r");
    window.until_line(last, "moved");
    assert_eq!(space_names(&window), ["~"]);

    window.type_in(first, "mkdir sub && cd sub\r");
    window.until_names(&["sub"]);
    // The Session is next, whose Agent works at home.
    window
        .client
        .send(Request::CloseTerminal { terminal: first });
    window.until_names(&["~"]);
    window.close(session);
    window.until_names(&["other"]);
}

#[cfg(unix)] // Windows takes the home directory from the system, so a test has none of its own.
#[test]
fn a_directory_is_added_as_the_space_that_is_now_there() {
    let home = Home::new("[]");
    let sub = home.0.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut window = home.window();
    let first = window.new_space();
    let moved = window.registry.spaces()[0].id;
    window.type_in(first, "cd sub\r");
    window.until_names(&["sub"]);

    assert_eq!(window.space(&sub), moved);
    assert_ne!(window.space(home.0.path()), moved);
}

#[test]
fn a_directory_added_twice_before_its_first_tab_is_one_space() {
    let home = Home::new("[]");
    let mut window = home.window();

    let first = window.space(home.0.path());

    assert_eq!(window.space(home.0.path()), first);
    // Unless it was closed since.
    window.client.send(Request::CloseSpace { space: first });
    assert_ne!(window.space(home.0.path()), first);
}

#[test]
fn a_renamed_tab_has_its_name_in_every_window() {
    let home = Home::new("[]");
    let mut window = home.window();
    let terminal = window.open_terminal(&home);
    let session = window.open_session(&home);
    let mut second = home.window();

    for (tab, name) in [
        (Tab::Terminal(terminal), "build"),
        (Tab::Session(session), "review"),
    ] {
        window.client.send(Request::Rename {
            tab,
            name: format!(" {name} "),
        });
    }

    let named = |window: &Window| {
        let terminal = window.registry.terminal(terminal).unwrap().name.clone();
        let session = window.session(session).title().map(str::to_owned);
        (terminal, session)
    };
    let expected = (Some("build".to_owned()), Some("review".to_owned()));
    for window in [&mut window, &mut second] {
        while named(window) != expected {
            window.next();
        }
    }
    assert_eq!(named(&home.window()), expected);

    // No name gives back the one it would have.
    window.client.send(Request::Rename {
        tab: Tab::Terminal(terminal),
        name: " ".into(),
    });
    while named(&window).0.is_some() {
        window.next();
    }
}

/// What the Agents of the commands play: each step is for a prompt that names what it replies.
const COMMANDS: &str = r#"[{"load_session": [{"said": "Earlier"}, {"reply": "Yes."}]},
    "status",
    {"when": ["cwd", ["cwd"]]},
    {"when": ["model", ["model"]]},
    {"when": ["session", ["session"]]}]"#;

/// A HOME with the Agents that `claude`, `codex` and `kiro-cli` open, programs of those names that
/// say how they were run, and on Unix shell files that put those first on `PATH`.
fn home_with_commands(scenario: &str) -> Home {
    let home = Home::new(scenario);
    let agent = fake(&home.directory(), scenario);
    let config: String = ["Claude Code", "Codex", "Kiro"]
        .map(|name| {
            format!(
                "[[agents]]\nname = {name:?}\ncommand = {:?}\nargs = {:?}\n",
                agent.command, agent.args
            )
        })
        .concat();
    std::fs::write(home.directory().join("config.toml"), config).unwrap();
    let own = home.0.path().join("own");
    std::fs::create_dir(&own).unwrap();
    for name in ["claude", "codex", "kiro-cli"] {
        write_own(&own, name);
    }
    let rc = "PS1='$ '\nexport PATH=\"$HOME/own:$PATH\"\n";
    for file in [".profile", ".bash_profile", ".zshrc"] {
        std::fs::write(home.0.path().join(file), rc).unwrap();
    }
    home
}

/// A program of `name` that prints `own <name> [<argument>]...`, and ends with 7 for `--fail`.
#[cfg(unix)]
fn write_own(directory: &Path, name: &str) {
    let program = directory.join(name);
    let script = format!(
        "#!/bin/sh\nprintf 'own {name}'; printf ' [%s]' \"$@\"; echo\n[ \"$1\" != --fail ] || exit 7\n"
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// As the one of Unix, a batch file as `npm` installs them. With `--wait` it runs `ping`, which
/// Ctrl+C stops, and then ends with 5.
#[cfg(windows)]
fn write_own(directory: &Path, name: &str) {
    let script = format!(
        "@echo off\r\n\
         if \"%~1\"==\"--wait\" goto wait\r\n\
         set \"first=%~1\"\r\n\
         set \"out=own {name}\"\r\n\
         :next\r\n\
         if [%1]==[] goto done\r\n\
         set \"out=%out% [%~1]\"\r\n\
         shift\r\n\
         goto next\r\n\
         :done\r\n\
         echo %out%\r\n\
         if \"%first%\"==\"--fail\" exit /b 7\r\n\
         exit /b 0\r\n\
         :wait\r\n\
         echo waiting\r\n\
         ping -n 60 127.0.0.1 >nul\r\n\
         exit /b 5\r\n"
    );
    std::fs::write(directory.join(format!("{name}.cmd")), script).unwrap();
}

/// The shells of this system that a user's files can be tested for. Windows has PowerShell alone,
/// whatever this says.
fn shells() -> impl Iterator<Item = &'static str> {
    let all = ["/bin/sh", "/bin/bash", "/bin/zsh"];
    let all = all.into_iter().filter(|shell| Path::new(shell).exists());
    all.chain(cfg!(windows).then_some("powershell"))
}

impl Home {
    /// A window of a Server whose Terminals run `shell`, where `SHELL` says which.
    fn window_running(&self, shell: &str) -> Window {
        let mut server = self.command(&["server"]);
        server.env("SHELL", shell).env_remove("ZDOTDIR");
        Window::of(client::connect(&self.directory(), &mut server).unwrap())
    }
}

impl Window {
    /// A new Terminal with the programs of `own` first on `PATH`, ahead of all but the commands
    /// of ahi.
    fn open_terminal_with_own(&mut self, home: &Home) -> TerminalId {
        let terminal = self.open_terminal(home);
        // The shell files of the HOME did so on Unix.
        if cfg!(windows) {
            let own = home.0.path().join("own");
            let own = own.to_str().unwrap();
            let typed = format!("$env:Path = '{own};' + $env:Path; echo ready\r");
            self.type_in(terminal, &typed);
            self.until_line(terminal, "ready");
        }
        terminal
    }

    /// The Session that a command in a Terminal opens.
    fn opened_by_command(&mut self) -> SessionId {
        loop {
            if let Change::SessionOpened { session, yours } = self.next() {
                assert!(!yours);
                return session;
            }
        }
    }

    fn tabs(&self) -> Vec<Tab> {
        self.registry.spaces()[0].tabs()
    }

    fn close(&mut self, session: SessionId) {
        self.client.send(Request::Close { session });
        while self.registry.session(session).is_some() {
            self.next();
        }
    }

    /// The major version of the PowerShell of the Terminal, which is 5 without PowerShell 7.
    fn powershell_version(&mut self, terminal: TerminalId) -> String {
        let told = |screen: &str| {
            let mut lines = screen.lines();
            lines.find_map(|line| line.strip_prefix("major=").map(str::to_owned))
        };
        let asked = "echo \"major=$($PSVersionTable.PSVersion.Major)\"\r";
        self.type_in(terminal, asked);
        self.until_screen(terminal, |screen| told(screen).is_some());
        told(&self.screen(terminal)).unwrap()
    }

    /// Waits for a line that is `line`, then clears the screen.
    fn until_line(&mut self, terminal: TerminalId, line: &str) {
        self.until_screen(terminal, |screen| screen.lines().any(|l| l == line));
        self.type_in(terminal, "clear\r");
        self.until_screen(terminal, |screen| !screen.lines().any(|l| l == line));
    }
}

/// The reply of the only turn of the Session, whose prompt is `prompt`.
fn answered(window: &mut Window, session: SessionId, prompt: &str) -> String {
    window.until(session, |s| s.conversation.items().len() >= 2 && done(s));
    let items = window.items(session);
    assert_eq!(items[items.len() - 2], user(prompt));
    replied(&items[items.len() - 2..]).to_owned()
}

#[test]
fn a_command_takes_the_tab_of_its_terminal_until_its_session_closes() {
    for shell in shells() {
        let home = home_with_commands(COMMANDS);
        let mut window = home.window_running(shell);
        let terminal = window.open_terminal(&home);
        window.type_in(
            terminal,
            &format!("mkdir sub; cd sub; claude cwd; echo back={}\r", status()),
        );

        let session = window.opened_by_command();

        let directory = home.0.path().join("sub");
        assert_eq!(real(answered(&mut window, session, "cwd")), real(directory));
        assert_eq!(window.session(session).agent, "Claude Code");
        assert_eq!(window.registry.spaces().len(), 1);
        assert_eq!(window.tabs(), [Tab::Session(session)], "{shell}");
        // One that attaches later sees the same.
        assert_eq!(
            home.window().registry.spaces()[0].tabs(),
            [Tab::Session(session)]
        );

        window.close(session);

        assert_eq!(window.tabs(), [Tab::Terminal(terminal)]);
        window.until_line(terminal, "back=0");
        home.stop();
    }
}

/// Types `command` in a new Terminal of `window`, and returns the Terminal and the Session that
/// opens.
fn typed(window: &mut Window, home: &Home, command: &str) -> (TerminalId, SessionId) {
    let terminal = window.open_terminal(home);
    window.type_in(terminal, &format!("{command}\r"));
    (terminal, window.opened_by_command())
}

#[test]
fn the_prompt_and_the_model_of_a_command_are_those_of_its_session() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");

    for (command, agent, model) in [
        ("claude model", "Claude Code", "a"),
        ("claude --model b model", "Claude Code", "b"),
        ("claude model --model=b", "Claude Code", "b"),
        ("codex model", "Codex", "a"),
        ("codex -m b model", "Codex", "b"),
        ("codex --model=b model", "Codex", "b"),
        ("kiro-cli chat model", "Kiro", "a"),
        ("kiro-cli chat --model b model", "Kiro", "b"),
        ("kiro-cli chat model --model=b", "Kiro", "b"),
    ] {
        let (_, session) = typed(&mut window, &home, command);
        assert_eq!(answered(&mut window, session, "model"), model, "{command}");
        assert_eq!(window.session(session).agent, agent, "{command}");
        window.close(session);
    }

    // With nothing, it waits for its first prompt.
    for command in ["claude", "kiro-cli", "kiro-cli chat"] {
        let (_, session) = typed(&mut window, &home, command);
        assert_eq!(window.items(session), [], "{command}");
        assert!(!window.session(session).picks, "{command}");
        window.close(session);
    }

    // After `chat`, the name of a command of Kiro is a prompt.
    let (_, session) = typed(&mut window, &home, "kiro-cli chat update");
    window.until(session, |s| !s.conversation.items().is_empty() && done(s));
    assert_eq!(window.items(session)[0], user("update"));
}

#[test]
fn the_model_of_a_command_is_that_of_a_conversation_made_outside_that_it_resumes() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");

    for command in [
        "claude --resume outside-1 --model b model",
        "codex resume outside-2 -m b model",
    ] {
        let (_, session) = typed(&mut window, &home, command);
        window.until(session, |s| s.conversation.items().len() == 4 && done(s));
        assert_eq!(replied(&window.items(session)[2..]), "b", "{command}");
        window.close(session);
    }
}

#[test]
fn a_command_resumes_the_conversation_that_it_names_or_continues_the_last_one() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let (_, session) = typed(&mut window, &home, "claude session");
    let acp = answered(&mut window, session, "session");
    window.close(session);

    // One that ahi has goes on in the session it had.
    for command in [
        format!("claude --resume {acp}"),
        format!("claude --resume={acp}"),
        format!("claude -r {acp}"),
        "claude --continue".into(),
        "claude -c".into(),
    ] {
        let (terminal, session) = typed(&mut window, &home, &command);
        assert_eq!(window.items(session)[0], user("session"), "{command}");
        assert_eq!(window.tabs().last(), Some(&Tab::Session(session)));
        assert_eq!(replied(&turn(&mut window, session, "session")), acp);
        window.close(session);
        assert_eq!(window.tabs().last(), Some(&Tab::Terminal(terminal)));
    }

    // One made outside comes with its history, and then takes the prompt.
    for command in [
        "claude --resume outside-1 session",
        "codex resume outside-2 session",
    ] {
        let (_, session) = typed(&mut window, &home, command);
        window.until(session, |s| s.conversation.items().len() == 4 && done(s));
        let history = [user("Earlier"), reply("Yes.", true), user("session")];
        assert_eq!(window.items(session)[..3], history, "{command}");
        window.close(session);
    }
    let (_, session) = typed(&mut window, &home, "codex resume --last");
    assert_eq!(window.items(session)[0], user("Earlier"));
    assert_eq!(window.session(session).agent, "Codex");
}

#[test]
fn kiro_cli_resumes_the_conversation_that_it_names_or_continues_the_last_one() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let (_, session) = typed(&mut window, &home, "kiro-cli chat session");
    let acp = answered(&mut window, session, "session");
    window.close(session);

    for command in [
        "kiro-cli -r".into(),
        "kiro-cli --resume".into(),
        "kiro-cli chat -r".into(),
        format!("kiro-cli --resume-id {acp}"),
        format!("kiro-cli chat --resume-id={acp}"),
    ] {
        let (_, session) = typed(&mut window, &home, &command);
        assert_eq!(window.items(session)[0], user("session"), "{command}");
        assert_eq!(window.session(session).agent, "Kiro", "{command}");
        window.close(session);
    }

    let (_, session) = typed(
        &mut window,
        &home,
        "kiro-cli chat --resume-id outside-1 session",
    );
    window.until(session, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(window.items(session)[0], user("Earlier"));
}

#[test]
fn a_command_that_resumes_no_named_conversation_has_the_user_pick_one() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let (_, session) = typed(&mut window, &home, "claude session");
    answered(&mut window, session, "session");
    window.close(session);

    for command in [
        "claude --resume",
        "claude -r",
        "codex resume",
        "kiro-cli --resume-picker",
        "kiro-cli --list",
        "kiro-cli chat --resume-picker",
    ] {
        let (_, session) = typed(&mut window, &home, command);
        assert!(window.session(session).picks, "{command}");
        assert_eq!(window.items(session), []);
        window.close(session);
    }
}

#[test]
fn the_model_and_the_prompt_of_a_command_go_to_the_conversation_that_the_user_picks() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let (_, session) = typed(&mut window, &home, "claude session");
    let stored = answered(&mut window, session, "session");
    window.close(session);

    // One that ahi has, and one made outside.
    for (command, picked) in [
        ("claude model --resume --model b", stored.as_str()),
        ("claude --model b model -r", "outside-1"),
    ] {
        let (_, placeholder) = typed(&mut window, &home, command);
        assert_eq!(window.items(placeholder), [], "{command}");

        let picked = resume_in_place(&mut window, placeholder, picked);

        window.until(picked, |s| s.conversation.items().len() == 4 && done(s));
        assert_eq!(window.items(picked)[2], user("model"), "{command}");
        assert_eq!(replied(&window.items(picked)[2..]), "b", "{command}");
        window.close(picked);
    }
}

#[test]
fn a_command_says_why_it_cannot_continue_or_resume() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);

    let status = status();
    window.type_in(terminal, &format!("claude -c; echo status={status}\r"));
    window.until_line(terminal, "status=1");

    window.type_in(terminal, "claude session\r");
    let session = window.opened_by_command();
    let acp = answered(&mut window, session, "session");
    let other = window.open_terminal(&home);
    window.type_in(
        other,
        &format!("claude --resume {acp}; echo status={status}\r"),
    );
    window.until_screen(other, |screen| screen.contains("status=1"));
    assert_eq!(window.sessions().count(), 1);

    // Not an older one in place of the last, which is open.
    window.close(session);
    window.type_in(terminal, "clear; claude session\r");
    let older = window.opened_by_command();
    answered(&mut window, older, "session");
    window.close(older);
    window.type_in(terminal, "clear; claude session\r");
    let last = window.opened_by_command();
    answered(&mut window, last, "session");
    let third = window.open_terminal(&home);
    window.type_in(third, &format!("claude -c; echo status={status}\r"));
    window.until_screen(third, |screen| {
        screen.contains("already open") && screen.contains("status=1")
    });
    assert_eq!(window.sessions().count(), 1);
}

#[test]
fn a_command_that_a_session_cannot_stand_for_runs_the_program_of_the_user() {
    for shell in shells() {
        let home = home_with_commands(COMMANDS);
        let mut window = home.window_running(shell);
        let terminal = window.open_terminal_with_own(&home);

        for (command, printed) in [
            ("claude mcp list", "own claude [mcp] [list]"),
            ("claude update", "own claude [update]"),
            ("claude -p 'count them'", "own claude [-p] [count them]"),
            ("claude --version", "own claude [--version]"),
            (
                "claude --dangerously-skip-permissions hi",
                "own claude [--dangerously-skip-permissions] [hi]",
            ),
            ("claude one two", "own claude [one] [two]"),
            ("claude -c -r x", "own claude [-c] [-r] [x]"),
            ("claude --model", "own claude [--model]"),
            ("codex exec hi", "own codex [exec] [hi]"),
            ("codex resume --all", "own codex [resume] [--all]"),
            ("kiro-cli whoami", "own kiro-cli [whoami]"),
            ("kiro-cli --version", "own kiro-cli [--version]"),
            // Without `chat`, a word is no prompt.
            ("kiro-cli hi", "own kiro-cli [hi]"),
            ("kiro-cli --model b", "own kiro-cli [--model] [b]"),
            ("kiro-cli -r chat", "own kiro-cli [-r] [chat]"),
            ("kiro-cli chat one two", "own kiro-cli [chat] [one] [two]"),
            ("kiro-cli chat chat hi", "own kiro-cli [chat] [chat] [hi]"),
            ("kiro-cli chat --list", "own kiro-cli [chat] [--list]"),
            (
                "kiro-cli chat --agent x",
                "own kiro-cli [chat] [--agent] [x]",
            ),
            (
                "kiro-cli chat --resume=x",
                "own kiro-cli [chat] [--resume=x]",
            ),
            (
                "kiro-cli chat --resume-id",
                "own kiro-cli [chat] [--resume-id]",
            ),
            (
                "kiro-cli -r --resume-picker",
                "own kiro-cli [-r] [--resume-picker]",
            ),
            ("kiro-cli chat -a hi", "own kiro-cli [chat] [-a] [hi]"),
            ("echo x | kiro-cli chat hi", "own kiro-cli [chat] [hi]"),
            ("echo x | claude hi", "own claude [hi]"),
            (
                in_shell("claude hi | cat", "claude hi | Write-Output"),
                "own claude [hi]",
            ),
            (&format!("claude --fail; echo code={}", status()), "code=7"),
        ] {
            window.type_in(terminal, &format!("{command}\r"));
            window.until_line(terminal, printed);
        }
        // Windows PowerShell 5.1 drops an empty argument, so that its `claude ''` is `claude`.
        if cfg!(windows) && window.powershell_version(terminal) == "5" {
            window.type_in(terminal, "claude ''\r");
            let session = window.opened_by_command();
            window.close(session);
        } else {
            window.type_in(terminal, "claude ''\r");
            window.until_line(terminal, "own claude []");
        }
        assert_eq!(window.sessions().count(), 0, "{shell}");
        home.stop();
    }
}

#[cfg(windows)] // Only a batch file, as npm installs one on Windows, takes no newline.
#[test]
fn an_argument_with_a_newline_reaches_the_program_that_npm_installed() {
    let home = home_with_commands(COMMANDS);
    // The script that npm puts beside the batch file, which PowerShell runs outside ahi.
    let script = r"$got = @($args | ForEach-Object { '[' + $_.Replace([string][char]10, '\n') + ']' })
$piped = if ([Console]::IsInputRedirected) { [Console]::In.ReadToEnd().Trim() }
Write-Output ('own claude ' + ($got -join ' ') + $piped)
if ($args[0] -eq '--fail') { exit 7 }
exit 0
";
    std::fs::write(home.0.path().join("own").join("claude.ps1"), script).unwrap();
    let mut window = home.window();
    let terminal = window.open_terminal_with_own(&home);

    for (command, printed) in [
        (
            "claude --fail \"it's`n한글\"; echo code=$LASTEXITCODE",
            ["own claude [--fail] [it's\\n한글]", "code=7"],
        ),
        (
            "'piped' | claude -p \"a`nb\"; echo code=$LASTEXITCODE",
            ["own claude [-p] [a\\nb]piped", "code=0"],
        ),
    ] {
        window.type_in(terminal, &format!("{command}\r"));
        window.until_screen(terminal, |screen| {
            printed
                .iter()
                .all(|printed| screen.lines().any(|line| line == *printed))
        });
        window.type_in(terminal, "clear\r");
        window.until_screen(terminal, |screen| !screen.contains("own claude"));
    }
    assert_eq!(window.sessions().count(), 0);
}

#[cfg(windows)] // Elsewhere the command becomes the program, with nothing between them.
#[test]
fn ctrl_c_reaches_the_program_of_the_user_and_not_the_command_that_runs_it() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window();
    let terminal = window.open_terminal_with_own(&home);
    window.type_in(terminal, "claude --wait\r");
    window.until_screen(terminal, |screen| {
        screen.lines().any(|line| line == "waiting")
    });
    thread::sleep(Duration::from_secs(1));

    window.type_in(terminal, "\u{3}");

    // `cmd`, which reads the batch file, asks whether to leave it.
    window.until_screen(terminal, |screen| screen.contains("(Y/N)"));
    window.type_in(terminal, "n\r");
    window.until_screen(terminal, |screen| {
        let after = screen.split_once("(Y/N)").map(|(_, after)| after);
        after.is_some_and(|after| after.contains("PS "))
    });
    // Told by the command that waited for the program. On a line of its own, as Ctrl+C ends the
    // rest of the one that it stops.
    window.type_in(terminal, "echo code=$LASTEXITCODE\r");
    window.until_screen(terminal, |screen| {
        screen.lines().any(|line| line == "code=5")
    });
}

#[test]
fn the_commands_of_an_earlier_ahi_are_replaced_when_the_server_starts() {
    let home = home_with_commands(COMMANDS);
    // As an older `ahi-cli` left one.
    let shim = home.directory().join("shim");
    std::fs::create_dir(&shim).unwrap();
    std::fs::write(shim.join(in_shell("claude", "claude.exe")), "of before").unwrap();
    let mut window = home.window_running("/bin/sh");

    let (_, session) = typed(&mut window, &home, "claude");

    assert_eq!(window.session(session).agent, "Claude Code");
}

#[test]
fn an_agent_that_config_toml_does_not_list_leaves_its_command_alone() {
    let home = home_with_commands(COMMANDS);
    // Only the Agent named `Fake`.
    home.play(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal_with_own(&home);

    window.type_in(terminal, "claude hi\r");

    window.until_line(terminal, "own claude [hi]");
}

#[test]
fn a_command_that_is_ended_closes_its_session() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);
    // PowerShell has no job of a program that a terminal is for, so Ctrl+C ends it there.
    window.type_in(terminal, in_shell("claude &\r", "claude\r"));
    let session = window.opened_by_command();

    window.type_in(terminal, in_shell("kill %1\r", "\u{3}"));
    while window.registry.session(session).is_some() {
        window.next();
    }

    assert_eq!(window.tabs(), [Tab::Terminal(terminal)]);
}

#[test]
fn a_shell_that_ends_takes_the_session_of_its_terminal_with_it() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);
    window.type_in(
        terminal,
        in_shell("echo pid=$$; claude\r", "echo pid=$PID; claude\r"),
    );
    let session = window.opened_by_command();
    window.until_screen(terminal, |screen| {
        screen.contains("\npid=") || screen.starts_with("pid=")
    });
    let screen = window.screen(terminal);
    let pid = screen.lines().find_map(|line| line.strip_prefix("pid="));

    let mut kill = Command::new(in_shell("kill", "taskkill"));
    let force: &[&str] = if cfg!(windows) {
        &["/F", "/PID"]
    } else {
        &["-9"]
    };
    kill.args(force).arg(pid.unwrap()).status().unwrap();

    while window.registry.terminal(terminal).is_some() || window.registry.session(session).is_some()
    {
        window.next();
    }
    assert_eq!(window.tabs(), []);
}

#[test]
fn closing_a_space_ends_a_session_of_a_command_and_the_shell_below_it() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);
    let pid = shell_pid(&mut window, terminal);
    window.type_in(terminal, "claude\r");
    let session = window.opened_by_command();

    let space = window.space(home.0.path());
    window.client.send(Request::CloseSpace { space });

    while window.registry.terminal(terminal).is_some() || window.registry.session(session).is_some()
    {
        window.next();
    }
    assert_eq!(window.tabs(), []);
    for _ in 0..500 {
        if !is_running(&pid) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!is_running(&pid), "{pid} is running");
}

#[test]
fn resume_in_the_session_of_a_command_keeps_the_place_of_its_terminal() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "claude; echo back\r");
    let current = window.opened_by_command();

    let resumed = resume_in_place(&mut window, current, "outside-1");

    assert_eq!(window.tabs(), [Tab::Session(resumed)]);
    window.close(resumed);
    window.until_line(terminal, "back");
}

/// The name and the directory of the shell of each tab of the first Space, which are all Terminals.
fn named_directories(window: &mut Window) -> Vec<(Option<String>, PathBuf)> {
    let tabs = window.tabs();
    tabs.into_iter()
        .map(|tab| {
            let Tab::Terminal(id) = tab else {
                panic!("{tab:?} is no Terminal")
            };
            let at = window.pwd(id);
            let name = window.registry.terminal(id).unwrap().name.clone();
            (name, at)
        })
        .collect()
}

#[test]
fn a_restarted_server_has_its_terminals_in_their_order_with_their_names_and_directories() {
    for killed in [false, true] {
        let home = Home::new("[]");
        let mut server = home.command(&["server"]).spawn().unwrap();
        while !home.has_socket() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut window = home.window();
        let first = window.open_terminal(&home);
        let second = window.open_terminal(&home);
        window.type_in(first, "mkdir sub; cd sub; echo moved\r");
        window.until_line(first, "moved");
        window.client.send(Request::Rename {
            tab: Tab::Terminal(second),
            name: "build".into(),
        });
        while window.registry.terminal(second).unwrap().name.is_none() {
            window.next();
        }
        if killed {
            // Longer than a change waits to be saved.
            thread::sleep(Duration::from_secs(1));
            server.kill().unwrap();
        } else {
            home.stop();
        }
        server.wait().unwrap();

        let mut window = home.window();

        let root = real(home.0.path());
        assert_eq!(
            named_directories(&mut window),
            [(None, root.join("sub")), (Some("build".to_owned()), root),],
            "killed: {killed}"
        );
    }
}

#[test]
fn a_restored_session_has_its_place_among_the_tabs_and_closing_it_returns_to_that_shell() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let first = window.open_terminal(&home);
    window.type_in(first, "mkdir sub; cd sub; claude cwd\r");
    let session = window.opened_by_command();
    answered(&mut window, session, "cwd");
    window.client.send(Request::Seen { session });
    window.until(session, |s| s.conversation.status() == Status::Idle);
    let space = window.registry.space_of(session).unwrap().id;
    window
        .client
        .send(Request::OpenTerminal { space, from: None });
    window.terminal_opened();
    home.stop();

    let mut window = home.window_running("/bin/sh");

    let tabs = window.tabs();
    let [Tab::Session(session), Tab::Terminal(_)] = tabs[..] else {
        panic!("{tabs:?}")
    };
    assert_eq!(window.status(session), Status::Idle);
    let terminal = window.session(session).terminal.unwrap();

    window.close(session);

    assert_eq!(window.tabs(), [Tab::Terminal(terminal), tabs[1]]);
    window.type_in(
        terminal,
        in_shell(
            "clear; basename \"$PWD\"\r",
            "clear; Split-Path -Leaf $PWD\r",
        ),
    );
    window.until_screen(terminal, |screen| screen.lines().any(|line| line == "sub"));
}

#[test]
fn what_was_stored_without_a_layout_still_loads() {
    let home = Home::new(r#"[{"reply": "yes"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    turn(&mut window, id, "hi");
    window.open_terminal(&home);
    home.stop();
    std::fs::remove_file(home.directory().join("layout.json")).unwrap();

    let window = home.window();

    let tabs = window.tabs();
    assert!(matches!(tabs[..], [Tab::Session(_)]), "{tabs:?}");
}

impl Window {
    /// Asks the Server to close, and returns whether an Agent or a program keeps it from doing so
    /// at once. `None` once it is closed.
    fn ask_close(&mut self, closing: Closing) -> Option<(bool, bool)> {
        self.client.send(Request::AskClose(closing.clone()));
        loop {
            let gone = match &closing {
                Closing::Session(id) => self.registry.session(*id).is_none(),
                Closing::Terminal(id) => self.registry.terminal(*id).is_none(),
                Closing::Space(id) => {
                    let space = self.registry.space(*id);
                    space.is_none_or(|space| space.tabs().is_empty())
                }
            };
            if gone {
                return None;
            }
            if let Change::Busy { agent, program, .. } = self.next() {
                return Some((agent, program));
            }
        }
    }
}

#[test]
fn closing_asks_first_only_while_a_program_runs_in_the_shell() {
    for shell in shells() {
        let home = home_with_commands(COMMANDS);
        let mut window = home.window_running(shell);
        let idle = window.open_terminal(&home);
        shell_pid(&mut window, idle);
        assert_eq!(window.ask_close(Closing::Terminal(idle)), None, "{shell}");

        // In front, behind the prompt and stopped, which Windows has not.
        let programs: &[&[&str]] = if cfg!(windows) {
            &[
                &["ping -n 60 127.0.0.1\r"],
                &["Start-Process ping '-n 60 127.0.0.1' -NoNewWindow\r"],
            ]
        } else {
            &[
                &["sleep 60\r"],
                &["sleep 60 &\r"],
                &["sleep 60\r", "\u{1a}"],
            ]
        };
        for &typed in programs {
            let terminal = window.open_terminal(&home);
            for text in typed {
                window.type_in(terminal, text);
                // Until the shell has done it, which `ping` says.
                if cfg!(windows) {
                    window.until_screen(terminal, |screen| screen.contains("TTL="));
                } else {
                    thread::sleep(Duration::from_millis(500));
                }
            }
            let busy = Some((false, true));
            let space = window.space(home.0.path());
            for closing in [Closing::Terminal(terminal), Closing::Space(space)] {
                assert_eq!(window.ask_close(closing), busy, "{shell}: {typed:?}");
            }
            window.client.send(Request::CloseTerminal { terminal });
            while window.registry.terminal(terminal).is_some() {
                window.next();
            }
        }
        home.stop();
    }
}

/// Waits for a line that is `line`, and then for the prompt after it.
#[cfg(windows)]
fn until_prompt_after(window: &mut Window, terminal: TerminalId, line: &str) {
    window.until_screen(terminal, |screen| {
        screen.lines().any(|l| l == line) && screen.trim_end().ends_with('>')
    });
}

#[cfg(windows)] // Elsewhere what a shell runs by itself, it runs in a process of its own.
#[test]
fn closing_asks_first_while_powershell_itself_is_at_work() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window();
    std::fs::write(
        home.0.path().join("work.ps1"),
        "echo ran\r\nStart-Sleep 60\r\n",
    )
    .unwrap();
    let busy = Some((false, true));

    for (typed, shown) in [
        ("echo ran; Start-Sleep 60\r", "ran"),
        ("echo ran; while ($true) {}\r", "ran"),
        (".\\work.ps1\r", "ran"),
    ] {
        let terminal = window.open_terminal(&home);
        window.type_in(terminal, typed);
        window.until_screen(terminal, |screen| screen.lines().any(|l| l == shown));
        let space = window.space(home.0.path());
        for closing in [Closing::Terminal(terminal), Closing::Space(space)] {
            assert_eq!(window.ask_close(closing), busy, "{typed:?}");
        }
        window.client.send(Request::CloseTerminal { terminal });
        while window.registry.terminal(terminal).is_some() {
            window.next();
        }
    }

    // Typed while the line before still runs, so that its prompt finds this one waiting.
    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "echo first; Start-Sleep 3\r");
    window.until_screen(terminal, |screen| screen.lines().any(|l| l == "first"));
    window.type_in(terminal, "echo second; Start-Sleep 60\r");
    window.until_screen(terminal, |screen| screen.lines().any(|l| l == "second"));
    assert_eq!(window.ask_close(Closing::Terminal(terminal)), busy, "ahead");
}

#[cfg(windows)]
#[test]
fn closing_asks_nothing_at_an_idle_prompt_of_powershell() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window();

    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "Start-Sleep 1; echo slept\r");
    until_prompt_after(&mut window, terminal, "slept");
    assert_eq!(window.ask_close(Closing::Terminal(terminal)), None, "after");

    let prompts = |screen: &str| screen.lines().filter(|l| l.starts_with("PS ")).count();
    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "\r\r");
    window.until_screen(terminal, |screen| prompts(screen) == 3);
    assert_eq!(window.ask_close(Closing::Terminal(terminal)), None, "Enter");

    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "abc");
    window.until_screen(terminal, |screen| screen.contains("abc"));
    window.type_in(terminal, "\u{3}");
    window.type_in(terminal, "echo after\r");
    until_prompt_after(&mut window, terminal, "after");
    window.type_in(terminal, "\u{3}");
    assert_eq!(
        window.ask_close(Closing::Terminal(terminal)),
        None,
        "Ctrl+C"
    );

    let (terminal, session) = typed(&mut window, &home, "claude session");
    answered(&mut window, session, "session");
    window.close(session);
    window.until_screen(terminal, |screen| prompts(screen) == 2);
    assert_eq!(
        window.ask_close(Closing::Terminal(terminal)),
        None,
        "claude"
    );
}

#[test]
fn closing_asks_first_while_an_agent_of_what_would_close_is_at_work() {
    let home = home_with_commands(
        r#"[{"when": ["wait", [{"reply": "Hel"}, {"wait": 60000}]]},
            {"when": ["hi", [{"reply": "Yes."}]]}]"#,
    );
    let mut window = home.window_running("/bin/sh");
    let (terminal, session) = typed(&mut window, &home, "claude hi");
    answered(&mut window, session, "hi");
    // Neither the command that waits in its shell nor a Session at rest is work.
    assert_eq!(window.ask_close(Closing::Terminal(terminal)), None);

    let (terminal, session) = typed(&mut window, &home, "claude wait");
    window.until(session, |s| s.conversation.items().len() == 2);
    let space = window.space(home.0.path());
    for closing in [
        Closing::Session(session),
        Closing::Terminal(terminal),
        Closing::Space(space),
    ] {
        let got = window.ask_close(closing.clone());
        let log = std::fs::read_to_string(home.directory().join("server.log")).unwrap();
        assert_eq!(got, Some((true, false)), "{closing:?}\n{log}");
    }
    assert!(window.registry.session(session).is_some());
}

#[test]
fn a_window_learns_the_model_settings_once_the_agent_has_started_even_when_it_has_none() {
    let home = Home::new(r#"["prompt",{"load_session":[]}]"#);
    let mut window = home.window();
    let session = window.open_session(&home);
    window.until(session, |s| {
        s.conversation.offered_settings() == Some(&[][..])
    });
    turn(&mut window, session, "first");

    // Restored, nothing is known until its Agent is started again.
    home.stop();
    let mut window = home.window();
    assert_eq!(
        window.session(session).conversation.offered_settings(),
        None
    );
    window.client.send(Request::Inspect { session });
    window.until(session, |s| {
        s.conversation.offered_settings() == Some(&[][..])
    });
}

/// Clears the Session, and returns the one that the window is to show in its place.
fn clear_in_place(window: &mut Window, session: SessionId) -> SessionId {
    window.client.send(Request::Clear { session });
    let mut opened = None;
    loop {
        if let Change::SessionOpened {
            session: new,
            yours: true,
        } = window.next()
        {
            opened = Some(new);
        }
        if let Some(new) = opened
            && window.registry.session(session).is_none()
        {
            return new;
        }
    }
}

/// The problem that the Server tells of next.
fn problem(window: &mut Window) -> String {
    loop {
        if let Change::Problem(problem) = window.next() {
            return problem;
        }
    }
}

/// Moves the shell of the Terminal to `directory`, which is made.
fn cd(window: &mut Window, terminal: TerminalId, directory: &Path) {
    let directory = directory.display();
    let command = if cfg!(windows) {
        format!("mkdir -Force '{directory}'; cd '{directory}'; echo moved\r")
    } else {
        format!("mkdir -p {directory} && cd {directory} && echo moved\r")
    };
    window.type_in(terminal, &command);
    window.until_line(terminal, "moved");
}

impl Window {
    fn space_of_tab(&self, tab: Tab) -> SpaceId {
        self.registry.space_holding(tab).unwrap().id
    }

    /// A new Terminal in the Space, opened with `from` in front.
    fn terminal_from(&mut self, space: SpaceId, from: Option<Tab>) -> TerminalId {
        self.client.send(Request::OpenTerminal { space, from });
        loop {
            // Past those that other windows ask for.
            if let Change::TerminalOpened {
                terminal,
                yours: true,
            } = self.next()
            {
                self.until_prompt(terminal);
                return terminal;
            }
        }
    }

    /// Where the shell of the Terminal is, as it says.
    fn pwd(&mut self, terminal: TerminalId) -> PathBuf {
        let asked = in_shell("$(pwd -P)", "$((Get-Location).ProviderPath)");
        self.type_in(terminal, &format!("clear; echo \"at={asked}=\"\r"));
        let found = |screen: &str| {
            let line = screen
                .lines()
                .find(|line| line.starts_with("at=") && !line.contains('$'))?;
            Some(line.strip_prefix("at=")?.strip_suffix('=')?.to_owned())
        };
        self.until_screen(terminal, |screen| found(screen).is_some());
        real(found(&self.screen(terminal)).unwrap())
    }
}

#[test]
fn clear_opens_an_empty_session_with_the_same_settings_in_the_tab_of_the_current_one() {
    let home = home_with_defaults(
        r#"["status",{"load_session":[]},"model_settings"]"#,
        r#"[["model","a"]]"#,
    );
    let mut window = home.window();
    let before = window.open_terminal(&home);
    let current = window.open_session(&home);
    let after = window.open_terminal(&home);
    turn(&mut window, current, "work");
    apply(&mut window, current, &[("model", "b"), ("effort", "High")]);
    window.client.send(Request::Rename {
        tab: Tab::Session(current),
        name: "Old work".into(),
    });
    // Those that another Session saved since.
    let other = window.open_session(&home);
    window.until(other, |s| !s.conversation.settings.is_empty());
    apply(&mut window, other, &[("model", "a"), ("effort", "Medium")]);
    window.close(other);
    let file = home.directory().join("agent-model-defaults.json");
    let saved = std::fs::read(&file).unwrap();
    let directory = window.session(current).directory.clone();
    let mut second = home.window();

    let cleared = clear_in_place(&mut window, current);

    let tabs = [
        Tab::Terminal(before),
        Tab::Session(cleared),
        Tab::Terminal(after),
    ];
    assert_eq!(window.tabs(), tabs);
    while second.registry.session(current).is_some() {
        second.next();
    }
    assert_eq!(second.tabs(), tabs);
    assert_eq!(window.items(cleared), []);
    assert_eq!(window.session(cleared).title(), None);
    assert_eq!(window.session(cleared).directory, directory);
    assert_eq!(replied(&turn(&mut window, cleared, "next")), "b/High/32K");
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    let listed = conversations(&mut window, cleared);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(!listed[0].open);
    assert_eq!(listed[0].title.as_deref(), Some("Old work"));
    let resumed = resume_in_place(&mut window, cleared, &listed[0].id);
    assert_eq!(window.items(resumed)[0], user("work"));
}

#[test]
fn clear_closes_the_children_of_the_session() {
    let home = Home::new(&format!("[{START}]"));
    let mut window = home.window();
    let [(parent, _), (child, _)] = parent_and_child(&mut window, &home);

    let cleared = clear_in_place(&mut window, parent);

    while window.registry.session(child).is_some() {
        window.next();
    }
    assert_eq!(window.tabs(), [Tab::Session(cleared)]);
}

#[test]
fn a_child_session_is_not_cleared() {
    let home = Home::new(&format!("[{START}]"));
    let mut window = home.window();
    let [_, (child, _)] = parent_and_child(&mut window, &home);

    window.client.send(Request::Clear { session: child });

    assert!(problem(&mut window).contains("Child Session"));
    assert_eq!(window.sessions().count(), 2);
}

#[test]
fn a_session_stays_open_when_no_new_one_can_be_opened() {
    let home = Home::new("[]");
    let mut window = home.window();
    let space = home.0.path().join("project");
    std::fs::create_dir(&space).unwrap();
    let space = window.space(&space);
    window.client.send(Request::OpenSession {
        space,
        agent: "Fake".into(),
        from: None,
    });
    let session = loop {
        if let Change::SessionOpened { session, .. } = window.next() {
            break session;
        }
    };

    std::fs::remove_dir(home.0.path().join("project")).unwrap();
    window.client.send(Request::Clear { session });
    assert!(problem(&mut window).contains("project"));
    std::fs::create_dir(home.0.path().join("project")).unwrap();

    // Looked for on `PATH`, and at a path.
    for program in ["no-such-agent", "/no/such/agent"] {
        let config = format!("[[agents]]\nname = \"Fake\"\ncommand = \"{program}\"\n");
        std::fs::write(home.directory().join("config.toml"), config).unwrap();
        window.client.send(Request::Clear { session });
        assert!(problem(&mut window).contains(program));
    }

    std::fs::write(home.directory().join("config.toml"), "").unwrap();
    window.client.send(Request::Clear { session });
    assert!(problem(&mut window).contains("Fake"));

    assert_eq!(window.sessions().count(), 1);
    assert!(window.registry.session(session).is_some());
}

#[test]
fn a_cleared_session_of_a_command_returns_to_its_shell() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);
    window.type_in(terminal, "mkdir sub; cd sub; claude session; echo back\r");
    let current = window.opened_by_command();
    answered(&mut window, current, "session");

    let cleared = clear_in_place(&mut window, current);

    assert_eq!(window.tabs(), [Tab::Session(cleared)]);
    assert_eq!(
        real(&window.session(cleared).directory),
        real(home.0.path().join("sub"))
    );
    assert!(!window.screen(terminal).lines().any(|line| line == "back"));
    window.close(cleared);
    window.until_line(terminal, "back");
}

#[test]
fn a_cleared_session_keeps_its_role() {
    let home = Home::new(&with_role(r#""--role","reviewer""#));
    let mut window = home.window();
    let child = child_started_with(&home, &mut window);
    let parent = window.sessions().find(|s| s.parent.is_none()).unwrap().id;
    // One that is resumed is no Child.
    window.close(child);
    window
        .client
        .send(Request::Conversations { session: parent });
    let acp = loop {
        if let Change::Conversations { conversations, .. } = window.next() {
            break conversations[0].id.clone();
        }
    };
    window.client.send(Request::Resume {
        session: parent,
        conversation: acp,
    });
    while window.registry.session(parent).is_some() {
        window.next();
    }

    let cleared = clear_in_place(&mut window, child);

    assert_eq!(
        replied(&turn(&mut window, cleared, "again")),
        "reviewer/ba/Medium/32K"
    );
}

#[test]
fn a_new_tab_opens_where_the_shell_of_the_tab_in_front_is() {
    let home = Home::new("[]");
    let mut window = home.window();
    let front = window.open_terminal(&home);
    window.open_terminal(&home);
    let sub = home.0.path().join("sub");
    cd(&mut window, front, &sub);
    let space = window.space_of_tab(Tab::Terminal(front));

    let new = window.terminal_from(space, Some(Tab::Terminal(front)));

    assert_eq!(window.pwd(new), sub.canonicalize().unwrap());
}

impl Window {
    /// Where the Agent of a new Session of the Space works, opened with `from` in front.
    fn agent_directory_from(&mut self, space: SpaceId, from: Option<Tab>) -> PathBuf {
        self.client.send(Request::OpenSession {
            space,
            agent: "Fake".into(),
            from,
        });
        let session = loop {
            if let Change::SessionOpened { session, .. } = self.next() {
                break session;
            }
        };
        PathBuf::from(replied(&turn(self, session, "cwd")))
    }
}

const CWD: &str = r#"[{"when": ["cwd", ["cwd"]]}]"#;

#[test]
fn a_new_agent_works_where_the_tab_in_front_is_a_shell_or_a_session() {
    let home = Home::new(CWD);
    let mut window = home.window();
    let front = window.open_terminal(&home);
    let sub = home.0.path().join("sub");
    cd(&mut window, front, &sub);
    let space = window.space_of_tab(Tab::Terminal(front));
    let sub = real(sub);

    // From the shell, then from the Session that this opens.
    assert_eq!(
        real(window.agent_directory_from(space, Some(Tab::Terminal(front)))),
        sub
    );
    let session = Tab::Session(window.registry.latest().unwrap());
    assert_eq!(real(window.agent_directory_from(space, Some(session))), sub);
    let new = window.terminal_from(space, Some(session));
    assert_eq!(window.pwd(new), sub);
}

#[test]
fn each_window_and_each_space_follows_the_tab_that_it_names() {
    let home = Home::new("[]");
    let mut window = home.window();
    let mut second = home.window();
    let first = window.new_space();
    let other = window.new_space();
    let [one, two] = ["one", "two"].map(|name| home.0.path().join(name));
    let [space, elsewhere] = [first, other].map(|id| window.space_of_tab(Tab::Terminal(id)));
    let beside = window.terminal_from(space, Some(Tab::Terminal(first)));
    cd(&mut window, first, &one);
    cd(&mut window, beside, &two);
    cd(&mut window, other, &two);
    while second.registry.terminal(beside).is_none() {
        second.next();
    }

    let mine = window.terminal_from(space, Some(Tab::Terminal(first)));
    let theirs = second.terminal_from(space, Some(Tab::Terminal(beside)));
    let there = window.terminal_from(elsewhere, Some(Tab::Terminal(other)));

    assert_eq!(window.pwd(mine), one.canonicalize().unwrap());
    assert_eq!(second.pwd(theirs), two.canonicalize().unwrap());
    assert_eq!(window.pwd(there), two.canonicalize().unwrap());
}

#[test]
fn a_window_that_has_seen_no_tab_of_a_space_follows_the_one_that_choosing_it_shows() {
    let home = Home::new("[]");
    let mut window = home.window();
    let first = window.open_terminal(&home);
    let last = window.open_terminal(&home);
    let [one, two] = ["one", "two"].map(|name| home.0.path().join(name));
    cd(&mut window, first, &one);
    cd(&mut window, last, &two);
    let space = window.space_of_tab(Tab::Terminal(first));

    let new = window.terminal_from(space, None);

    assert_eq!(window.pwd(new), two.canonicalize().unwrap());
}

#[test]
fn a_new_tab_opens_at_home_once_the_directory_of_the_tab_in_front_is_gone() {
    let home = Home::new(CWD);
    let mut window = home.window();
    let front = window.open_terminal(&home);
    let gone = home.0.path().join("gone");
    cd(&mut window, front, &gone);
    std::fs::remove_dir(&gone).unwrap();
    let space = window.space_of_tab(Tab::Terminal(front));
    let from = Some(Tab::Terminal(front));

    let directory = window.agent_directory_from(space, from);
    let new = window.terminal_from(space, from);

    // That of the user, which Windows does not take from the test.
    let at_home = match std::env::var_os("USERPROFILE") {
        Some(profile) if cfg!(windows) => real(profile),
        _ => real(home.0.path()),
    };
    assert_eq!(real(directory), at_home);
    assert_eq!(window.pwd(new), at_home);
}

#[cfg(unix)] // Windows takes the home directory from the system, so a test has none of its own.
#[test]
fn a_restored_shell_whose_directory_is_gone_starts_at_home() {
    let home = Home::new("[]");
    let mut window = home.window();
    let project = home.0.path().join("project");
    let sub = project.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let space = window.space(&project);
    let terminal = window.terminal_from(space, None);
    cd(&mut window, terminal, &sub);
    home.stop();
    std::fs::remove_dir(&sub).unwrap();

    let mut window = home.window();

    let restored = window.registry.spaces()[0].terminals[0].id;
    window.until_prompt(restored);
    assert_eq!(window.pwd(restored), home.0.path().canonicalize().unwrap());
}

#[test]
fn a_new_tab_ignores_a_session_that_was_closed_after_it_was_in_front() {
    let home = Home::new(CWD);
    let mut window = home.window();
    let shell = window.open_terminal(&home);
    let [one, two] = ["one", "two"].map(|name| home.0.path().join(name));
    cd(&mut window, shell, &one);
    let space = window.space_of_tab(Tab::Terminal(shell));
    window.agent_directory_from(space, Some(Tab::Terminal(shell)));
    let closed = window.registry.latest().unwrap();
    cd(&mut window, shell, &two);
    window.close(closed);

    let new = window.terminal_from(space, Some(Tab::Session(closed)));

    assert_eq!(window.pwd(new), two.canonicalize().unwrap());
}

#[cfg(unix)] // PowerShell has no subshell.
#[test]
fn a_new_tab_from_a_covered_terminal_opens_where_its_session_works() {
    let home = home_with_commands(COMMANDS);
    let mut window = home.window_running("/bin/sh");
    let terminal = window.open_terminal(&home);
    let space = window.space_of_tab(Tab::Terminal(terminal));
    // In a subshell, so that the shell of the Terminal stays at home.
    window.type_in(terminal, "mkdir sub && (cd sub && claude cwd)\r");
    let session = window.opened_by_command();
    answered(&mut window, session, "cwd");

    let new = window.terminal_from(space, Some(Tab::Terminal(terminal)));

    let sub = home.0.path().join("sub").canonicalize().unwrap();
    assert_eq!(window.pwd(new), sub);
}

#[cfg(unix)] // PowerShell tells its directory at each prompt alone.
#[test]
fn a_new_tab_follows_a_shell_that_moved_without_printing() {
    let home = Home::new("[]");
    let mut window = home.window();
    let front = window.open_terminal(&home);
    let space = window.space_of_tab(Tab::Terminal(front));
    let [sub, moved] = ["sub", "moved"].map(|name| home.0.path().join(name));
    std::fs::create_dir(&sub).unwrap();
    // The echo of this line is the last thing printed, and comes before the shell moves.
    window.type_in(front, "sleep 1; cd sub; touch ../moved; sleep 60\r");
    for _ in 0..500 {
        if moved.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(moved.exists());

    let new = window.terminal_from(space, Some(Tab::Terminal(front)));

    assert_eq!(window.pwd(new), sub.canonicalize().unwrap());
}

/// A Reply whose only Mockup is not JSON, as a step of a scenario.
const BROKEN: &str = r#"{"reply": "```mockup\n{\n```\n"}"#;

/// A Reply whose only diagram is of a kind that ahi does not draw, as a step of a scenario.
const UNDRAWN: &str = r#"{"reply": "```mermaid\nclassDiagram\n  class A\n```\n"}"#;

/// The error of the diagram of [`UNDRAWN`].
const NO_CLASS: &str = "Diagram 1: Unsupported diagram type: classDiagram; only flowcharts, \
                        sequence diagrams, state diagrams, ER diagrams, pie charts and XY charts are drawn";

/// What the Agent is asked when the Blocks of `errors` cannot be drawn.
fn correction(errors: &[&str]) -> String {
    format!(
        "[ahi block correction]\nahi could not draw a Block that you wrote. Write each one below \
         again, corrected, in a block of its own kind.\n\n- {}",
        errors.join("\n- ")
    )
}

/// The error of the Mockup of [`BROKEN`].
const UNCLOSED: &str = "Mockup 1: EOF while parsing an object at line 1 column 1";

#[test]
fn an_unreadable_mockup_is_sent_back_to_its_agent_without_a_window() {
    // The Agent answers the correction with what it was asked.
    let home = Home::new(&format!(
        r#"[{{"when": ["go", [{BROKEN}, {{"wait": 500}}]]}}, "prompt"]"#
    ));
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 2);
    window.client.close();
    std::thread::sleep(Duration::from_secs(2));

    let window = home.window();

    let asked = correction(&[UNCLOSED]);
    assert_eq!(
        window.items(id),
        [
            user("go"),
            reply("```mockup\n{\n```\ngo", true),
            Item::Correction(asked.clone()),
            reply(&asked, true),
        ]
    );
}

#[test]
fn two_windows_see_one_correction_and_a_session_at_work_until_it_is_made() {
    let home = Home::new(&format!(
        r#"[{{"when": ["go", [{BROKEN}]]}}, {{"wait": 1000}}, {{"reply": "fixed"}}]"#
    ));
    let mut window = home.window();
    let id = window.open_session(&home);
    let mut second = home.window();
    window.prompt(id, "go");
    for window in [&mut window, &mut second] {
        window.until(id, |s| s.conversation.items().len() == 3);
        assert_eq!(window.status(id), Status::Working);
        // One of the first turn's `go` too.
        window.until(id, |s| s.conversation.items().len() == 4 && done(s));
        assert_eq!(
            window.items(id)[2],
            Item::Correction(correction(&[UNCLOSED]))
        );
    }
}

#[test]
fn one_correction_lists_every_block_of_the_turn_that_cannot_be_drawn() {
    let home = Home::new(
        r#"[{"when": ["go", [
            {"reply": "```mockup\n{}\n```\n\n```mermaid\nflowchart TD\n  A-->B\n```\n\n```mockup\n[]\n```\n"},
            {"tool": {"toolCallId": "1", "title": "ls", "status": "completed"}},
            {"reply": "```mermaid\nclassDiagram\n  class A\n```\n\n```layers\n{\"layers\": []}\n```\n"}
        ]]}]"#,
    );
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");

    window.until(id, |s| s.conversation.items().len() == 5 && done(s));

    let errors = [
        "Mockup 2: The top level is not an object (line 1 column 1)",
        "Diagram 2: Unsupported diagram type: classDiagram; only flowcharts, sequence diagrams, \
         state diagrams, ER diagrams, pie charts and XY charts are drawn",
        "Layers 1: `layers` is empty",
    ];
    assert_eq!(window.items(id)[4], Item::Correction(correction(&errors)));
}

#[test]
fn a_diagram_that_still_cannot_be_drawn_is_not_sent_back_again() {
    let home = Home::new(&format!("[{UNDRAWN}]"));
    let mut window = home.window();
    let id = window.open_session(&home);
    let undrawn = reply("```mermaid\nclassDiagram\n  class A\n```\n", true);
    let sent = Item::Correction(correction(&[NO_CLASS]));

    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    // The next prompt of the user gets one again.
    window.prompt(id, "more");
    window.until(id, |s| s.conversation.items().len() == 8 && done(s));

    let expected = [
        user("go"),
        undrawn.clone(),
        sent.clone(),
        undrawn.clone(),
        user("more"),
        undrawn.clone(),
        sent,
        undrawn,
    ];
    assert_eq!(window.items(id), expected);
}

#[test]
fn a_cancelled_turn_gets_no_correction() {
    let home = Home::new(&format!(
        r#"[{{"when": ["go", [{UNDRAWN}, {{"wait": 60000}}]]}}]"#
    ));
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 2);
    window.client.send(Request::Cancel { session: id });
    window.until(id, done);
    // One would have opened a turn ahead of this prompt.
    window.prompt(id, "more");
    window.until(id, |s| {
        s.conversation.items().contains(&user("more")) && done(s)
    });

    let sent = |item: &Item| matches!(item, Item::Correction(_));
    assert!(!window.items(id).iter().any(sent), "{:?}", window.items(id));
}

#[test]
fn a_queued_prompt_waits_so_no_correction_goes_before_it_or_a_letter() {
    let home = Home::new(&format!(
        r#"[{START}, {{"when": ["break", [{BROKEN}, {{"wait": 1500}}]]}}]"#
    ));
    let mut window = home.window();
    let [(parent, to), (child, from)] = parent_and_child(&mut window, &home);
    let title = window.session(child).title().unwrap().to_owned();
    let before = window.items(parent).len();
    window.prompt(parent, "break");
    window.until(parent, |s| s.conversation.status() == Status::Working);
    assert_eq!(home.send(&from, &to, "letter"), "{\"queued\":true}\n");
    window.prompt(parent, "mine");
    window.until(parent, |s| queued(s).eq(["mine"]));

    let letter = user(&format!("<ahi from=\"{from} {title}\">letter</ahi>"));
    window.until(parent, |s| {
        s.conversation.items()[before..].contains(&letter) && done(s)
    });

    let said: Vec<&Item> = window.items(parent)[before..]
        .iter()
        .filter(|item| matches!(item, Item::User(_) | Item::Correction(_)))
        .collect();
    assert_eq!(said, [&user("break"), &user("mine"), &letter]);
}

#[test]
fn a_letter_is_delivered_past_a_held_queue_and_leaves_it_held() {
    let home = Home::new(&format!(
        r#"[{START}, {{"when": ["busy", [{{"wait": 60000}}]]}}]"#
    ));
    let mut window = home.window();
    let [(parent, to), (_, from)] = parent_and_child(&mut window, &home);
    let before = window.items(parent).len();
    window.prompt(parent, "busy");
    window.prompt(parent, "mine");
    window.until(parent, |s| queued(s).eq(["mine"]));
    assert_eq!(home.send(&from, &to, "letter"), "{\"queued\":true}\n");

    window.client.send(Request::Cancel { session: parent });

    window.until(parent, |s| {
        let items = &s.conversation.items()[before..];
        let letters = items.iter().filter(|item| matches!(item, Item::User(_)));
        letters.count() == 2 && done(s)
    });
    window.settled(&home);
    assert_eq!(window.queued(parent), ["mine"]);
    assert!(window.session(parent).queue.held);
    assert!(!window.items(parent).contains(&user("mine")));
}

#[test]
fn ahi_wait_of_a_parent_returns_once_the_mockup_of_its_child_is_corrected() {
    let children = format!(
        r#"{{"when": ["mock", [{BROKEN}]]}},
           {{"when": ["{}", [{{"wait": 1000}}, {{"reply": "fixed"}}]]}}"#,
        correction(&[UNCLOSED]).replace('\n', "\\n")
    );
    let steps = r#"{"ahi": ["start", "mock"]}, {"ahi": ["wait"]}"#;

    let (printed, _) = waited(steps, &children);

    assert_eq!(printed["sessions"][0]["status"], "done", "{printed}");
    assert_eq!(printed["sessions"][0]["reply"], "fixed", "{printed}");
}

#[test]
fn a_correction_is_still_there_in_a_restored_session() {
    let home = Home::new(&format!(r#"[{{"when": ["go", [{BROKEN}]]}}]"#));
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "go");
    window.until(id, |s| s.conversation.items().len() == 3 && done(s));
    let items = window.items(id).to_vec();

    home.stop();
    let window = home.window();

    let id = window.registry.latest().unwrap();
    assert_eq!(window.items(id), items);
    assert_eq!(items[2], Item::Correction(correction(&[UNCLOSED])));
}

#[test]
fn a_correction_in_a_replayed_history_is_not_what_the_user_said() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let current = window.open_session(&home);
    let sent = correction(&[UNCLOSED]);
    home.play(&format!(
        r#"[{{"load_session": [{{"said": "Draw it"}}, {{"reply": "Here."}}, {{"said": {sent:?}}}, {{"reply": "Fixed."}}]}}]"#
    ));

    let resumed = resume_in_place(&mut window, current, "outside-1");
    window.until(resumed, |s| s.conversation.status() == Status::Idle);

    let history = [
        user("Draw it"),
        reply("Here.", true),
        Item::Correction(sent),
        reply("Fixed.", true),
    ];
    assert_eq!(window.items(resumed), history);
}

#[test]
fn a_window_that_connects_during_a_turn_goes_on_from_its_time() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 20000}]"#);
    let mut first = home.window();
    let id = first.open_session(&home);
    first.prompt(id, "hi");
    first.until(id, |s| s.conversation.items().len() == 2);
    std::thread::sleep(Duration::from_millis(1100));

    let late = home.window();

    let elapsed = late.session(id).conversation.turn_elapsed();
    assert!(elapsed >= Some(Duration::from_millis(1100)), "{elapsed:?}");
    assert!(elapsed < Some(Duration::from_secs(20)), "{elapsed:?}");
}

/// Bytes that read as a PNG, told apart by `mark`.
fn png(mark: u8) -> Picture {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.push(mark);
    Picture {
        mime: ImageKind::Png,
        data,
    }
}

fn composed(text: &str, images: &[Picture]) -> Composed {
    Composed {
        text: text.into(),
        images: images.to_vec(),
    }
}

/// The content blocks that an Agent with the step `blocks` got.
fn blocks(item: &Item) -> serde_json::Value {
    let Item::Reply { text, .. } = item else {
        panic!("{item:?}");
    };
    serde_json::from_str(text).unwrap()
}

fn text_block(text: &str) -> serde_json::Value {
    serde_json::json!({"type": "text", "text": text})
}

fn image_block(picture: &Picture) -> serde_json::Value {
    serde_json::json!({
        "type": "image",
        "data": STANDARD.encode(&picture.data),
        "mimeType": picture.mime.mime(),
    })
}

/// The images of a prompt that the user sent.
fn images_of(item: &Item) -> &[Image] {
    let Item::User(Prompt { images, .. }) = item else {
        panic!("{item:?}");
    };
    images
}

/// How many image files the Server keeps, of all its Sessions.
fn kept(home: &Home) -> usize {
    let sessions = std::fs::read_dir(home.directory().join("sessions"));
    let sessions = sessions.into_iter().flatten().flatten();
    sessions
        .map(|session| std::fs::read_dir(session.path().join("images")))
        .map(|images| images.map_or(0, Iterator::count))
        .sum()
}

#[test]
fn the_agent_gets_the_images_of_a_prompt_and_they_are_there_after_a_restart() {
    let home = Home::new(r#"[{"load_session": []}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);

    window.prompt_with(id, "look", &[png(1), png(2)]);
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    window.prompt_with(id, "", &[png(3)]);
    window.until(id, |s| s.conversation.items().len() == 4 && done(s));

    let items = window.items(id).to_vec();
    assert_eq!(
        blocks(&items[1]),
        serde_json::json!([
            text_block("look"),
            image_block(&png(1)),
            image_block(&png(2))
        ])
    );
    assert_eq!(blocks(&items[3]), serde_json::json!([image_block(&png(3))]));
    assert_eq!(images_of(&items[0]).len(), 2);
    assert_eq!(images_of(&items[2]).len(), 1);
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    assert_eq!(window.items(id), items);
    let file = images_of(&items[0])[1].file.clone();
    assert_eq!(window.fetch(id, &file), Some(png(2)));
    assert_eq!(window.fetch(id, "../session.json"), None);
}

#[test]
fn images_that_a_prompt_cannot_take_come_back_with_it_and_why() {
    let home = Home::new(r#"["blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    let large = |bytes: usize| {
        let mut picture = png(0);
        picture.data.resize(bytes, 0);
        picture
    };
    let not_one = Picture {
        mime: ImageKind::Png,
        data: b"%PDF-1.7".to_vec(),
    };

    for (images, why) in [
        (vec![png(1); 11], "A prompt can have at most 10 images."),
        (
            vec![png(1), large(5 * 1024 * 1024 + 1)],
            "An image can be at most 5 MB.",
        ),
        (
            vec![not_one],
            "Only PNG, JPEG, GIF and WebP images can be attached.",
        ),
    ] {
        window.prompt_with(id, "look", &images);
        let (problems, prompt) = window.given_back();
        assert_eq!(problems, [why]);
        assert_eq!(prompt, composed("look", &images));
    }
    assert_eq!(window.items(id), []);
    assert_eq!(kept(&home), 0);
    // Just within both.
    let most = [large(5 * 1024 * 1024), png(1)];
    let images: Vec<Picture> = most.into_iter().cycle().take(10).collect();
    window.prompt_with(id, "", &images);
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    assert_eq!(images_of(&window.items(id)[0]).len(), 10);
}

#[test]
fn a_queued_prompt_takes_its_images_along_back_to_the_window_or_away() {
    let home = Home::new(r#"[{"await_file": "shown"}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt_with(id, "edit", &[png(1)]);
    window.prompt_with(id, "delete", &[png(2)]);
    window.prompt_with(id, "two", &[png(3)]);
    window.prompt_with(id, "", &[png(4)]);
    window.prompt(id, "three");
    window.until(id, |s| queued(s).count() == 5);
    assert_eq!(kept(&home), 4);
    let ids: Vec<u64> = window
        .session(id)
        .queue
        .prompts
        .iter()
        .map(|p| p.id)
        .collect();
    let unqueue = |window: &Window, prompt, edit| {
        window.client.send(Request::Unqueue {
            session: id,
            prompt,
            edit,
        });
    };

    unqueue(&window, ids[0], true);
    let (_, prompt) = window.given_back();
    unqueue(&window, ids[1], false);
    window.until(id, |s| queued(s).eq(["two", "", "three"]));

    assert_eq!(prompt, composed("edit", &[png(1)]));
    assert_eq!(kept(&home), 2);
    std::fs::write(home.0.path().join("shown"), "").unwrap();
    window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(
        blocks(&window.items(id)[3]),
        serde_json::json!([
            text_block("two\n\nthree"),
            image_block(&png(3)),
            image_block(&png(4))
        ])
    );
}

#[test]
fn queued_prompts_go_out_before_a_turn_would_take_more_than_ten_images() {
    let home = Home::new(r#"[{"await_file": "shown"}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt_with(id, "six", &vec![png(1); 6]);
    window.prompt_with(id, "four", &vec![png(2); 4]);
    window.prompt_with(id, "more", &[png(3)]);
    window.until(id, |s| queued(s).count() == 3);

    std::fs::write(home.0.path().join("shown"), "").unwrap();

    window.until(id, |s| s.conversation.items().len() == 6 && done(s));
    let items = window.items(id);
    let taken: Vec<usize> = [&items[2], &items[4]]
        .map(|item| images_of(item).len())
        .into();
    assert_eq!(taken, [10, 1]);
}

#[test]
fn closing_a_session_removes_the_images_of_its_queue() {
    let home = Home::new(r#"[{"await_file": "shown"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    // Else both would wait for it, and go out as one.
    window.until(id, |s| s.conversation.takes_images.is_some());
    window.prompt_with(id, "one", &[png(1)]);
    window.prompt_with(id, "two", &[png(2)]);
    window.until(id, |s| queued(s).eq(["two"]));

    window.client.send(Request::Close { session: id });

    while !matches!(window.next(), Change::TabClosed { .. }) {}
    assert_eq!(kept(&home), 1);
}

#[test]
fn an_agent_that_takes_no_images_gives_the_prompt_back_and_says_why() {
    let home = Home::new(r#"["no_images", {"load_session": []}, "prompt"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.until(id, |s| s.conversation.takes_images == Some(false));

    window.prompt_with(id, "look", &[png(1)]);

    let (problems, prompt) = window.given_back();
    assert_eq!(problems, ["This Agent does not take images."]);
    assert_eq!(prompt, composed("look", &[png(1)]));
    assert_eq!(window.items(id), []);
    assert_eq!(kept(&home), 0);
    // A window is told so of a restored Session too, which has no Agent running.
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    home.stop();
    let window = home.window();
    let id = window.registry.latest().unwrap();
    assert_eq!(window.session(id).conversation.takes_images, Some(false));
}

#[test]
fn a_prompt_with_images_waits_for_the_agent_to_say_whether_it_takes_them() {
    let home = Home::new(r#"[{"slow_start": 500}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);

    window.prompt_with(id, "look", &[png(1)]);

    window.until(id, |s| queued(s).eq(["look"]));
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    assert_eq!(window.queued(id), [""; 0]);

    home.play(r#"[{"slow_start": 500}, "no_images", "prompt"]"#);
    let id = window.open_session(&home);
    window.prompt_with(id, "look", &[png(1)]);

    window.until(id, |s| s.queue.held);
    assert_eq!(window.queued(id), ["look"]);
    assert_eq!(window.items(id), []);
    let prompt = window.session(id).queue.prompts[0].id;
    window.client.send(Request::Unqueue {
        session: id,
        prompt,
        edit: true,
    });
    let (_, prompt) = window.given_back();
    assert_eq!(prompt, composed("look", &[png(1)]));
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
}

#[test]
fn the_images_of_a_replayed_history_are_kept_and_shown() {
    let home = Home::new(SESSIONS);
    let mut window = home.window();
    let current = window.open_session(&home);
    let data = STANDARD.encode(png(7).data);
    home.play(&format!(
        r#"[{{"load_session": [{{"said_image": ["image/png", "{data}"]}}, {{"said": "Fix it"}},
            {{"reply": "Fixed."}}]}}]"#
    ));

    let resumed = resume_in_place(&mut window, current, "outside-1");
    window.until(resumed, |s| s.conversation.status() == Status::Idle);

    let items = window.items(resumed).to_vec();
    let Item::User(prompt) = &items[0] else {
        panic!("{items:?}");
    };
    assert_eq!((prompt.text.as_str(), prompt.images.len()), ("Fix it", 1));
    assert_eq!(window.fetch(resumed, &prompt.images[0].file), Some(png(7)));
}

#[test]
fn a_restored_session_takes_a_prompt_with_images_once_its_agent_runs_again() {
    let home = Home::new(r#"[{"load_session": []}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();

    window.prompt_with(id, "look", &[png(1)]);

    window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    assert_eq!(
        blocks(&window.items(id)[3]),
        serde_json::json!([text_block("look"), image_block(&png(1))])
    );
}

#[test]
fn a_queued_prompt_keeps_its_images_over_a_restart_until_it_is_deleted_edited_or_sent_on() {
    let home =
        Home::new(r#"[{"load_session": []}, {"when": ["long", [{"wait": 60000}]]}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "long");
    window.prompt_with(id, "delete", &[png(1)]);
    window.prompt_with(id, "edit", &[png(2)]);
    window.prompt_with(id, "send", &[png(3)]);
    window.until(id, |s| queued(s).eq(["delete", "edit", "send"]));
    home.stop();

    let mut window = home.window();
    let id = window.registry.latest().unwrap();
    assert_eq!(window.queued(id), ["delete", "edit", "send"]);
    assert!(window.session(id).queue.held);
    assert_eq!(kept(&home), 3);
    let ids: Vec<u64> = window
        .session(id)
        .queue
        .prompts
        .iter()
        .map(|p| p.id)
        .collect();
    let unqueue = |window: &Window, prompt, edit| {
        window.client.send(Request::Unqueue {
            session: id,
            prompt,
            edit,
        });
    };

    unqueue(&window, ids[0], false);
    window.until(id, |s| queued(s).eq(["edit", "send"]));
    window.settled(&home);
    assert_eq!(kept(&home), 2);

    unqueue(&window, ids[1], true);
    let (problems, prompt) = window.given_back();
    assert_eq!(problems, [""; 0]);
    assert_eq!(prompt, composed("edit", &[png(2)]));
    window.settled(&home);
    assert_eq!(kept(&home), 1);

    window.client.send(Request::SendQueued { session: id });
    window.until(id, |s| {
        done(s) && matches!(s.conversation.items().last(), Some(Item::Reply { .. }))
    });
    let items = window.items(id);
    assert_eq!(
        blocks(&items[items.len() - 1]),
        serde_json::json!([text_block("send"), image_block(&png(3))])
    );
    assert_eq!(images_of(&items[items.len() - 2]).len(), 1);
    assert_eq!(window.queued(id), [""; 0]);
    assert_eq!(kept(&home), 1);
}

#[test]
fn a_prompt_held_for_an_agent_that_takes_no_images_stays_held_when_sent_on() {
    const WHY: &str = "This Agent does not take images.";
    let home = Home::new(r#"[{"load_session": []}, {"slow_start": 500}, "no_images", "prompt"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt_with(id, "look", &[png(1)]);
    window.until(id, |s| s.queue.held);

    window.client.send(Request::SendQueued { session: id });
    window.client.send(Request::AddSpace {
        directory: home.0.path().into(),
    });
    let mut problems = Vec::new();
    loop {
        match window.next() {
            Change::Problem(problem) => problems.push(problem),
            Change::SpaceAdded { yours: true, .. } => break,
            _ => {}
        }
    }

    assert_eq!(problems, [WHY]);
    let other = home.window();
    assert!(other.session(id).queue.held);
    assert_eq!(other.queued(id), ["look"]);
    assert_eq!(other.items(id), []);

    // Also when its Agent has to be started again, and has yet to say so.
    home.stop();
    let mut window = home.window();
    let id = window.registry.latest().unwrap();

    window.client.send(Request::SendQueued { session: id });

    while !matches!(window.next(), Change::Problem(why) if why == WHY) {}
    window.until(id, |s| s.queue.held);
    window.settled(&home);
    assert_eq!(window.queued(id), ["look"]);
    assert_eq!(window.items(id), []);
    assert_eq!(kept(&home), 1);
}

#[test]
fn a_queued_command_with_an_image_goes_alone_and_an_unlisted_name_does_not() {
    let home =
        Home::new(r#"[{"commands": [["compact", "Compact"]]}, {"await_file": "shown"}, "blocks"]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");
    window.prompt_with(id, "before", &[png(1)]);
    window.prompt_with(id, "/compact", &[png(2)]);
    window.prompt_with(id, "/nope", &[png(3)]);
    window.prompt(id, "after");
    window.until(id, |s| {
        queued(s).count() == 4 && !s.conversation.commands().is_empty()
    });

    std::fs::write(home.0.path().join("shown"), "").unwrap();

    window.until(id, |s| s.conversation.items().len() == 8 && done(s));
    let items = window.items(id);
    for (reply, text, mark) in [
        (3, "before", 1),
        (5, "/compact", 2),
        (7, "/nope\n\nafter", 3),
    ] {
        assert_eq!(
            blocks(&items[reply]),
            serde_json::json!([text_block(text), image_block(&png(mark))])
        );
    }
}

/// What `ahi-cli` names the Session, which no window is told: that of the directory it is kept in.
fn key_of(home: &Home, id: SessionId) -> String {
    let suffix = format!("-{id}");
    for _ in 0..1000 {
        let kept = std::fs::read_dir(home.directory().join("sessions"));
        let mut names = kept.into_iter().flatten().flatten();
        let key = names.find_map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            name.ends_with(&suffix).then_some(name)
        });
        if let Some(key) = key {
            return key;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("Session {id} is not kept")
}

/// A Session with a Queued Prompt that has an image, and so waits for its Agent, which is as
/// `configure` has it, to say whether it takes one. A letter is sent to it.
fn sent_a_letter_as_its_agent_starts(
    window: &mut Window,
    home: &Home,
    configure: impl Fn(&Home),
) -> (SessionId, Item) {
    let sender = window.open_session(home);
    window.prompt(sender, "hello");
    window.until(sender, |s| s.conversation.items().len() == 2 && done(s));
    configure(home);
    let id = window.open_session(home);
    window.prompt_with(id, "look", &[png(1)]);
    window.until(id, |s| queued(s).eq(["look"]));
    let from = key_of(home, sender);
    let title = window.session(sender).title().unwrap();
    let letter = user(&format!("<ahi from=\"{from} {title}\">letter</ahi>"));

    let printed = home.send(&from, &key_of(home, id), "letter");

    assert_eq!(printed, "{\"queued\":true}\n");
    (id, letter)
}

/// An Agent that takes a while to start, and then takes images.
fn slow(home: &Home) {
    home.play(r#"[{"slow_start": 2000}, "prompt"]"#);
}

/// What the Session was prompted with.
fn said(items: &[Item]) -> Vec<&Item> {
    let users = items.iter().filter(|item| matches!(item, Item::User(_)));
    users.collect()
}

#[test]
fn a_letter_waits_for_the_queued_prompts_that_wait_for_their_agent() {
    let home = Home::new(r#"["prompt"]"#);
    let mut window = home.window();
    let (id, letter) = sent_a_letter_as_its_agent_starts(&mut window, &home, slow);

    window.until(id, |s| s.conversation.items().len() == 4 && done(s));
    let items = window.items(id);
    assert_eq!(images_of(&items[0]).len(), 1);
    assert_eq!(items[2], letter);
}

#[test]
fn a_letter_is_delivered_past_queued_prompts_that_turn_out_to_be_held() {
    let takes_none: fn(&Home) =
        |home| home.play(r#"[{"slow_start": 2000}, "no_images", "prompt"]"#);
    // It ends before it says anything, and that of the letter does not.
    let does_not_start: fn(&Home) = |home| {
        play_an_agent_that_says_nothing(home);
    };
    for configure in [takes_none, does_not_start] {
        let home = Home::new(r#"["prompt"]"#);
        let mut window = home.window();
        let (id, letter) = sent_a_letter_as_its_agent_starts(&mut window, &home, configure);
        home.play(r#"["prompt"]"#);

        window.until(id, |s| said(s.conversation.items()) == [&letter] && done(s));

        assert_eq!(window.queued(id), ["look"]);
        assert!(window.session(id).queue.held);
    }
}

#[test]
fn a_letter_is_delivered_once_the_queued_prompts_ahead_of_it_are_deleted() {
    for left in [None, Some("text")] {
        let home = Home::new(r#"["prompt"]"#);
        let mut window = home.window();
        let (id, letter) = sent_a_letter_as_its_agent_starts(&mut window, &home, slow);
        if let Some(text) = left {
            window.prompt(id, text);
            window.until(id, |s| queued(s).eq(["look", text]));
        }
        let prompt = window.session(id).queue.prompts[0].id;

        window.client.send(Request::Unqueue {
            session: id,
            prompt,
            edit: false,
        });

        let expected: Vec<Item> = left.map(user).into_iter().chain([letter]).collect();
        window.until(id, |s| {
            said(s.conversation.items()).into_iter().eq(&expected) && done(s)
        });
    }
}

/// A restored Child with an image prompt that waits for its Agent, which is as `configure` has
/// it, to start. Its one earlier turn completed, and its Parent has a turn open, to wait in.
fn restored_child_with_a_waiting_prompt(
    configure: impl Fn(&Home),
) -> (Home, Window, SessionId, String, String) {
    let scenario = format!(
        r#"[{{"load_session": []}}, {START}, {{"when": ["long", [{{"reply": "on it"}}, {{"wait": 60000}}]]}}]"#
    );
    let home = Home::new(&scenario);
    let mut window = home.window();
    let [(parent, from), (child, to)] = parent_and_child(&mut window, &home);
    home.stop();
    let mut window = home.window();
    window.prompt(parent, "long");
    // Only once its Agent has read the scenario, which `configure` writes over.
    window.until(parent, |s| {
        matches!(s.conversation.items().last(), Some(Item::Reply { text, .. }) if text == "on it")
    });
    configure(&home);
    window.prompt_with(child, "look", &[png(1)]);
    window.until(child, |s| queued(s).eq(["look"]));
    (home, window, child, from, to)
}

/// `ahi-cli wait` for the Child `to`, left running.
fn waiting_for(home: &Home, from: &str, to: &str, timeout: &str) -> std::process::Child {
    let mut command = home.command(&["wait", to, "--timeout", timeout]);
    command.env("AHI_SESSION", from).stdout(Stdio::piped());
    command.spawn().unwrap()
}

/// What it printed of the Child.
fn waited_of(waiting: std::process::Child) -> serde_json::Value {
    let output = waiting.wait_with_output().unwrap();
    let printed = last_printed(&String::from_utf8(output.stdout).unwrap());
    let child = &printed["sessions"][0];
    serde_json::json!([
        printed["reason"],
        child["status"],
        child["outcome"],
        child["reply"]
    ])
}

#[test]
fn ahi_wait_waits_for_a_queued_prompt_that_waits_for_its_agent() {
    for letter in [false, true] {
        let slow =
            |home: &Home| home.play(r#"[{"load_session": []}, {"slow_start": 2000}, "prompt"]"#);
        let (home, _window, _, from, to) = restored_child_with_a_waiting_prompt(slow);
        if letter {
            assert_eq!(home.send(&from, &to, "letter"), "{\"queued\":true}\n");
        }

        // Nothing of the earlier turn is told while the new one is to come.
        let early = waited_of(waiting_for(&home, &from, &to, "0"));
        let expected = serde_json::json!(["timeout", "working", null, null]);
        assert_eq!(early, expected, "letter: {letter}");

        let over = waited_of(waiting_for(&home, &from, &to, "20"));
        assert_eq!(over[0], "done", "letter: {letter}");
        assert_eq!(over[2], "completed", "letter: {letter}");
        let reply = over[3].as_str().expect("the reply of the new turn");
        assert!(
            reply.ends_with(if letter { "letter</ahi>" } else { "look" }),
            "{reply}"
        );
    }
}

#[test]
fn ahi_wait_ends_when_the_waiting_prompt_is_held() {
    let takes_none: fn(&Home) =
        |home| home.play(r#"[{"load_session": []}, {"slow_start": 2000}, "no_images", "prompt"]"#);
    let does_not_start: fn(&Home) = |home| {
        play_an_agent_that_says_nothing(home);
    };
    for configure in [takes_none, does_not_start] {
        let (home, mut window, child, from, to) = restored_child_with_a_waiting_prompt(configure);

        let over = waited_of(waiting_for(&home, &from, &to, "20"));

        assert_eq!(over, serde_json::json!(["done", "done", "completed", null]));
        window.until(child, |s| s.queue.held);
    }
}

#[test]
fn ahi_wait_ends_when_the_waiting_prompt_is_deleted() {
    let slow =
        |home: &Home| home.play(r#"[{"load_session": []}, {"slow_start": 60000}, "prompt"]"#);
    let (home, window, child, from, to) = restored_child_with_a_waiting_prompt(slow);
    let waiting = waiting_for(&home, &from, &to, "20");
    // No one is told that the Server has taken it.
    std::thread::sleep(Duration::from_millis(500));

    let prompt = window.session(child).queue.prompts[0].id;
    window.client.send(Request::Unqueue {
        session: child,
        prompt,
        edit: false,
    });

    let over = waited_of(waiting);
    assert_eq!(over, serde_json::json!(["done", "done", "completed", null]));
}

/// A HOME whose Agent is Kiro, and the file of the agent that ahi writes there.
fn kiro_home(scenario: &str) -> (Home, PathBuf) {
    let home = Home::new(&format!(
        r#"["kiro", "status", {{"load_session": []}}{scenario}]"#
    ));
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"en\"\n{agents}")).unwrap();
    let file = home.0.path().join(".kiro").join("agents").join("ahi.md");
    (home, file)
}

fn error_of(items: &[Item]) -> &str {
    let failed = items.iter().find_map(|item| match item {
        Item::Error(why) => Some(why),
        _ => None,
    });
    failed.unwrap_or_else(|| panic!("no failure: {items:?}"))
}

/// Prompts a Session whose Agent cannot start, and returns what it says.
fn unstarted(window: &mut Window, id: SessionId, text: &str) -> Vec<Item> {
    let before = window.items(id).len();
    window.prompt(id, text);
    window.until(id, |s| {
        let items = &s.conversation.items()[before..];
        items.iter().any(|item| matches!(item, Item::Error(_)))
    });
    window.items(id)[before..].to_vec()
}

#[test]
fn kiro_runs_the_agent_of_ahi_and_gets_no_mcp_server() {
    let (home, file) =
        kiro_home(r#", {"when": ["meta", ["meta"]]}, {"when": ["mcp", ["mcp_servers"]]}"#);
    let mut window = home.window();
    let id = window.open_session(&home);

    let meta = replied(&turn(&mut window, id, "meta")).to_owned();
    let servers = replied(&turn(&mut window, id, "mcp")).to_owned();

    assert!(meta.contains(r#""modeId":"ahi""#), "{meta}");
    assert_eq!(servers, "[]");
    let agent = std::fs::read_to_string(file).unwrap();
    for part in [
        "name: ahi\n",
        r#"tools: ["read", "write", "shell", "web", "@mcp"]"#,
        // What the MCP server would have said.
        "a ```mermaid block",
        "ahi-cli ask",
    ] {
        assert!(agent.contains(part), "no {part:?} in {agent}");
    }
}

#[test]
fn the_agent_file_of_the_user_is_left_as_it_is_until_they_move_it() {
    let (home, file) = kiro_home(r#", "session""#);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "mine").unwrap();
    let mut window = home.window();
    let id = window.open_session(&home);

    let items = unstarted(&mut window, id, "one");

    let why = error_of(&items);
    assert!(why.contains(file.to_str().unwrap()), "{why}");
    assert!(
        !items.iter().any(|item| matches!(item, Item::Guidance(_))),
        "{items:?}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");

    std::fs::remove_file(&file).unwrap();
    let items = turn(&mut window, id, "two");

    assert!(replied(&items).starts_with("session-"), "{items:?}");
}

#[test]
fn an_agent_file_that_ahi_wrote_is_brought_up_to_date() {
    let (home, file) = kiro_home(r#", "session""#);
    let mut window = home.window();
    let id = window.open_session(&home);
    turn(&mut window, id, "one");
    let written = std::fs::read_to_string(&file).unwrap();
    let older = format!("{written}older\n");
    std::fs::write(&file, older).unwrap();

    let second = window.open_session(&home);
    turn(&mut window, second, "one");

    assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
}

#[test]
fn kiro_without_the_agent_of_ahi_gets_no_prompt_and_says_why() {
    for (scenario, workspace, why) in [
        (r#", "keeps_mode""#, false, "did not apply the agent `ahi`"),
        (
            "",
            true,
            "change its `name:` line, or move the file out of `agents`",
        ),
    ] {
        let (home, _) = kiro_home(&format!(r#"{scenario}, "session""#));
        if workspace {
            let own = home.0.path().join(".kiro-of-workspace");
            std::fs::create_dir_all(own.join(".kiro/agents")).unwrap();
            let theirs = "---\nname: ahi\n---\n";
            std::fs::write(own.join(".kiro/agents/theirs.md"), theirs).unwrap();
        }
        let mut window = home.window();
        let directory = match workspace {
            true => home.0.path().join(".kiro-of-workspace"),
            false => home.0.path().to_owned(),
        };
        let space = window.space(&directory);
        window.client.send(Request::OpenSession {
            space,
            agent: "Fake".into(),
            from: None,
        });
        let id = loop {
            if let Change::SessionOpened { session, .. } = window.next() {
                break session;
            }
        };

        let items = unstarted(&mut window, id, "one");

        let said = error_of(&items);
        assert!(said.contains(why), "no {why:?}: {said}");
        assert!(
            !items
                .iter()
                .any(|item| matches!(item, Item::Reply { .. } | Item::Guidance(_))),
            "{items:?}"
        );
    }
}

#[test]
fn another_agent_of_the_user_named_ahi_gets_no_prompt_until_it_is_named_otherwise() {
    // Kiro runs the later of two files that say `name: ahi`, whatever the files are called.
    for other in ["mine.md", "zz-mine.md"] {
        let (home, file) = kiro_home(r#", "session""#);
        let theirs = file.with_file_name(other);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&theirs, "---\nname: ahi\ndescription: my own\n---\n").unwrap();
        let mut window = home.window();
        let id = window.open_session(&home);

        let items = unstarted(&mut window, id, "one");

        let why = error_of(&items);
        assert!(
            why.contains("change its `name:` line, or move the file out of `agents`"),
            "{why}"
        );
        assert!(
            !items
                .iter()
                .any(|item| matches!(item, Item::Reply { .. } | Item::Guidance(_))),
            "{items:?}"
        );

        std::fs::write(&theirs, "---\nname: mine\ndescription: my own\n---\n").unwrap();
        let items = turn(&mut window, id, "two");

        assert!(replied(&items).starts_with("session-"), "{items:?}");
    }
}

#[test]
fn a_kiro_conversation_made_outside_ahi_is_switched_to_the_agent_of_ahi() {
    let (home, _) =
        kiro_home(r#", {"listed": [["outside", "Earlier", "2000-01-01T00:00:00Z"]]}, "session""#);
    let mut window = home.window();
    let current = window.open_session(&home);
    window.client.send(Request::Resume {
        session: current,
        conversation: "outside".into(),
    });
    let id = loop {
        if let Change::SessionOpened { session, .. } = window.next() {
            break session;
        }
    };

    let items = turn(&mut window, id, "one");

    assert_eq!(replied(&items), "outside");
}

#[test]
fn a_child_of_kiro_has_the_model_and_effort_it_is_started_with() {
    // Also when Kiro tells of its models only after it has the session.
    for later in ["", r#", "models_later""#] {
        let (home, _) = kiro_home(&format!(
            r#"{later},
            {{"when": ["go", [
                {{"ahi": ["start", "settings", "--model", "b", "--effort", "High"]}},
                {{"ahi": ["wait"]}}
            ]]}},
            {{"when": ["settings", ["model_settings"]]}}"#
        ));
        let mut window = home.window();
        let parent = window.open_session(&home);

        let items = turn(&mut window, parent, "go");

        let said = replied(&items);
        assert!(said.contains("b/High/32K"), "{said}");
    }
}

#[test]
fn ahi_start_with_a_role_is_refused_by_kiro_which_has_none() {
    let (home, _) =
        kiro_home(r#", {"when": ["go", [{"ahi": ["start", "task", "--role", "reviewer"]}]]}"#);
    let mut window = home.window();
    let parent = window.open_session(&home);

    let items = turn(&mut window, parent, "go");

    let said = replied(&items);
    assert!(
        said.contains("This Agent offers no Role to choose."),
        "{said}"
    );
    assert_eq!(window.sessions().count(), 1);
}

#[test]
fn the_command_of_the_agent_of_ahi_is_not_offered() {
    let (home, _) = kiro_home(r#", {"commands": [["compact", "Compact"]]}"#);
    let mut window = home.window();
    let id = window.open_session(&home);

    turn(&mut window, id, "one");
    window.until(id, |s| !s.conversation.commands().is_empty());

    let commands = &window.session(id).conversation.commands();
    let names: Vec<&str> = commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["compact"]);
}

/// Usage as Kiro 3.14.0 tells of it.
fn kiro_context(percent: f64) -> String {
    format!(
        r#"{{"info": {{"kind": "context_usage", "usagePercentage": {percent},
            "contextUsage": {{"usagePercentage": {percent}}}}}}}"#
    )
}

fn kiro_credits(usage: f64) -> String {
    format!(
        r#"{{"info": {{"kind": "session_usage",
            "credits": [{{"usage": {usage}, "unit": "credit", "unitPlural": "credits"}}]}}}}"#
    )
}

fn kiro_account(used: f64) -> String {
    format!(
        r#"{{"success": true, "message": "Plan: KIRO FREE | 1 usage breakdowns",
            "data": {{"planName": "KIRO FREE", "billingCycleReset": "2027-02-01",
            "usageBreakdowns": [{{"resourceType": "CREDIT", "displayName": "Credits",
            "used": {used}, "limit": 50, "percentage": 1, "hasLimit": true}}]}}}}"#
    )
}

fn credits_meter(session: &Session) -> (&str, Option<f64>, Option<&str>) {
    let [meter] = &session.conversation.quota[..] else {
        panic!("{:?}", session.conversation.quota);
    };
    (&meter.name, meter.percent, meter.reset.as_deref())
}

#[test]
fn kiro_tells_context_and_session_credit_apart_and_both_stay() {
    let turn_of_kiro = [
        kiro_context(0.4768),
        kiro_credits(0.03483676865671642),
        r#"{"info": {"kind": "turn_completion", "status": "success"}}"#.into(),
        kiro_context(0.48),
        r#"{"when": ["more", [
            {"info": {"kind": "session_usage", "credits": [
                {"usage": 1.25, "unit": "credit", "unitPlural": "credits"}]}}]]}"#
            .into(),
        r#"{"when": ["less", [
            {"info": {"kind": "context_usage"}},
            {"info": {"kind": "session_usage"}},
            {"info": {"kind": "something_new"}}]]}"#
            .into(),
    ];
    let home = Home::new(&format!(r#"["kiro", {}]"#, turn_of_kiro.join(",")));
    let mut window = home.window();
    let id = window.open_session(&home);

    turn(&mut window, id, "hi");
    assert_eq!(window.session(id).conversation.context, Some(0.48));
    assert_eq!(
        window.session(id).conversation.cost.as_deref(),
        Some("0.03 credits")
    );

    // The total of the session, which takes the place of the one before it.
    turn(&mut window, id, "more");
    assert_eq!(
        window.session(id).conversation.cost.as_deref(),
        Some("1.25 credits")
    );

    // What lacks its value changes nothing.
    turn(&mut window, id, "less");
    assert_eq!(window.session(id).conversation.context, Some(0.48));
    assert!(window.session(id).conversation.cost.is_some());
}

#[test]
fn a_small_credit_of_kiro_does_not_read_as_none() {
    let home = Home::new(&format!(r#"["kiro", {}]"#, kiro_credits(0.0004)));
    let mut window = home.window();
    let id = window.open_session(&home);

    turn(&mut window, id, "hi");

    assert_eq!(
        window.session(id).conversation.cost.as_deref(),
        Some("<0.01 credits")
    );
    assert_eq!(window.session(id).conversation.context, None);
}

#[test]
fn a_loaded_session_of_kiro_has_the_usage_it_replays() {
    let history = [kiro_context(0.5946), kiro_credits(0.02961137247097844)].join(",");
    let home = Home::new(&format!(
        r#"["kiro", {{"listed": [["outside", "Earlier", "2000-01-01T00:00:00Z"]]}},
            {{"load_session": [{history}]}}]"#
    ));
    let mut window = home.window();
    let current = window.open_session(&home);

    window.client.send(Request::Resume {
        session: current,
        conversation: "outside".into(),
    });
    let id = loop {
        if let Change::SessionOpened { session, .. } = window.next() {
            break session;
        }
    };
    window.until(id, |s| {
        s.conversation.cost.is_some() && s.conversation.context.is_some()
    });

    assert_eq!(window.session(id).conversation.context, Some(0.5946));
    assert_eq!(
        window.session(id).conversation.cost.as_deref(),
        Some("0.03 credits")
    );
}

#[test]
fn the_account_of_kiro_is_asked_once_ready_and_after_each_turn() {
    let answers = [kiro_account(0.69), kiro_account(20.)].join(",");
    let scenario = format!(r#"["kiro", {{"account_usage": [{answers}]}}]"#);
    let home = Home::new(&scenario);
    let mut window = home.window();
    let id = window.open_session(&home);

    window.until(id, |s| !s.conversation.quota.is_empty());
    assert_eq!(
        credits_meter(window.session(id)),
        ("Credits", Some(1.38), Some("2027-02-01T00:00:00Z"))
    );

    turn(&mut window, id, "hi");
    window.until(id, |s| s.conversation.quota[0].percent == Some(40.));
}

#[test]
fn a_usage_of_the_account_that_kiro_cannot_tell_changes_nothing() {
    let unknown = [
        "null".into(),
        r#"{"success": false, "message": "no"}"#.into(),
        r#"{"success": true}"#.into(),
        r#"{"success": true, "data": {"usageBreakdowns": [
            {"displayName": "Credits", "hasLimit": false, "used": 3}, {"hasLimit": true}]}}"#
            .to_owned(),
    ];
    let answers = [kiro_account(10.), unknown.join(","), kiro_account(30.)];
    let scenario = format!(
        r#"["kiro", {{"account_usage": [{}]}}, {{"reply": "ok"}}]"#,
        answers.join(",")
    );
    let home = Home::new(&scenario);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.until(id, |s| !s.conversation.quota.is_empty());

    for _ in 0..4 {
        turn(&mut window, id, "hi");
        assert_eq!(credits_meter(window.session(id)).1, Some(20.));
    }
    turn(&mut window, id, "hi");
    window.until(id, |s| {
        s.conversation
            .quota
            .first()
            .is_some_and(|meter| meter.percent == Some(60.))
    });
}

#[test]
fn a_session_of_kiro_goes_on_when_it_cannot_tell_its_account() {
    let home = Home::new(r#"["kiro", {"reply": "ok"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);

    turn(&mut window, id, "hi");
    turn(&mut window, id, "again");

    assert!(window.session(id).conversation.quota.is_empty());
    assert_eq!(window.status(id), Status::Done);
}

/// A sandbox of an Agent refuses the socket as the system does a file without the permission.
#[test]
#[cfg(unix)] // Windows has no mode to take the permission away with.
fn an_agent_command_that_may_not_connect_says_that_a_sandbox_blocks_the_server() {
    let home = Home::new(START);
    let config = home.directory().join("config.toml");
    let agents = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("language = \"en\"\n{agents}")).unwrap();
    // One that nothing listens on will do, as the permission is checked first.
    let socket = home.directory().join("server.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o000)).unwrap();

    for args in [&["ask"][..], &["start", "task"], &["wait"]] {
        let mut command = home.command(args);
        command
            .env("AHI_SESSION", "1")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let question = r#"{"questions": [{"prompt": "?", "kind": "text"}]}"#;
        let mut stdin = child.stdin.take().unwrap();
        // Only `ask` reads it.
        let _ = stdin.write_all(question.as_bytes());
        drop(stdin);
        let output = over(child);

        assert!(!output.status.success(), "{args:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(
            said.contains("sandbox of this Agent blocks the Server of ahi"),
            "{args:?}: {said}"
        );
    }
    // So that dropping `home` does not wait on it.
    std::fs::remove_file(socket).unwrap();
}

#[test]
fn a_server_that_starts_removes_the_records_of_long_closed_sessions() {
    let home = Home::new("[]");
    let [old, recent] = [("old", 8), ("recent", 6)].map(|(key, days)| {
        let session = home.directory().join("sessions").join(key);
        std::fs::create_dir_all(&session).unwrap();
        let record = serde_json::json!({
            "space": 1, "directory": home.0.path(), "agent": "Fake", "acp": null,
            "title": "hi", "status": "Done", "open": false, "created": 1, "changed": 1
        });
        let file = session.join("session.json");
        std::fs::write(&file, record.to_string()).unwrap();
        let file = std::fs::File::options().write(true).open(file).unwrap();
        let age = Duration::from_secs(days * 24 * 60 * 60);
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
        session
    });

    // It has loaded and removed before it answers a window.
    let _window = home.window();

    assert!(!old.exists());
    assert!(recent.is_dir());
}
