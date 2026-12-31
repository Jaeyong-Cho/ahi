//! A Session with the fake Agent of `examples/fake_agent.rs`, run by the real connection, and what
//! its Conversation then holds.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hai::config::Agent;
use hai::connection::{self, Command, Connection, Event};
use hai::conversation::{Conversation, Item, Status};
use smol::channel::Receiver;

struct Session {
    connection: Connection,
    events: Receiver<Event>,
    conversation: Conversation,
    _dir: tempfile::TempDir,
}

/// The fake Agent that plays `scenario`.
fn fake(dir: &Path, scenario: &str) -> Agent {
    let file = dir.join("scenario.json");
    std::fs::write(&file, scenario).unwrap();
    // Cargo puts the examples in the profile's directory, at a depth above the test binary that
    // differs between its versions.
    let name = format!("examples/fake_agent{}", std::env::consts::EXE_SUFFIX);
    let program: PathBuf = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|directory| directory.join(&name))
        .find(|program| program.is_file())
        .expect("no fake Agent: `cargo test` builds it, and so does `cargo build --examples`");
    Agent {
        name: "Fake".into(),
        command: program.to_str().unwrap().into(),
        args: vec![file.to_str().unwrap().into()],
    }
}

impl Session {
    fn start(scenario: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let agent = fake(dir.path(), scenario);
        Self::of(agent, dir)
    }

    fn of(agent: Agent, dir: tempfile::TempDir) -> Self {
        let (connection, events) = connection::connect(&agent, dir.path());
        Self {
            connection,
            events,
            conversation: Conversation::default(),
            _dir: dir,
        }
    }

    /// Applies events until the Conversation is as `reached` says.
    fn until(&mut self, reached: impl Fn(&Conversation) -> bool) {
        while !reached(&self.conversation) {
            let event = smol::block_on(smol::future::or(
                async { self.events.recv().await.ok() },
                async {
                    smol::Timer::after(Duration::from_secs(20)).await;
                    None
                },
            ));
            let event = event
                .unwrap_or_else(|| panic!("no more events, at {:?}", self.conversation.items()));
            self.conversation.apply(event);
        }
    }

    fn prompt_and_finish(&mut self, text: &str) {
        let before = self.conversation.items().len();
        self.connection.prompt(text.into());
        self.until(|c| c.items().len() > before && c.status() == Status::Done);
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

#[test]
fn the_reply_streams_and_the_turn_ends() {
    let mut session = Session::start(r#"[{"reply": "Hel"}, {"wait": 200}, {"reply": "lo"}]"#);

    session.connection.prompt("hi".into());

    session.until(|c| c.items().len() == 2);
    assert_eq!(
        session.conversation.items(),
        [user("hi"), reply("Hel", false)]
    );
    assert_eq!(session.conversation.status(), Status::Working);

    session.until(|c| c.status() == Status::Done);
    assert_eq!(
        session.conversation.items(),
        [user("hi"), reply("Hello", true)]
    );
}

#[test]
fn text_after_a_tool_call_starts_a_new_paragraph() {
    let mut session = Session::start(
        r###"["tool", {"reply": "I will read it."}, "tool", "tool", {"reply": "## Result"}]"###,
    );

    session.prompt_and_finish("hi");

    assert_eq!(
        session.conversation.items(),
        [user("hi"), reply("I will read it.\n\n## Result", true)]
    );
}

#[test]
fn each_turn_has_its_own_reply() {
    let mut session = Session::start(r#"[{"reply": "yes"}]"#);

    session.prompt_and_finish("one");
    session.prompt_and_finish("two");

    assert_eq!(
        session.conversation.items(),
        [
            user("one"),
            reply("yes", true),
            user("two"),
            reply("yes", true)
        ]
    );
}

/// The error that ends the items, after a prompt to a Session that cannot answer it.
fn failure(session: &mut Session) -> String {
    session.prompt_and_finish("hi");
    match session.conversation.items().last() {
        Some(Item::Error(why)) => why.clone(),
        _ => panic!("no error, at {:?}", session.conversation.items()),
    }
}

#[test]
fn a_dying_agent_ends_the_reply_with_an_error() {
    for status in [1, 0] {
        let mut session = Session::start(&format!(
            r#"[{{"reply": "Hel"}}, {{"wait": 200}}, {{"exit": {status}}}]"#
        ));

        session.connection.prompt("hi".into());
        session.until(|c| matches!(c.items().last(), Some(Item::Error(_))));

        let items = session.conversation.items();
        assert_eq!(
            items[..2],
            [user("hi"), reply("Hel", true)],
            "exit {status}"
        );
        assert_eq!(items.len(), 3, "exit {status}: {items:?}");
        if status != 0 {
            let why = format!("exit status: {status}");
            assert!(
                matches!(&items[2], Item::Error(error) if error.contains(&why)),
                "{items:?}"
            );
        }
        assert_eq!(session.conversation.status(), Status::Done);

        // A later prompt is not left waiting.
        assert!(!failure(&mut session).is_empty(), "exit {status}");
    }
}

#[test]
fn a_command_that_does_not_exist_is_an_error() {
    let agent = Agent {
        name: "Missing".into(),
        command: "hai-no-such-agent".into(),
        args: Vec::new(),
    };
    let mut session = Session::of(agent, tempfile::tempdir().unwrap());

    assert!(failure(&mut session).contains("No such file"));
    assert_eq!(session.conversation.items().len(), 2);
}

#[test]
fn a_failed_turn_leaves_the_agent_running() {
    let mut session = Session::start(r#"[{"reply": "no"}, {"fail": "not logged in"}]"#);

    session.prompt_and_finish("one");
    session.prompt_and_finish("two");

    let error = Item::Error("not logged in".into());
    assert_eq!(
        session.conversation.items(),
        [
            user("one"),
            reply("no", true),
            error.clone(),
            user("two"),
            reply("no", true),
            error
        ]
    );
}

#[test]
fn the_session_runs_in_the_directory() {
    let mut session = Session::start(r#"["cwd"]"#);

    session.prompt_and_finish("where");

    let directory = session._dir.path().display().to_string();
    assert_eq!(session.conversation.items()[1], reply(&directory, true));
}

#[cfg(unix)]
mod process {
    use super::*;

    fn is_running(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// The process id of the Agent, in a Session whose Agent has replied with it.
    fn pid(session: &mut Session) -> String {
        session.connection.prompt("pid".into());
        session.until(|c| c.items().len() == 2);
        match &session.conversation.items()[1] {
            Item::Reply { text, .. } => text.clone(),
            item => panic!("{item:?}"),
        }
    }

    #[test]
    fn an_agent_that_cannot_start_says_why() {
        let agent = Agent {
            name: "Broken".into(),
            command: "sh".into(),
            args: vec!["-c".into(), "echo no such package >&2; exit 2".into()],
        };
        let mut session = Session::of(agent, tempfile::tempdir().unwrap());

        let why = failure(&mut session);

        assert!(why.contains("exit status: 2"), "{why}");
        assert!(why.contains("no such package"), "{why}");
    }

    #[test]
    fn an_agent_killed_between_turns_is_an_error() {
        let mut session = Session::start(r#"["pid"]"#);
        let pid = pid(&mut session);
        session.until(|c| c.status() == Status::Done);

        std::process::Command::new("kill")
            .args(["-9", &pid])
            .status()
            .unwrap();

        session.until(|c| matches!(c.items().last(), Some(Item::Error(_))));
    }

    #[test]
    fn dropping_the_connection_kills_the_agent() {
        let mut session = Session::start(r#"["pid", {"wait": 60000}]"#);
        let pid = pid(&mut session);

        drop(session.connection);

        // Reaping the killed process takes a moment.
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !is_running(&pid)
        });
        assert!(gone, "process {pid} is still running");
    }
}

#[test]
fn the_commands_of_the_agent_arrive_after_the_session_starts() {
    let mut session =
        Session::start(r#"[{"commands": [["review", "Review the diff"], ["compact", ""]]}]"#);

    session.until(|c| !c.commands().is_empty());

    assert_eq!(
        session.conversation.commands(),
        [
            Command {
                name: "review".into(),
                description: "Review the diff".into()
            },
            Command {
                name: "compact".into(),
                description: String::new()
            }
        ]
    );
    assert_eq!(session.conversation.items(), []);
}

/// A turn that only a cancel ends in time. The fake Agent says "cancelled" when it gets one.
const ENDLESS: &str = r#"[{"reply": "Hel"}, {"wait": 60000}, {"reply": "lo"}]"#;

#[test]
fn cancelling_ends_the_turn() {
    let mut session = Session::start(ENDLESS);
    session.connection.prompt("hi".into());
    session.until(|c| c.items().len() == 2);

    session.connection.cancel();
    session.until(|c| c.status() == Status::Done);

    assert_eq!(
        session.conversation.items(),
        [user("hi"), reply("Helcancelled", true)]
    );
}

#[test]
fn cancelling_while_the_agent_is_starting_ends_the_turn() {
    let mut session = Session::start(ENDLESS);

    session.connection.prompt("hi".into());
    session.connection.cancel();
    session.until(|c| c.items().len() > 1 && c.status() == Status::Done);
}

#[test]
fn a_cancel_between_turns_leaves_the_next_turn_alone() {
    let mut session = Session::start(r#"[{"wait": 200}, {"reply": "yes"}]"#);
    session.prompt_and_finish("one");

    session.connection.cancel();
    session.prompt_and_finish("two");

    assert_eq!(session.conversation.items()[3], reply("yes", true));
}
