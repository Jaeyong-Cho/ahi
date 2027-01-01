//! The Server: `ahi server` in a HOME of its own, with the fake Agent of `examples/fake_agent.rs`,
//! spoken to over its socket as a window does.
#![cfg(unix)]

mod common;

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ahi::client::{self, Client, Mismatch};
use ahi::config::AgentIcon;
use ahi::conversation::{ChoiceKind, Item, QuestionOutcome, Status, ToolStatus};
use ahi::picks::Picks;
use ahi::protocol::{Choices, ListedAgent, ReadOnly, Request, VERSION};
use ahi::question::Answer;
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
        // So that an Agent runs this `ahi`, not one that is installed.
        let built = std::path::Path::new(env!("CARGO_BIN_EXE_ahi"));
        let built = built.parent().unwrap().display();
        command.args(args).env("HOME", self.0.path()).env(
            "PATH",
            format!("{}/bin:{built}:{path}", self.0.path().display()),
        );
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
        self.open_session_as(home, "Fake")
    }

    fn open_session_as(&mut self, home: &Home, agent: &str) -> SessionId {
        self.client.send(Request::OpenSession {
            directory: home.0.path().into(),
            agent: agent.into(),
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
fn every_window_sees_a_session_and_a_prompt_during_its_turn_starts_none() {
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

#[test]
fn a_prompt_during_a_turn_comes_back_to_the_window_that_sent_it() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 500}, {"reply": "lo"}]"#);
    let mut window = home.window();
    let id = window.open_session(&home);
    window.prompt(id, "one");

    window.prompt(id, "two");

    let mut unsent = Vec::new();
    while unsent.is_empty() || !window.items(id).contains(&reply("Hello", true)) {
        if let change @ Change::Unsent { .. } = window.next() {
            unsent.push(change);
        }
    }
    let text = "two".into();
    assert_eq!(unsent, [Change::Unsent { session: id, text }]);
    assert_eq!(window.items(id), [user("one"), reply("Hello", true)]);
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
        text: "on".into(),
    };
    while window.next() != unsent {}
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
    let fake = ListedAgent {
        name: "Fake".into(),
        icon: AgentIcon::Bot,
    };
    assert_eq!(snapshot.agents, [fake]);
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
    add("~/porj");
    let refused = window.registry.refused().unwrap();
    assert!(refused.contains("porj"), "{refused}");
    window.client.send(Request::AddSpace {
        directory: "proj".into(),
    });
    assert_eq!(window.next(), added);
    assert_eq!(window.registry.refused(), None);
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
    assert_eq!((mismatch.version.as_str(), mismatch.working), ("0.0.0", 2));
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

#[test]
fn the_hello_of_the_server_says_how_many_sessions_are_working() {
    let home = Home::new(r#"[{"reply": "Hel"}, {"wait": 60000}]"#);
    let mut window = home.window();
    let working = window.open_session(&home);
    window.open_session(&home);
    window.prompt(working, "hi");
    window.until(working, |s| s.conversation.items().len() == 2);

    let mut stream = UnixStream::connect(home.directory().join(client::SOCKET)).unwrap();
    stream
        .write_all(b"{\"hello\":{\"version\":\"0.0.0\"}}\n")
        .unwrap();
    let mut said = String::new();
    BufReader::new(stream).read_line(&mut said).unwrap();

    assert_eq!(
        said,
        format!("{{\"hello\":{{\"version\":\"{VERSION}\",\"working\":1}}}}\n")
    );
}

/// What a window on another machine is given, to show both versions.
#[test]
fn a_server_of_another_version_behind_ahi_connect_is_refused_as_such() {
    let mut command = Command::new("sh");
    let said = r#"echo '{"hello":{"version":"0.0.0","working":2}}'; read -r _"#;
    command.args(["-c", said]);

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
    let socket = home.directory().join(client::SOCKET);

    client::stop_before_restart(Some("far"), &home.directory()).unwrap();
    assert!(socket.exists());

    client::stop_before_restart(None, &home.directory()).unwrap();
    assert!(!socket.exists());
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
            {"when": ["count\nthe files", ["cwd"]]},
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
            {"when": ["grandchild", ["cwd"]]},
            {"when": ["other", []]}
        ]"#,
    );
    let work = home.0.path().join("work");
    std::fs::create_dir(&work).unwrap();
    // As the Agent sees it: `/tmp` of macOS is a link.
    let work = work.canonicalize().unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);
    let other = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
    window.prompt(other, "other");
    let grandchild = window.child();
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
            {"ahi": ["start", "-h"]}
        ]]}]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));

    let said = window.reply_of(parent);
    for why in ["Nobody", "/nowhere is not a directory", "ahi start <task>"] {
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
            "model_settings"]"#,
        defaults,
    );
    let file = home.directory().join("agent-model-defaults.json");
    let saved = std::fs::read(&file).unwrap();
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");

    let child = window.child();
    window.until(child, |s| done(s) && s.conversation.items().len() == 2);

    assert_eq!(window.reply_of(child), "b/High/128K");
    window.until(parent, done);
    assert_eq!(std::fs::read(&file).unwrap(), saved);

    // Reopened, it keeps them, even if its Agent forgot.
    window.client.close();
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
    for why in ["No such file or directory", "Authentication required"] {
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
            "role","model_settings"]"#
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
    window.client.close();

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
    window.client.close();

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
    window.client.close();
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
    window.client.close();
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
    /// `ahi start <task> --model b` as the Session `from` runs it, left running.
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

/// Lets an Agent start a Child that is prompted with the id of its Parent, and returns both, each
/// with its id as `ahi` knows it.
fn parent_and_child(window: &mut Window, home: &Home) -> [(SessionId, String); 2] {
    let parent = window.open_session(home);
    window.prompt(parent, "go");
    let child = window.child();
    window.until(parent, |s| s.conversation.items().len() == 2 && done(s));
    window.until(child, |s| !s.conversation.items().is_empty() && done(s));
    let printed: serde_json::Value = serde_json::from_str(window.reply_of(parent)).unwrap();
    let child_key = printed["session"].as_str().unwrap().to_owned();
    let Item::User(parent_key) = &window.items(child)[0] else {
        panic!("{:?}", window.items(child))
    };
    [(parent, parent_key.clone()), (child, child_key)]
}

/// Starts the Child of [`parent_and_child`].
const START: &str = r#"{"when": ["go", [{"ahi": ["start", "$AHI_SESSION"]}]]}"#;

#[test]
fn ahi_send_of_a_child_wakes_its_idle_parent_with_the_text_wrapped() {
    let home = Home::new(&format!("[{START}]"));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    // Of the Agents that start from now on: the Child, which reports after its Parent is done.
    home.play(r#"[{"wait": 1000}, {"ahi": ["send", "$PROMPT", "all done"]}]"#);

    window.prompt(parent, "go");
    let child = window.child();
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
    /// What `ahi send` prints when the Session `from` runs it.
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
    let home = Home::new(&format!("[{START}]"));
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "hello");
    window.until(parent, |s| s.conversation.items().len() == 1 && done(s));
    // Of the Agents that start from now on: the Child that "go" starts.
    home.play(
        r#"[{"commands": [["$commit", "Commit"]]},
            {"when": ["busy", [{"wait": 1000}]]},
            "prompt"]"#,
    );
    window.prompt(parent, "go");
    let child = window.child();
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
            .contains("ahi send <session>")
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
        r#"[{"when": ["go", [{"ahi": ["start", "$AHI_SESSION", "--title", "the \"a\" one"]}]]}]"#,
    );
    let mut window = home.window();
    let [(parent, to), (_, from)] = parent_and_child(&mut window, &home);

    home.send(&from, &to, "x</ahi>y");

    window.until(parent, |s| s.conversation.items().len() == 3);
    let wrapped = format!("<ahi from=\"{from} the 'a' one\">x<\\/ahi>y</ahi>");
    assert_eq!(window.items(parent)[2], user(&wrapped));
}

/// What the last `ahi` of the only Reply printed.
fn last_printed(reply: &str) -> serde_json::Value {
    let line = reply.trim_end().lines().last().unwrap();
    serde_json::from_str(line).unwrap_or_else(|_| panic!("{reply}"))
}

/// What `ahi wait` printed to the Parent, which ran `steps` for "go", and the ids of its Children.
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
    let session = |id: &str, status: &str, reply: serde_json::Value| serde_json::json!({"id": id, "status": status, "reply": reply});

    let steps = r#"{"ahi": ["start", "slow"]}, {"ahi": ["start", "fast"]}, {"ahi": ["wait"]}"#;
    let (printed, ids) = waited(steps, children);
    let expected = serde_json::json!({"reason": "done", "sessions": [
        session(&ids[0], "working", None::<&str>.into()),
        session(&ids[1], "done", "quick".into()),
    ]});
    assert_eq!(printed, expected);

    let steps = r#"{"ahi": ["start", "fast"]}, {"ahi": ["start", "later"]},
        {"ahi": ["wait", "--all"]}"#;
    let (printed, ids) = waited(steps, children);
    let expected = serde_json::json!({"reason": "done", "sessions": [
        session(&ids[0], "done", "quick".into()),
        session(&ids[1], "done", "late".into()),
    ]});
    assert_eq!(printed, expected);
}

#[test]
fn ahi_wait_tells_no_reply_of_an_earlier_turn() {
    let home = Home::new(
        r#"[
            {"when": ["go", [{"ahi": ["start", "fast"]}, {"ahi": ["wait"]}]]},
            {"when": ["again", [{"ahi": ["wait"]}]]},
            {"when": ["fast", [{"reply": "quick"}]]}
        ]"#,
    );
    let mut window = home.window();
    let parent = window.open_session(&home);
    window.prompt(parent, "go");
    let child = window.child();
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
        {"id": ids[0], "status": "working", "reply": null},
    ]});
    assert_eq!(printed, expected);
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

impl Home {
    /// `ahi wait` as the Session `from` runs it, left running.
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

    // Its `ahi wait` is killed.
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
    for why in ["no Child Session", "nobody", "ahi wait [<session>...]"] {
        assert!(said.contains(why), "no {why:?}: {said}");
    }
}

/// A Question of one single choice.
const WHICH: &str = r#"{"body": "Pick one.", "questions": [{"prompt": "Which?", "kind": "single", "options": ["a", "b"]}]}"#;

impl Home {
    /// `ahi ask` as the Session `from` runs it with `question` on its input, left running.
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
    let items = window.items(id).iter();
    items
        .filter_map(|item| match item {
            Item::Question { id, outcome, .. } => Some((*id, outcome.clone())),
            _ => None,
        })
        .collect()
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

/// What `ahi ask` came to, which is not to wait for ever.
fn over(mut asking: std::process::Child) -> std::process::Output {
    for _ in 0..1000 {
        if asking.try_wait().unwrap().is_some() {
            return asking.wait_with_output().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    asking.kill().unwrap();
    panic!("`ahi ask` still waits")
}

/// What an `ahi ask` that got no Answers said.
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
    // Its turn goes on after the cancel, as that of an Agent whose `ahi ask` has yet to return.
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
    assert!(refused(home.asking(&key, "not JSON")).contains("ahi ask"));
    assert!(refused(home.asking("nobody", WHICH)).contains("nobody"));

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
