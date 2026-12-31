//! The Server: `ahi server` in a HOME of its own, with the fake Agent of `examples/fake_agent.rs`,
//! spoken to over its socket as a window does.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use ahi::client::{self, Client};
use ahi::conversation::{ChoiceKind, Item, Status, ToolStatus};
use ahi::protocol::{ReadOnly, Request};
use ahi::registry::{Change, Registry, Session, SessionId};
use common::fake;

/// A HOME whose `config.toml` lists the fake Agent, with a notifier that only writes down what it
/// is asked to show. Dropping it stops its Server.
struct Home(tempfile::TempDir);

impl Home {
    fn new(scenario: &str) -> Self {
        // Short, as macOS limits the path of a socket to 104 bytes.
        let home = Self(tempfile::tempdir_in("/tmp").unwrap());
        std::fs::create_dir(home.directory()).unwrap();
        std::fs::create_dir(home.0.path().join("bin")).unwrap();
        // The one of macOS and the one of Linux. An argument a line.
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
        home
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
        self.0.path().join(".ahi")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ahi"));
        let path = std::env::var("PATH").unwrap();
        command
            .args(args)
            .env("HOME", self.0.path())
            .env("PATH", format!("{}/bin:{path}", self.0.path().display()));
        command
    }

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
            panic!("no more messages, at {items:?}")
        });
        self.registry.follow(message)
    }

    fn open_session(&mut self, home: &Home) -> SessionId {
        self.client.send(Request::OpenSession {
            directory: home.0.path().into(),
            agent: "Fake".into(),
        });
        loop {
            if let Change::SessionOpened { session, yours } = self.next() {
                assert!(yours);
                return session;
            }
        }
    }

    fn prompt(&self, session: SessionId, text: &str) {
        let text = text.into();
        self.client.send(Request::Prompt { session, text });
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

/// Whether the process is there, and not only waiting to be reaped.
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
    while !home.directory().join(client::SOCKET).exists() {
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
    assert_eq!(window.status(id), Status::Done);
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
    assert!(!home.directory().join(client::SOCKET).exists());
    // Saved, and the Agent could not load its session.
    let window = home.window();
    assert_eq!(window.sessions().count(), 2);
    for session in window.sessions() {
        assert_eq!(session.read_only, Some(ReadOnly::AgentCannotContinue));
        assert_eq!(session.conversation.status(), Status::Done);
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

    let space = home.0.path().file_name().unwrap().to_str().unwrap();
    assert!(arguments.ends_with(&[space.into(), format!("확인 필요: {title}")]));
    assert!(
        !arguments
            .iter()
            .any(|argument| argument.contains("watched"))
    );
}

#[test]
fn every_window_sees_a_session_and_a_prompt_during_its_turn_does_nothing() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 300}, {"reply": "lo"}]"#);
    let mut first = home.window();
    let mut second = home.window();
    let id = first.open_session(&home);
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
        window.until(id, |s| s.conversation.items().len() == 2 && done(s));
    }
    let asked = first.items(id)[0].clone();
    assert!([user("one"), user("two")].contains(&asked));
    for window in [first, second] {
        assert_eq!(
            home.window().items(id),
            [asked.clone(), reply("Hello", true)]
        );
        window.client.close();
    }
}

/// Where there is no socket, the Server runs in the window's process.
#[test]
fn a_server_in_the_process_of_the_window_saves_as_it_closes() {
    let home = Home::new(r#"[{"reply": "yes"}]"#);
    let mut window = Window::of(client::in_process(&home.directory()).unwrap());
    let id = window.open_session(&home);
    window.prompt(id, "hi");
    window.until(id, |s| s.conversation.items().len() == 2 && done(s));

    window.client.close();

    let window = Window::of(client::in_process(&home.directory()).unwrap());
    let id = window.registry.latest().unwrap();
    assert_eq!(window.items(id), [user("hi"), reply("yes", true)]);
    window.client.close();
}

/// A window on another machine: `ahi connect`, which `ssh` would run there.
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

#[test]
fn ahi_connect_that_fails_says_why() {
    let mut command = Command::new("sh");
    command.args(["-c", "echo 'sh: ahi: command not found' >&2; exit 127"]);
    let error = client::through(command).err().unwrap().to_string();
    assert!(error.contains("ahi: command not found"), "{error}");
}

#[test]
fn a_typed_directory_of_the_server_makes_a_space_and_a_wrong_one_a_problem() {
    let home = Home::new("[]");
    std::fs::create_dir(home.0.path().join("proj")).unwrap();
    let (client, snapshot) = client::through(home.command(&["connect"])).unwrap();
    assert_eq!(snapshot.agents, ["Fake"]);
    let mut window = Window::of((client, snapshot));
    let mut add = |directory: &str| {
        window.client.send(Request::AddSpace {
            directory: directory.into(),
        });
        window.next()
    };
    let added = Change::SpaceAdded {
        directory: home.0.path().join("proj"),
        yours: true,
    };

    assert_eq!(add("~/proj/"), added);
    assert_eq!(add("proj"), added);
    assert!(matches!(add("~/porj"), Change::Problem(why) if why.contains("porj")));
    assert_eq!(window.registry.spaces().len(), 1);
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
