//! A Session with the fake Agent of `examples/fake_agent.rs`, run by the real connection, and what
//! its Conversation then holds.

mod common;

use std::time::Duration;

use ahi::config::{Agent, Config, Hint};
use ahi::connection::{self, Command, Connection, Event, PermissionRequest};
use ahi::conversation::{
    ChoiceKind, Conversation, Item, Outcome, Permission, Status, ToolCall, ToolCallUpdate,
    ToolContent, ToolKind, ToolStatus, TurnEnd, thought_line,
};
use ahi::guidance::{Guidance, Need};
use common::fake;
use smol::channel::Receiver;

struct Session {
    connection: Connection,
    events: Receiver<Event>,
    conversation: Conversation,
    _dir: tempfile::TempDir,
}

impl Session {
    fn start(scenario: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let agent = fake(dir.path(), scenario);
        Self::of(agent, dir)
    }

    fn of(agent: Agent, dir: tempfile::TempDir) -> Self {
        let (connection, events) =
            connection::connect(&agent, dir.path(), "7", Vec::new(), Default::default());
        Self {
            connection,
            events,
            conversation: Conversation::default(),
            _dir: dir,
        }
    }

    /// As [`Self::of`], with the session the Agent knows as `earlier`.
    fn resumed(agent: Agent, dir: tempfile::TempDir) -> Self {
        let (connection, events) =
            connection::resume(&agent, dir.path(), "7", "earlier", Vec::new(), None);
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

    /// As the Server does: the prompt is recorded before anything that comes of it.
    fn prompt(&mut self, text: &str) {
        self.conversation.apply(Event::Prompted(text.into()));
        self.connection.prompt(text.into());
    }

    fn prompt_and_finish(&mut self, text: &str) {
        let before = self.conversation.items().len();
        self.prompt(text);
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
fn the_line_of_a_thought_is_its_first_line_and_of_a_running_one_its_last() {
    let text = "\n\n**Reading** the `config`\n\nThen the [store](store.rs).\n\n```\n";

    assert_eq!(thought_line(text, true), "Reading the config");
    assert_eq!(thought_line(text, false), "Then the store.");
    assert_eq!(thought_line("## Plan", true), "Plan");
    assert_eq!(thought_line("- first\n- second", false), "second");
    for marks in ["```\n", "---", "> \n\n```"] {
        assert_eq!(thought_line(marks, true), "Thought", "{marks:?}");
        assert_eq!(thought_line(marks, false), "Thought", "{marks:?}");
    }
}

#[test]
fn a_conversation_whose_history_is_loading_is_not_new() {
    let mut conversation = Conversation::default();
    assert!(conversation.is_new());

    conversation.apply(Event::Loading);

    assert!(!conversation.is_new());
}

#[test]
fn the_reply_streams_and_the_turn_ends() {
    let mut session = Session::start(r#"[{"reply": "Hel"}, {"wait": 200}, {"reply": "lo"}]"#);

    session.prompt("hi");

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

fn thought(text: &str, ended: bool) -> Item {
    Item::Thought {
        text: text.into(),
        ended,
    }
}

#[test]
fn thought_chunks_make_one_thought_until_something_else_comes() {
    let mut session = Session::start(
        r#"[{"thought": "\n\n"}, {"thought": "Look"}, {"thought": "ing"}, {"thought": "\n\n"},
            {"reply": "a"}, {"thought": "b"}, {"tool": {"toolCallId": "1", "title": "t"}},
            {"thought": "c"}, {"wait": 200}, {"thought": "d"}]"#,
    );

    session.prompt("hi");

    session.until(|c| c.items().last() == Some(&thought("c", false)));
    session.until(|c| c.status() == Status::Done);
    let items = session.conversation.items();
    assert_eq!(
        items[..4],
        [
            user("hi"),
            thought("Looking\n\n", true),
            reply("a", true),
            thought("b", true),
        ]
    );
    assert!(matches!(items[4], Item::ToolCall(_)));
    assert_eq!(items[5..], [thought("cd", true)]);
}

#[test]
fn a_thought_is_no_reply_and_a_closed_conversation_ends_it() {
    let mut conversation = Conversation::default();
    conversation.apply(Event::Prompted("hi".into()));
    conversation.apply(Event::ReplyChunk("yes".into()));
    conversation.apply(Event::ThoughtChunk("```mockup\nnot json\n```".into()));

    assert_eq!(conversation.latest_reply().as_deref(), Some("yes"));
    assert_eq!(conversation.correction_due(), None);

    conversation.close();

    assert_eq!(
        conversation.items()[2],
        thought("```mockup\nnot json\n```", true)
    );
}

#[test]
fn a_replayed_correction_is_known_by_the_marker_of_this_ahi_and_of_an_earlier_one() {
    for sent in [
        "[ahi block correction]\nfix",
        "[ahi mockup correction]\nfix",
    ] {
        let mut conversation = Conversation::default();
        conversation.apply(Event::Recalled(sent.into()));

        assert_eq!(conversation.items(), [Item::Correction(sent.into())]);
    }
}

#[test]
fn a_reply_that_only_thoughts_cut_is_one() {
    let mut conversation = Conversation::default();
    for event in [
        Event::Prompted("hi".into()),
        Event::ReplyChunk("before".into()),
        Event::ToolCalled(call("1", "t", ToolKind::Read, ToolStatus::Completed)),
        Event::ReplyChunk("first".into()),
        Event::ThoughtChunk("hm".into()),
        Event::ReplyChunk("second".into()),
        Event::ThoughtChunk("done".into()),
    ] {
        conversation.apply(event);
    }

    assert_eq!(
        conversation.latest_reply().as_deref(),
        Some("first\n\nsecond")
    );
}

fn call(id: &str, title: &str, kind: ToolKind, status: ToolStatus) -> ToolCall {
    ToolCall {
        id: id.into(),
        title: title.into(),
        kind,
        status,
        content: Vec::new(),
    }
}

#[test]
fn a_tool_call_splits_the_reply_and_is_updated_by_its_id() {
    let mut session = Session::start(
        r###"[
            {"reply": "I will read it."},
            {"tool": {"toolCallId": "1", "title": "Read", "kind": "read"}},
            {"tool": {"toolCallId": "2", "title": "ls", "kind": "execute", "status": "in_progress"}},
            {"tool_update": {"toolCallId": "1", "title": "Read a.rs", "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "fn a() {}"}}]}},
            {"reply": "## Result"}
        ]"###,
    );

    session.prompt_and_finish("hi");

    let mut read = call("1", "Read a.rs", ToolKind::Read, ToolStatus::Completed);
    read.content = vec![ToolContent::Text("fn a() {}".into())];
    assert_eq!(
        session.conversation.items(),
        [
            user("hi"),
            reply("I will read it.", true),
            Item::ToolCall(read),
            Item::ToolCall(call("2", "ls", ToolKind::Execute, ToolStatus::InProgress)),
            reply("## Result", true),
        ]
    );
}

#[test]
fn an_update_in_the_middle_of_a_reply_does_not_split_it() {
    let mut session = Session::start(
        r#"[
            {"tool": {"toolCallId": "1", "title": "ls"}},
            {"reply": "Hel"},
            {"tool_update": {"toolCallId": "1", "status": "completed"}},
            {"reply": "lo"}
        ]"#,
    );

    session.prompt_and_finish("hi");

    assert_eq!(session.conversation.items().len(), 3);
    assert_eq!(session.conversation.items()[2], reply("Hello", true));
}

#[test]
fn a_turn_is_working_after_a_tool_call_until_it_ends() {
    let mut session =
        Session::start(r#"[{"tool": {"toolCallId": "1", "title": "ls"}}, {"wait": 200}]"#);

    session.prompt("hi");

    session.until(|c| c.items().len() == 2);
    assert_eq!(session.conversation.status(), Status::Working);
    session.until(|c| c.status() == Status::Done);
    assert_eq!(session.conversation.items().len(), 2);
}

#[test]
fn diffs_failures_and_terminals_start_expanded_and_the_rest_as_one_line() {
    let mut session = Session::start(
        r#"[
            {"tool": {"toolCallId": "diff", "title": "Edit a.rs", "kind": "edit", "content": [
                {"type": "diff", "path": "/a.rs", "oldText": "a\n", "newText": "b\n"}]}},
            {"tool": {"toolCallId": "failed", "title": "cargo test", "kind": "execute"}},
            {"tool_update": {"toolCallId": "failed", "status": "failed"}},
            {"tool": {"toolCallId": "terminal", "title": "top", "kind": "execute", "content": [
                {"type": "terminal", "terminalId": "t1"}]}},
            {"tool": {"toolCallId": "read", "title": "Read", "kind": "read", "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "x"}}]}},
            {"tool": {"toolCallId": "passed", "title": "ls", "kind": "execute", "status": "completed"}}
        ]"#,
    );

    session.prompt_and_finish("hi");

    let expanded: Vec<(&str, bool)> = session
        .conversation
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::ToolCall(call) => Some((call.id.as_str(), call.expands_by_default())),
            _ => None,
        })
        .collect();
    assert_eq!(
        expanded,
        [
            ("diff", true),
            ("failed", true),
            ("terminal", true),
            ("read", false),
            ("passed", false),
        ]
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

/// The last error, after a prompt to a Session that cannot answer it.
fn failure(session: &mut Session) -> String {
    session.prompt_and_finish("hi");
    let items = session.conversation.items();
    let error = items.iter().rev().find_map(|item| match item {
        Item::Error(why) => Some(why.clone()),
        _ => None,
    });
    error.unwrap_or_else(|| panic!("no error, at {items:?}"))
}

#[test]
fn a_dying_agent_ends_the_reply_with_an_error() {
    for status in [1, 0] {
        let mut session = Session::start(&format!(
            r#"[{{"reply": "Hel"}}, {{"wait": 200}}, {{"exit": {status}}}]"#
        ));

        session.prompt("hi");
        session.until(|c| matches!(c.items().last(), Some(Item::Error(_))));

        let items = session.conversation.items();
        assert_eq!(
            items[..2],
            [user("hi"), reply("Hel", true)],
            "exit {status}"
        );
        assert_eq!(items.len(), 3, "exit {status}: {items:?}");
        if status != 0 {
            // What Rust calls an exit status differs between platforms.
            let kind = if cfg!(windows) { "code" } else { "status" };
            let why = format!("exit {kind}: {status}");
            assert!(
                matches!(&items[2], Item::Error(error) if error.contains(&why)),
                "{items:?}"
            );
        }
        assert_eq!(session.conversation.status(), Status::Done);

        // It cannot load its session, so a later prompt fails too, and is not left waiting.
        assert!(!failure(&mut session).is_empty(), "exit {status}");
    }
}

#[test]
fn a_command_that_does_not_exist_is_an_error() {
    let agent = Agent {
        name: "Missing".into(),
        command: "ahi-no-such-agent".into(),
        args: Vec::new(),
        setup: None,
        login: None,
        icon: Default::default(),
    };
    let mut session = Session::of(agent, tempfile::tempdir().unwrap());
    // Long enough that the Agent has failed before the prompt, as on a slow machine.
    std::thread::sleep(Duration::from_millis(500));

    // In the words of the system, which differ between platforms.
    let why = std::process::Command::new("ahi-no-such-agent")
        .spawn()
        .unwrap_err()
        .to_string();
    assert!(failure(&mut session).contains(&why));
    session.until(|c| c.items().len() == 3);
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

#[test]
fn the_session_gets_the_mcp_server_of_ahi() {
    let mut session = Session::start(r#"["mcp_servers"]"#);

    session.prompt_and_finish("hi");

    let Item::Reply { text, .. } = &session.conversation.items()[1] else {
        panic!("no reply: {:?}", session.conversation.items());
    };
    let servers: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(servers[0]["name"], "ahi");
    // `ahi-cli` beside the program that runs the Server, which need not be `ahi-cli` itself: on
    // Windows it is the window. Here it is this test.
    let cli = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("ahi-cli{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(servers[0]["command"], cli.to_str().unwrap());
    assert_eq!(servers[0]["args"], serde_json::json!(["mcp"]));
    assert_eq!(
        servers[0]["env"],
        serde_json::json!([{"name": "AHI_SESSION", "value": "7"}])
    );
}

/// What the user is told to do, after the items of a Session.
fn guidance(session: &Session) -> &Guidance {
    let items = session.conversation.items();
    match items.last() {
        Some(Item::Guidance(guidance)) => guidance,
        _ => panic!("no guidance, at {items:?}"),
    }
}

#[test]
fn an_agent_that_asks_for_a_login_says_how_to_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent {
        login: Some(Hint::Same("run `fake login`".into())),
        ..fake(dir.path(), r#"["auth_required"]"#)
    };
    let mut session = Session::of(agent, dir);

    for turn in 1..=2 {
        session.prompt_and_finish("hi");
        // The guidance follows its error.
        session.until(|c| c.items().len() == 3 * turn);
        assert_eq!(guidance(&session).need, Need::Login);
        assert_eq!(guidance(&session).text(), "run `fake login`");
    }
    assert_eq!(session.conversation.status(), Status::Done);
}

#[test]
fn an_agent_that_does_not_start_says_how_to_set_it_up() {
    let agent = Agent {
        name: "Missing".into(),
        command: "ahi-no-such-agent".into(),
        args: Vec::new(),
        setup: Some(Hint::Same("install it".into())),
        login: None,
        icon: Default::default(),
    };
    let mut session = Session::of(agent, tempfile::tempdir().unwrap());

    // Without a prompt: the app starts its Agent when it opens.
    session.until(|c| c.items().len() == 2);
    assert_eq!(guidance(&session).need, Need::Setup);
    assert_eq!(guidance(&session).text(), "install it");
}

#[test]
fn an_agent_without_hints_is_guided_by_its_name_and_command() {
    let agent = Agent {
        name: "Missing".into(),
        command: "ahi-no-such-agent".into(),
        args: Vec::new(),
        setup: None,
        login: None,
        icon: Default::default(),
    };
    let text = |need| {
        Guidance {
            need,
            agent: agent.clone(),
        }
        .text()
    };

    assert!(text(Need::Setup).contains("`ahi-no-such-agent`"));
    assert!(text(Need::Setup).contains("config.toml"));
    assert!(text(Need::Login).contains("Missing"));
}

#[test]
fn an_agent_needs_only_an_entry_in_config_toml() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake(dir.path(), r#"[{"reply": "I am another Agent."}]"#);
    let file = dir.path().join("config.toml");
    let entry = format!(
        "[[agents]]\nname = \"Other\"\ncommand = '{}'\nargs = ['{}']\n",
        fake.command, fake.args[0]
    );
    std::fs::write(&file, entry).unwrap();
    let agent = Config::load(&file).agents.remove(0);
    let mut session = Session::of(agent, dir);

    session.prompt_and_finish("hi");

    assert_eq!(
        session.conversation.items()[1],
        reply("I am another Agent.", true)
    );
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
        session.prompt("pid");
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
            setup: None,
            login: None,
            icon: Default::default(),
        };
        let mut session = Session::of(agent, tempfile::tempdir().unwrap());

        let why = failure(&mut session);

        assert!(why.contains("exit status: 2"), "{why}");
        assert!(why.contains("no such package"), "{why}");
        session.until(|c| matches!(c.items().last(), Some(Item::Guidance(_))));
        assert_eq!(guidance(&session).need, Need::Setup);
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
    session.prompt("hi");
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

    session.prompt("hi");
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

/// A turn that asks to run `rm a` and replies with the answer.
const ASKING: &str = r#"[
    {"tool": {"toolCallId": "1", "title": "rm a", "kind": "execute"}},
    {"permission": {"toolCall": {"toolCallId": "1"}, "options": [
        {"optionId": "once", "name": "Allow", "kind": "allow_once"},
        {"optionId": "always", "name": "Always Allow", "kind": "allow_always"},
        {"optionId": "no", "name": "Reject", "kind": "reject_once"}
    ]}}
]"#;

fn request(conversation: &Conversation) -> Option<&Permission> {
    conversation.items().iter().find_map(|item| match item {
        Item::Permission(permission) => Some(permission),
        _ => None,
    })
}

#[test]
fn each_choice_of_a_permission_request_reaches_the_agent() {
    for (kind, id) in [
        (ChoiceKind::AllowOnce, "once"),
        (ChoiceKind::AllowAlways, "always"),
        (ChoiceKind::RejectOnce, "no"),
    ] {
        let mut session = Session::start(ASKING);
        session.prompt("go");
        session.until(|c| c.status() == Status::NeedsYou);
        let permission = request(&session.conversation).unwrap();
        // The request names a call it says nothing else about.
        assert_eq!(permission.title, "rm a");
        let choice = permission.choice(kind).unwrap().id.clone();

        session.connection.answer(permission.id, choice);
        session.until(|c| c.status() == Status::Done);

        assert_eq!(
            request(&session.conversation).unwrap().outcome,
            Some(Outcome::Chosen(id.into()))
        );
        assert_eq!(session.conversation.items().last(), Some(&reply(id, true)));
    }
}

#[test]
fn cancelling_the_turn_closes_the_permission_request() {
    let mut session = Session::start(ASKING);
    session.prompt("go");
    session.until(|c| c.status() == Status::NeedsYou);

    session.connection.cancel();
    session.until(|c| c.status() == Status::Done);

    let permission = request(&session.conversation).unwrap();
    assert_eq!(permission.outcome, Some(Outcome::Cancelled));
    assert_eq!(
        session.conversation.items().last(),
        Some(&reply("denied by cancel", true))
    );
    assert_eq!(statuses(&session.conversation), [ToolStatus::Stopped]);
}

#[test]
fn a_permission_request_asked_after_a_cancel_is_answered_without_the_user() {
    let scenario = format!(r#"["await_cancel", {}"#, &ASKING[1..]);
    let mut session = Session::start(&scenario);
    session.prompt("go");
    session.connection.cancel();

    session.until(|c| c.items().len() > 1 && c.status() == Status::Done);

    // The user was never asked.
    assert_eq!(request(&session.conversation), None);
    assert_eq!(
        session.conversation.items().last(),
        Some(&reply("denied by cancel", true))
    );
}

fn statuses(conversation: &Conversation) -> Vec<ToolStatus> {
    conversation
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::ToolCall(call) => Some(call.status),
            _ => None,
        })
        .collect()
}

#[test]
fn a_failed_turn_leaves_no_tool_call_running() {
    let mut session = Session::start(
        r#"[
            {"tool": {"toolCallId": "1", "title": "ls", "status": "in_progress"}},
            {"tool": {"toolCallId": "2", "title": "pwd", "status": "completed"}},
            {"fail": "overloaded"}
        ]"#,
    );

    session.prompt_and_finish("hi");

    assert_eq!(
        statuses(&session.conversation),
        [ToolStatus::Stopped, ToolStatus::Completed]
    );
}

/// The content that the card of a request shows for a tool call with `content`, when the request
/// itself says nothing but which call.
fn card_content(content: ToolContent) -> Vec<ToolContent> {
    let mut call = call("1", "Plan", ToolKind::Other, ToolStatus::Pending);
    call.content = vec![content];
    let mut conversation = Conversation::default();
    conversation.apply(Event::ToolCalled(call));
    conversation.apply(Event::PermissionRequested(PermissionRequest {
        id: 1,
        tool_call: ToolCallUpdate {
            id: "1".into(),
            title: None,
            kind: None,
            status: None,
            content: None,
        },
        choices: Vec::new(),
    }));
    request(&conversation).unwrap().content.clone()
}

#[test]
fn a_card_shows_what_the_tool_call_keeps_folded_and_not_what_it_has_open() {
    let diff = ToolContent::Diff {
        path: "a.rs".into(),
        old: None,
        new: "fn a() {}".into(),
    };
    assert_eq!(card_content(diff), []);

    let plan = ToolContent::Text("1. Read".into());
    assert_eq!(card_content(plan.clone()), [plan]);
}

#[test]
fn a_restored_request_is_closed_and_a_later_one_of_the_same_id_leaves_it_so() {
    let asked = || {
        Event::PermissionRequested(PermissionRequest {
            id: 1,
            tool_call: ToolCallUpdate {
                id: "1".into(),
                title: Some("rm a".into()),
                kind: None,
                status: None,
                content: None,
            },
            choices: Vec::new(),
        })
    };
    let mut before = Conversation::default();
    before.apply(asked());
    let mut conversation = Conversation::restored(before.items().to_vec());
    assert_eq!(conversation.pending_permission(), None);

    conversation.apply(asked());
    conversation.apply(Event::PermissionClosed {
        id: 1,
        outcome: Outcome::Chosen("once".into()),
    });

    let outcomes: Vec<_> = conversation
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::Permission(permission) => permission.outcome.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(
        outcomes,
        [Outcome::Cancelled, Outcome::Chosen("once".into())]
    );
}

/// The commands of `codex-acp`: its own, then its skills as `$name`.
const CODEX_COMMANDS: &str = r#"{"commands": [["review", "Review changes"],
    ["$commit", "Commit"], ["$review", "My review"]]}"#;

fn command(name: &str, description: &str) -> Command {
    Command {
        name: name.into(),
        description: description.into(),
    }
}

#[test]
fn a_skill_is_listed_and_run_by_its_name_without_the_dollar() {
    let mut session = Session::start(&format!(r#"[{CODEX_COMMANDS}, "prompt"]"#));
    session.until(|c| !c.commands().is_empty());

    assert_eq!(
        session.conversation.commands(),
        [
            command("review", "Review changes"),
            command("commit", "Commit"),
            command("$review", "My review"),
        ]
    );

    for (typed, received) in [
        ("/commit a note", "$commit a note"),
        ("/commit\na note", "$commit\na note"),
        ("/commit", "$commit"),
        ("/review", "/review"),
        ("/$review", "$review"),
        ("/commits", "/commits"),
        ("run /commit", "run /commit"),
    ] {
        session.prompt_and_finish(typed);
        let items = session.conversation.items();
        assert_eq!(
            items[items.len() - 2..],
            [user(typed), reply(received, true)]
        );
    }
}

#[test]
fn a_first_prompt_sent_before_the_commands_still_runs_its_skill() {
    let scenario = format!(r#"[{CODEX_COMMANDS}, {{"commands_after": 300}}, "prompt"]"#);
    let mut session = Session::start(&scenario);

    session.prompt_and_finish("/commit");

    assert_eq!(
        session.conversation.items(),
        [user("/commit"), reply("$commit", true)]
    );
}

#[test]
fn a_first_prompt_from_another_session_sent_before_the_commands_still_runs_its_skill() {
    let scenario = format!(r#"[{CODEX_COMMANDS}, {{"commands_after": 300}}, "prompt"]"#);
    let mut session = Session::start(&scenario);

    session.prompt_and_finish(r#"<ahi from="7 one">/commit</ahi>"#);

    assert_eq!(
        session.conversation.items(),
        [
            user(r#"<ahi from="7 one">/commit</ahi>"#),
            reply(r#"<ahi from="7 one">$commit</ahi>"#, true),
        ]
    );
}

#[test]
fn a_resumed_session_runs_a_skill_of_its_first_prompt() {
    for delay in [0, 300] {
        let dir = tempfile::tempdir().unwrap();
        let scenario = format!(
            r#"[{CODEX_COMMANDS}, {{"commands_after": {delay}}}, {{"load_session": []}}, "prompt"]"#
        );
        let agent = fake(dir.path(), &scenario);
        let mut session = Session::resumed(agent, dir);

        session.prompt_and_finish("/commit");

        assert_eq!(
            session.conversation.items(),
            [user("/commit"), reply("$commit", true)],
            "after {delay} ms"
        );
    }
}

#[test]
fn a_slash_prompt_goes_as_typed_when_the_agent_lists_no_commands() {
    let mut session = Session::start(r#"["prompt"]"#);

    session.prompt_and_finish("/commit");

    assert_eq!(
        session.conversation.items(),
        [user("/commit"), reply("/commit", true)]
    );
}

/// What the Agent of this name replies to `step` about its session, new or resumed.
fn given(named: &str, step: &str, resumed: bool) -> serde_json::Value {
    given_in(tempfile::tempdir().unwrap(), named, step, resumed)
}

/// As [`given`], in this directory.
fn given_in(dir: tempfile::TempDir, named: &str, step: &str, resumed: bool) -> serde_json::Value {
    let scenario = format!(r#"[{{"named": "{named}"}}, {{"load_session": []}}, "{step}"]"#);
    let agent = fake(dir.path(), &scenario);
    let mut session = if resumed {
        Session::resumed(agent, dir)
    } else {
        Session::of(agent, dir)
    };
    session.prompt_and_finish("hi");
    let Item::Reply { text, .. } = &session.conversation.items()[1] else {
        panic!("no reply: {:?}", session.conversation.items());
    };
    serde_json::from_str(text).unwrap()
}

#[test]
fn codex_gets_the_instructions_of_the_mcp_server_as_its_system_prompt() {
    for resumed in [false, true] {
        let prompt = given("@agentclientprotocol/codex-acp", "system_prompt", resumed);

        assert_eq!(prompt["mode"], "append", "resumed: {resumed}");
        let text = prompt["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.contains("```mermaid"), "resumed {resumed}: {prompt}");
    }
}

#[test]
fn an_agent_that_reads_the_mcp_server_gets_no_system_prompt() {
    for resumed in [false, true] {
        let named = "@agentclientprotocol/claude-agent-acp";
        let prompt = given(named, "system_prompt", resumed);

        assert_eq!(prompt, serde_json::Value::Null, "resumed: {resumed}");
    }
}

#[test]
fn claude_code_gets_ahi_start_in_place_of_its_subagent_tools_where_it_can_run_it() {
    // Without a Unix socket it cannot, so it keeps them, and is only asked for summaries.
    let summaries = serde_json::json!({"thinking-display": "summarized"});
    let meta = if cfg!(unix) {
        let messages = [
            "background_tasks_changed",
            "task_notification",
            "session_state_changed",
        ]
        .map(|subtype| serde_json::json!({"type": "system", "subtype": subtype}));
        serde_json::json!({"claudeCode": {"options": {
            "disallowedTools": ["Agent", "Workflow"],
            "extraArgs": summaries,
            "settings": {"autoMode": {"allow": ["$defaults",
                "Running `ahi-cli start` to hand a task to a Child Session is allowed. The user runs \
                 this Session in ahi, which shows them every Child Session, to read and type into."
            ]}},
        }, "emitRawSDKMessages": messages}})
    } else {
        serde_json::json!({"claudeCode": {"options": {"extraArgs": summaries}}})
    };
    for resumed in [false, true] {
        let received = given("@agentclientprotocol/claude-agent-acp", "meta", resumed);

        assert_eq!(received, meta, "resumed: {resumed}");
    }
}

#[test]
fn claude_code_shows_its_thinking_as_the_user_has_said() {
    let asked = |file: &str, settings: &str| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".claude")).unwrap();
        std::fs::write(dir.path().join(".claude").join(file), settings).unwrap();
        let named = "@agentclientprotocol/claude-agent-acp";
        let meta = given_in(dir, named, "meta", false);
        meta["claudeCode"]["options"]["extraArgs"].clone()
    };
    let summaries = serde_json::json!({"thinking-display": "summarized"});

    for file in ["settings.json", "settings.local.json"] {
        for set in ["true", "false"] {
            let settings = format!(r#"{{"showThinkingSummaries": {set}}}"#);
            assert_eq!(
                asked(file, &settings),
                serde_json::Value::Null,
                "{file} {set}"
            );
        }
    }
    let variable = r#"{"env": {"CLAUDE_CODE_THINKING_DISPLAY": "omitted"}}"#;
    for file in ["settings.json", "settings.local.json"] {
        assert_eq!(asked(file, variable), serde_json::Value::Null, "{file} env");
    }
    assert_eq!(
        asked("settings.json", r#"{"env": {"OTHER": "1"}}"#),
        summaries
    );
    assert_eq!(asked("settings.json", r#"{"model": "opus"}"#), summaries);
    assert_eq!(asked("settings.json", "no JSON"), summaries);
}

#[test]
fn another_agent_is_not_told_which_tools_to_leave_out() {
    for resumed in [false, true] {
        let received = given("@agentclientprotocol/codex-acp", "meta", resumed);

        assert_eq!(received, serde_json::Value::Null, "resumed: {resumed}");
    }
}

/// Whether the Agent of this name has background work once the turn of `steps` is over.
fn background_after(named: &str, steps: &str) -> bool {
    let mut session = Session::start(&format!(r#"[{{"named": "{named}"}}, {steps}]"#));
    session.prompt_and_finish("hi");
    session.conversation.background_work()
}

const CODEX: &str = "@agentclientprotocol/codex-acp";

/// A command of `codex-acp`, as its tool call has it.
fn command_call(kind: &str, status: &str) -> String {
    format!(
        r#"{{"tool": {{"toolCallId": "1", "title": "x", "kind": "{kind}", "status": "{status}"}}}}"#
    )
}

#[test]
fn only_a_command_that_codex_leaves_in_progress_is_background_work() {
    let running = command_call("execute", "in_progress");
    assert!(background_after(CODEX, &running));
    assert!(!background_after("other", &running));
    // `codex-acp` gives a command that only reads or searches, such as `tail -f`, those kinds.
    assert!(background_after(
        CODEX,
        &command_call("read", "in_progress")
    ));
    assert!(background_after(
        CODEX,
        &command_call("search", "in_progress")
    ));
    assert!(!background_after(
        CODEX,
        &command_call("edit", "in_progress")
    ));
    // As a command of a cancelled turn, which fails before its turn ends.
    let failed = r#"{"tool_update": {"toolCallId": "1", "status": "failed"}}"#;
    assert!(!background_after(CODEX, &format!("{running}, {failed}")));
}

#[test]
fn a_task_of_claude_code_that_is_stopped_in_its_turn_leaves_no_background_work() {
    let sdk = |message: &str| format!(r#"{{"sdk": {{"type": "system", {message}}}}}"#);
    let steps = [
        sdk(r#""subtype": "background_tasks_changed", "tasks": [{"task_id": "a"}]"#),
        sdk(r#""subtype": "task_notification", "status": "stopped""#),
        sdk(r#""subtype": "background_tasks_changed", "tasks": []"#),
        r#"{"reply": "killed"}, "end_turn""#.to_owned(),
        sdk(r#""subtype": "session_state_changed", "state": "idle""#),
        r#"{"reply": "over"}"#.to_owned(),
    ]
    .join(",");
    let mut session = Session::start(&format!(
        r#"[{{"named": "@agentclientprotocol/claude-agent-acp"}}, {steps}]"#
    ));

    session.prompt("hi");
    // The end of the turn may or may not split what follows it from what came before.
    session.until(|c| c.latest_reply().is_some_and(|text| text.ends_with("over")));

    assert!(!session.conversation.background_work());
}

#[test]
fn changing_model_refreshes_dependent_choices_before_the_next_prompt() {
    let mut s = Session::start(r#"["status","model"]"#);
    s.until(|c| !c.settings.is_empty());
    assert_eq!(s.conversation.settings.len(), 1);
    s.connection.apply(0, vec![("model".into(), "b".into())]);
    s.prompt_and_finish("hi");
    assert!(s.conversation.items().contains(&reply("b", true)));
    let settings = &s.conversation.settings;
    assert_eq!(settings[1].current, "Medium");
    let efforts = settings.iter().filter(|o| o.effort).map(|o| &o.id);
    assert_eq!(efforts.collect::<Vec<_>>(), ["effort"]);
    assert!(settings.iter().any(|o| o.id == "context_window_size"
        && o.current == "32K"
        && o.choices.iter().any(|(v, _)| v == "64K")));
    s.connection
        .apply(0, vec![("effort".into(), "High".into())]);
    s.until(|c| c.setting_error.is_some());
    assert_eq!(s.conversation.settings[1].current, "Medium");
}

#[test]
fn defaults_are_checked_against_choices_told_by_an_update_during_replay() {
    let dir = tempfile::tempdir().unwrap();
    let agent = fake(
        dir.path(),
        r#"["status","load_options_by_update",{"load_session":[]},"model"]"#,
    );
    let defaults = vec![("model".into(), "b".into())];
    let (connection, events) =
        connection::resume(&agent, dir.path(), "7", "earlier", defaults, None);
    let mut s = Session {
        connection,
        events,
        conversation: Conversation::default(),
        _dir: dir,
    };

    s.prompt_and_finish("hi");

    assert!(s.conversation.items().contains(&reply("b", true)));
    assert_eq!(s.conversation.settings[0].current, "b");
    assert_eq!(s.conversation.default_failures, Vec::<String>::new());
}

#[test]
fn model_selection_and_usage_belong_to_one_session() {
    let mut s = Session::start(r#"["status",{"reply":"ok"}]"#);
    s.until(|c| !c.settings.is_empty());
    assert_eq!(s.conversation.settings[0].current, "a");
    s.connection.apply(0, vec![("model".into(), "b".into())]);
    s.until(|c| c.settings[0].current == "b");
    for _ in 0..2 {
        s.prompt_and_finish("hi");
    }
    assert_eq!(s.conversation.context, Some(42.));
    assert_eq!(s.conversation.tokens.unwrap().total, 200);
    assert_eq!(s.conversation.quota[0].percent, Some(61.));
    assert_eq!(s.conversation.cost.as_deref(), Some("0.03 USD"));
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

fn credits_meter(s: &Session) -> (&str, Option<f64>, Option<&str>) {
    let [meter] = &s.conversation.quota[..] else {
        panic!("{:?}", s.conversation.quota);
    };
    (&meter.name, meter.percent, meter.reset.as_deref())
}

#[test]
fn kiro_tells_context_and_session_credit_apart_and_both_stay() {
    let turn = [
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
    let mut s = Session::start(&format!(r#"["kiro", {}]"#, turn.join(",")));

    s.prompt_and_finish("hi");
    assert_eq!(s.conversation.context, Some(0.48));
    assert_eq!(s.conversation.cost.as_deref(), Some("0.03 credits"));

    // The total of the session, which takes the place of the one before it.
    s.prompt_and_finish("more");
    assert_eq!(s.conversation.cost.as_deref(), Some("1.25 credits"));

    // What lacks its value changes nothing.
    s.prompt_and_finish("less");
    assert_eq!(s.conversation.context, Some(0.48));
    assert!(s.conversation.cost.is_some());
}

#[test]
fn a_small_credit_of_kiro_does_not_read_as_none() {
    let mut s = Session::start(&format!(r#"["kiro", {}]"#, kiro_credits(0.0004)));

    s.prompt_and_finish("hi");

    assert_eq!(s.conversation.cost.as_deref(), Some("<0.01 credits"));
    assert_eq!(s.conversation.context, None);
}

#[test]
fn a_loaded_session_of_kiro_has_the_usage_it_replays() {
    let dir = tempfile::tempdir().unwrap();
    let history = [kiro_context(0.5946), kiro_credits(0.02961137247097844)].join(",");
    let scenario = format!(r#"["kiro", {{"load_session": [{history}]}}]"#);
    let mut s = Session::resumed(fake(dir.path(), &scenario), dir);

    s.until(|c| c.cost.is_some() && c.context.is_some());

    assert_eq!(s.conversation.context, Some(0.5946));
    assert_eq!(s.conversation.cost.as_deref(), Some("0.03 credits"));
}

#[test]
fn the_account_of_kiro_is_asked_once_ready_and_after_each_turn() {
    let answers = [kiro_account(0.69), kiro_account(20.)].join(",");
    let scenario = format!(r#"["kiro", {{"account_usage": [{answers}]}}]"#);
    let mut s = Session::start(&scenario);

    s.until(|c| !c.quota.is_empty());
    assert_eq!(
        credits_meter(&s),
        ("Credits", Some(1.38), Some("2027-02-01T00:00:00Z"))
    );

    s.prompt_and_finish("hi");
    s.until(|c| c.quota[0].percent == Some(40.));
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
    let mut s = Session::start(&scenario);
    s.until(|c| !c.quota.is_empty());

    for _ in 0..4 {
        s.prompt_and_finish("hi");
        assert_eq!(credits_meter(&s).1, Some(20.));
    }
    s.prompt_and_finish("hi");
    s.until(|c| {
        c.quota
            .first()
            .is_some_and(|meter| meter.percent == Some(60.))
    });
}

#[test]
fn a_session_of_kiro_goes_on_when_it_cannot_tell_its_account() {
    let mut s = Session::start(r#"["kiro", {"reply": "ok"}]"#);

    s.prompt_and_finish("hi");
    s.prompt_and_finish("again");

    assert!(s.conversation.quota.is_empty());
    assert_eq!(s.conversation.status(), Status::Done);
}

#[test]
fn cumulative_usage_replaces_call_totals_and_can_be_cleared() {
    let tokens = |total| connection::Tokens {
        total,
        input: None,
        output: None,
    };
    let mut conversation = Conversation::default();
    conversation.apply(Event::CallTokens(tokens(10)));
    conversation.apply(Event::Tokens(Some(tokens(42))));
    conversation.apply(Event::CallTokens(tokens(20)));
    assert_eq!(conversation.tokens.as_ref().unwrap().total, 42);
    conversation.apply(Event::Tokens(None));
    assert!(conversation.tokens.is_none());
}

#[test]
fn an_apply_still_waits_once_the_history_is_read() {
    let mut conversation = Conversation::default();
    conversation.apply(Event::Loading);
    conversation.apply(Event::Applying);
    conversation.apply(Event::Loaded);
    assert!(conversation.applying());
    assert_eq!(conversation.status(), Status::Idle);
}

#[test]
fn only_a_turn_ends_as_completed_failed_or_cancelled() {
    let mut conversation = Conversation::default();
    // Reading its history is no turn, however it ends.
    conversation.apply(Event::Loading);
    conversation.apply(Event::Loaded);
    assert_eq!(conversation.turn_end, None);
    conversation.apply(Event::Loading);
    conversation.close();
    assert_eq!(conversation.turn_end, None);

    conversation.apply(Event::Prompted("hi".into()));
    conversation.apply(Event::TurnEnded);
    // The Agent that dies afterwards fails no turn.
    conversation.apply(Event::Failed("gone".into()));
    conversation.close();
    assert_eq!(conversation.turn_end, Some(TurnEnd::Completed));

    conversation.apply(Event::Prompted("on".into()));
    assert_eq!(conversation.turn_end, None);
    conversation.close();
    assert_eq!(conversation.turn_end, Some(TurnEnd::Cancelled));
}

#[test]
fn only_an_open_turn_has_a_time() {
    for end in [
        Event::TurnEnded,
        Event::TurnCancelled,
        Event::Failed("gone".into()),
    ] {
        let mut conversation = Conversation::default();
        assert_eq!(conversation.turn_elapsed(), None);

        conversation.apply(Event::Prompted("hi".into()));
        std::thread::sleep(Duration::from_millis(20));
        assert!(conversation.turn_elapsed() >= Some(Duration::from_millis(20)));

        conversation.apply(end);
        assert_eq!(conversation.turn_elapsed(), None);
    }
}

#[test]
fn a_closed_turn_and_a_loading_history_have_no_time() {
    let mut conversation = Conversation::default();
    conversation.apply(Event::Prompted("hi".into()));
    conversation.close();
    assert_eq!(conversation.turn_elapsed(), None);

    conversation.apply(Event::Loading);
    assert_eq!(conversation.turn_elapsed(), None);
}

#[test]
fn a_copy_of_a_conversation_goes_on_from_the_time_of_its_turn() {
    let mut conversation = Conversation::default();
    conversation.apply(Event::Prompted("hi".into()));
    std::thread::sleep(Duration::from_millis(50));

    let sent = serde_json::to_string(&conversation).unwrap();
    let copy: Conversation = serde_json::from_str(&sent).unwrap();

    assert!(copy.turn_elapsed() >= Some(Duration::from_millis(50)));
    assert!(copy.turn_elapsed() < Some(Duration::from_secs(20)));
}
