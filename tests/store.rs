//! The app restarted: a Registry saved to a directory and loaded from it again.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use ahi::config::Agent;
use ahi::connection::Event;
use ahi::conversation::{Conversation, Item, Saved, Status, ToolCall, ToolKind, ToolStatus};
use ahi::prompt::{Image, ImageKind, Prompt};
use ahi::question::{Field, Input, Question};
use ahi::registry::{Registry, SessionId};
use ahi::store::Store;
use common::fake;
use smol::channel::Receiver;

/// Applies the events of the Session until its turn ends.
fn finish(registry: &mut Registry, id: SessionId, events: &Receiver<Event>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let Ok(event) = events.try_recv() else {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        let ended = matches!(event, Event::TurnEnded | Event::Failed(_));
        registry.apply(id, event);
        if ended {
            return;
        }
    }
}

/// As the Server does: the prompt is recorded before anything that comes of it.
fn prompt(registry: &mut Registry, id: SessionId, text: &str) {
    registry.apply(id, Event::Prompted(text.into()));
    let session = registry.session(id).unwrap();
    session.connection.as_ref().unwrap().prompt(text.into());
}

fn load(directory: &Path) -> Registry {
    let (registry, problems) = Registry::load(Store::new(directory.into()));
    assert_eq!(problems, Vec::<String>::new());
    registry
}

/// A Space with one Session that was sent `hi`, saved and closed as quitting does.
fn one_session(store: &Path, directory: &Path, agent: &Agent) {
    let mut registry = load(store);
    let space = registry.find_or_add_space(directory.into());
    let (id, events) = registry.open_session(space, agent);
    prompt(&mut registry, id, "hi");
    finish(&mut registry, id, &events);
    assert_eq!(registry.save(), Vec::<String>::new());
}

fn items(registry: &Registry) -> Vec<Item> {
    registry.spaces()[0].sessions[0]
        .conversation
        .items()
        .to_vec()
}

fn only(registry: &Registry) -> SessionId {
    registry.spaces()[0].sessions[0].id
}

#[test]
fn spaces_sessions_and_conversations_are_there_after_a_restart() {
    let (dir, space, empty) = temp();
    let agent = fake(
        dir.path(),
        r#"[{"thought": "Hm"}, {"reply": "Hello"}, {"tool": {"toolCallId": "1", "title": "Edit", "kind": "edit",
            "content": [{"type": "diff", "path": "/a.rs", "oldText": "a", "newText": "b"}]}}]"#,
    );
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let before = {
        let mut registry = load(&store);
        registry.find_or_add_space(empty.path().into());
        // A Session that nothing was sent to is not worth keeping.
        let space = registry.spaces()[0].id;
        let _unused = registry.open_session(space, &agent);
        registry.save();
        items(&registry)
    };

    let registry = load(&store);

    let spaces: Vec<&Path> = registry
        .spaces()
        .iter()
        .map(|s| s.directory.as_path())
        .collect();
    assert_eq!(spaces, [space.path(), empty.path()]);
    assert_eq!(registry.spaces()[0].sessions.len(), 1);
    let session = &registry.spaces()[0].sessions[0];
    assert_eq!(
        (session.agent.as_str(), session.title()),
        ("Fake", Some("hi"))
    );
    assert_eq!(session.conversation.status(), Status::Done);
    assert!(session.connection.is_none(), "restoring starts no Agent");
    assert_eq!(items(&registry), before);
    assert!(matches!(
        &items(&registry)[..],
        [
            Item::User(_),
            Item::Thought { ended: true, .. },
            Item::Reply { ended: true, .. },
            Item::ToolCall(_)
        ]
    ));
}

/// An earlier ahi took such a body, and `ahi-cli ask` refuses it today.
#[test]
fn a_stored_question_with_a_diagram_that_cannot_be_drawn_is_there_after_a_restart() {
    let (dir, space, _) = temp();
    let agent = fake(dir.path(), r#"[{"reply": "Hello"}]"#);
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let asked = Question {
        body: "```mermaid\nclassDiagram\n  class A\n```".into(),
        questions: vec![Field {
            prompt: "Which?".into(),
            input: Input::Text,
        }],
    };
    let mut registry = load(&store);
    let id = only(&registry);
    registry.apply(
        id,
        Event::QuestionAsked {
            id: 1,
            question: asked.clone(),
        },
    );
    assert_eq!(registry.save(), Vec::<String>::new());

    let registry = load(&store);

    let restored = items(&registry).into_iter().find_map(|item| match item {
        Item::Question { question, .. } => Some(question),
        _ => None,
    });
    assert_eq!(restored, Some(asked));
}

#[test]
fn a_session_goes_on_after_a_restart_without_repeating_the_replayed_history() {
    let (dir, space, _) = temp();
    let agent = fake(
        dir.path(),
        r#"[{"load_session": [{"reply": "replayed"}, {"tool": {"toolCallId": "9", "title": "old"}}]},
            "session"]"#,
    );
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let mut registry = load(&store);
    let before = items(&registry);
    let id = only(&registry);

    let events = registry
        .resume(id, &agent)
        .expect("a Session to go on with");
    prompt(&mut registry, id, "again");
    finish(&mut registry, id, &events);

    let after = items(&registry);
    assert_eq!(after[..before.len()], before[..]);
    // The Agent answers with the id of its session: the same one as before the restart.
    let Item::Reply { text: first, .. } = &before[1] else {
        panic!("{before:?}");
    };
    assert_eq!(
        after[before.len()..],
        [
            Item::User("again".into()),
            Item::Reply {
                text: first.clone(),
                ended: true
            }
        ]
    );
    registry.save();
    assert_eq!(items(&load(&store)), after);
}

#[test]
fn a_resumed_session_gets_the_mcp_server_under_the_same_name() {
    let (dir, space, _) = temp();
    let agent = fake(dir.path(), r#"[{"load_session": []}, "mcp_servers"]"#);
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let mut registry = load(&store);
    let id = only(&registry);

    let events = registry.resume(id, &agent).unwrap();
    prompt(&mut registry, id, "again");
    finish(&mut registry, id, &events);

    let items = items(&registry);
    let (Item::Reply { text: before, .. }, Item::Reply { text: after, .. }) =
        (&items[1], &items[3])
    else {
        panic!("{items:?}");
    };
    assert_eq!(after, before);
    let servers: serde_json::Value = serde_json::from_str(after).unwrap();
    assert_eq!(servers[0]["name"], "ahi");
    let stored = std::fs::read_dir(store.join("sessions")).unwrap().next();
    assert_eq!(
        servers[0]["env"][0]["value"],
        stored.unwrap().unwrap().file_name().to_str().unwrap()
    );
}

#[test]
fn a_session_of_an_agent_that_cannot_load_is_read_only() {
    let (dir, space, _) = temp();
    let agent = fake(dir.path(), r#"[{"reply": "Hello"}]"#);
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let mut registry = load(&store);
    let id = only(&registry);

    assert!(!registry.session(id).unwrap().resumable());
    assert!(registry.resume(id, &agent).is_none());
    assert_eq!(items(&registry).len(), 2);
}

#[test]
fn a_session_the_agent_no_longer_has_says_so_and_keeps_its_transcript() {
    let (dir, space, _) = temp();
    let agent = fake(
        dir.path(),
        r#"[{"load_session": [{"fail": "no such session"}]}, "session"]"#,
    );
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let mut registry = load(&store);
    let id = only(&registry);

    let events = registry.resume(id, &agent).unwrap();
    prompt(&mut registry, id, "again");
    finish(&mut registry, id, &events);

    assert_eq!(items(&registry).len(), 4);
    assert_eq!(items(&registry)[3], Item::Error("no such session".into()));
}

#[test]
fn a_damaged_file_costs_only_what_it_held() {
    let (dir, space, _) = temp();
    let agent = fake(dir.path(), r#"[{"reply": "Hello"}]"#);
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    one_session(&store, space.path(), &agent);
    one_session(&store, space.path(), &agent);
    let mut sessions: Vec<_> = std::fs::read_dir(store.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    sessions.sort();
    // An item of a later version, a line cut off, and bytes that are no text.
    let transcript = sessions[0].join("transcript.jsonl");
    let mut damaged = std::fs::read(&transcript).unwrap();
    damaged.extend_from_slice(b"{\"hologram\":{}}\n\xff\xfe\n{\"user\":\"cut");
    std::fs::write(&transcript, &damaged).unwrap();
    std::fs::write(sessions[1].join("session.json"), "{\"agent\":").unwrap();
    std::fs::write(store.join("spaces.json"), "[\"").unwrap();
    // What a kill in the middle of a write leaves behind.
    std::fs::write(sessions[2].join("transcript.jsonl.tmp"), "half").unwrap();

    let (registry, problems) = Registry::load(Store::new(store.clone()));

    assert_eq!(problems.len(), 3, "{problems:?}");
    assert_eq!(registry.spaces()[0].directory, space.path());
    let kept: Vec<usize> = registry.spaces()[0]
        .sessions
        .iter()
        .map(|session| session.conversation.items().len())
        .collect();
    assert_eq!(kept, [2, 2]);
    // What could not be read is kept aside, as saving rewrites the file.
    assert_eq!(
        std::fs::read(sessions[0].join("transcript.jsonl.bak")).unwrap(),
        damaged
    );
    assert!(sessions[1].join("transcript.jsonl").is_file());
}

#[test]
fn a_session_whose_transcript_cannot_be_read_is_left_out_and_untouched() {
    let (dir, space, _) = temp();
    let agent = fake(dir.path(), r#"[{"reply": "Hello"}]"#);
    let store = dir.path().join("store");
    one_session(&store, space.path(), &agent);
    let session = std::fs::read_dir(store.join("sessions")).unwrap().next();
    // A directory in its place fails to read on every platform, as a file without permission does.
    let transcript = session.unwrap().unwrap().path().join("transcript.jsonl");
    std::fs::remove_file(&transcript).unwrap();
    std::fs::create_dir(&transcript).unwrap();

    let (registry, problems) = Registry::load(Store::new(store));

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(registry.spaces()[0].sessions.len(), 0);
}

fn temp() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir) {
    let new = || tempfile::tempdir().unwrap();
    (new(), new(), new())
}

#[test]
fn a_session_of_before_there_were_children_has_no_parent_and_works_in_its_space() {
    let (dir, space, _) = temp();
    let session = dir.path().join("sessions/1-2-3");
    std::fs::create_dir_all(&session).unwrap();
    let record = serde_json::json!({
        "directory": space.path(), "agent": "Fake", "acp": null, "title": "hi",
        "status": "Done", "created": 1, "changed": 1
    });
    std::fs::write(session.join("session.json"), record.to_string()).unwrap();

    let registry = load(dir.path());

    let session = &registry.spaces()[0].sessions[0];
    assert_eq!(session.parent, None);
    assert_eq!(session.directory, space.path());
    assert!(session.queue.prompts.is_empty() && !session.queue.held);
}

#[test]
fn a_record_of_before_there_was_closing_is_of_a_closed_session_and_is_kept() {
    let (dir, space, _) = temp();
    let session = dir.path().join("sessions/1-2-3");
    std::fs::create_dir_all(&session).unwrap();
    let record = serde_json::json!({
        "directory": space.path(), "agent": "Fake", "acp": null, "title": "hi",
        "status": "Done", "created": 1, "changed": 1
    });
    std::fs::write(session.join("session.json"), record.to_string()).unwrap();

    let mut registry = load(dir.path());

    assert_eq!(registry.spaces()[0].sessions.len(), 1);
    assert!(
        Registry::mirror(registry.snapshot(&[])).spaces()[0]
            .sessions
            .is_empty()
    );
    assert_eq!(registry.save(), Vec::<String>::new());
    assert!(session.join("session.json").is_file());
}

#[test]
fn a_transcript_of_before_there_were_images_opens_and_is_written_as_it_was() {
    let (dir, space, _) = temp();
    let session = dir.path().join("sessions/1-2-3");
    std::fs::create_dir_all(&session).unwrap();
    let record = serde_json::json!({
        "directory": space.path(), "agent": "Fake", "acp": null, "title": "hi",
        "status": "Done", "created": 1, "changed": 1, "open": true
    });
    std::fs::write(session.join("session.json"), record.to_string()).unwrap();
    let transcript = concat!(
        r#"{"user":"hi"}"#,
        "\n",
        r#"{"user":{"text":"look","images":[{"file":"a.png","mime":"image/png"}]}}"#,
        "\n"
    );
    std::fs::write(session.join("transcript.jsonl"), transcript).unwrap();

    let registry = load(dir.path());

    let shown = Prompt {
        text: "look".into(),
        images: vec![Image {
            file: "a.png".into(),
            mime: ImageKind::Png,
        }],
    };
    let items = items(&registry);
    assert_eq!(items, [Item::User("hi".into()), Item::User(shown)]);
    let restored = &registry.spaces()[0].sessions[0];
    assert_eq!(restored.title(), Some("hi"));
    let record = serde_json::from_value(record).unwrap();
    Store::new(dir.path().into())
        .save_session("1-2-3", &record, &items, &mut Saved::default())
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(session.join("transcript.jsonl")).unwrap(),
        transcript
    );
}

#[test]
fn a_prompt_of_images_alone_has_words_for_its_title() {
    let (dir, space, _) = temp();
    let session = dir.path().join("sessions/1-2-3");
    std::fs::create_dir_all(&session).unwrap();
    let record = serde_json::json!({
        "directory": space.path(), "agent": "Fake", "acp": null, "title": null,
        "status": "Done", "created": 1, "changed": 1, "open": true
    });
    std::fs::write(session.join("session.json"), record.to_string()).unwrap();
    std::fs::write(
        session.join("transcript.jsonl"),
        r#"{"user":{"text":"","images":[{"file":"a.png","mime":"image/png"}]}}"#,
    )
    .unwrap();

    let registry = load(dir.path());

    assert_eq!(registry.spaces()[0].sessions[0].title(), Some("Image"));
}

#[test]
fn an_image_is_kept_beside_the_transcript_and_a_name_never_leads_out_of_there() {
    let (dir, _, _) = temp();
    let store = Store::new(dir.path().into());
    std::fs::create_dir_all(dir.path().join("sessions/1-2-3")).unwrap();
    std::fs::write(dir.path().join("sessions/1-2-3/session.json"), "secret").unwrap();

    let first = store.save_image("1-2-3", ImageKind::Png, b"one").unwrap();
    let second = store.save_image("1-2-3", ImageKind::Png, b"two").unwrap();

    assert_ne!(first.file, second.file);
    assert!(
        dir.path()
            .join("sessions/1-2-3/images")
            .join(&first.file)
            .is_file()
    );
    assert_eq!(store.read_image("1-2-3", &first.file).unwrap(), b"one");
    let outside = dir.path().join("sessions/1-2-3/session.json");
    for name in ["../session.json", outside.to_str().unwrap(), "..", ""] {
        assert!(store.read_image("1-2-3", name).is_err(), "{name:?}");
        store.remove_image("1-2-3", name);
    }
    assert!(outside.is_file());
    store.remove_image("1-2-3", &first.file);
    assert!(store.read_image("1-2-3", &first.file).is_err());
    assert_eq!(store.read_image("1-2-3", &second.file).unwrap(), b"two");
}

fn tool_call(id: &str, status: ToolStatus) -> ToolCall {
    ToolCall {
        id: id.into(),
        title: format!("Run {id}"),
        kind: ToolKind::Execute,
        status,
        content: Vec::new(),
    }
}

/// The events of a turn that change items long after others followed them.
fn events() -> Vec<Event> {
    let mut events = vec![
        Event::Prompted("hi".into()),
        Event::ToolCalled(tool_call("a", ToolStatus::InProgress)),
        Event::ToolCalled(tool_call("b", ToolStatus::InProgress)),
    ];
    events.extend((0..40).map(|n| Event::ReplyChunk(format!("line {n}\n"))));
    events.extend([
        Event::ToolCalled(tool_call("b", ToolStatus::Completed)),
        Event::ThoughtChunk("hm".into()),
        Event::ToolCalled(tool_call("a", ToolStatus::Failed)),
        Event::ReplyChunk("Done".into()),
        Event::TurnEnded,
        // The Agent replays all of it.
        Event::Loading,
        Event::Recalled("hi".into()),
        Event::ReplyChunk("Done".into()),
        Event::Loaded,
    ]);
    events
}

/// A Registry with one Session that no Agent runs, and the transcript of it.
fn unattended(store: &Path, space: &Path) -> (Registry, SessionId, std::path::PathBuf) {
    let session = store.join("sessions/1-2-3");
    std::fs::create_dir_all(&session).unwrap();
    let record = serde_json::json!({
        "directory": space, "agent": "Fake", "acp": null, "title": null,
        "status": "Done", "open": true, "created": 1, "changed": 1
    });
    std::fs::write(session.join("session.json"), record.to_string()).unwrap();
    let registry = load(store);
    let id = only(&registry);
    (registry, id, session.join("transcript.jsonl"))
}

/// What a restart makes of the items of the Session as they are.
fn restored(registry: &Registry) -> Vec<Item> {
    Conversation::restored(items(registry)).items().to_vec()
}

#[test]
fn whatever_changed_since_the_last_save_is_there_after_a_restart() {
    let (dir, space, _) = temp();
    let (mut registry, id, _) = unattended(dir.path(), space.path());
    for event in events() {
        registry.apply(id, event);
        assert_eq!(registry.save(), Vec::<String>::new());

        assert_eq!(items(&load(dir.path())), restored(&registry));
    }
}

#[test]
fn a_save_cut_off_anywhere_leaves_each_item_as_it_was_or_as_it_became() {
    let (dir, space, _) = temp();
    let (mut registry, id, transcript) = unattended(dir.path(), space.path());
    for event in [
        Event::Prompted("hi".into()),
        Event::ToolCalled(tool_call("a", ToolStatus::InProgress)),
        Event::ReplyChunk("Running".into()),
    ] {
        registry.apply(id, event);
    }
    registry.save();
    let (saved, before) = (std::fs::read(&transcript).unwrap(), restored(&registry));
    registry.apply(id, Event::ToolCalled(tool_call("a", ToolStatus::Completed)));
    registry.apply(id, Event::ReplyChunk(" it".into()));
    registry.apply(id, Event::ThoughtChunk("hm".into()));
    registry.save();
    let (whole, after) = (std::fs::read(&transcript).unwrap(), restored(&registry));
    assert!(whole.starts_with(&saved));

    for length in saved.len()..=whole.len() {
        std::fs::write(&transcript, &whole[..length]).unwrap();
        let (registry, _) = Registry::load(Store::new(dir.path().into()));
        let read = items(&registry);
        assert!(read.len() >= before.len(), "cut at {length}");
        for (index, item) in read.iter().enumerate() {
            let was = before.get(index) == Some(item);
            assert!(was || after[index] == *item, "cut at {length}: {item:?}");
        }
    }
}

#[test]
fn saving_a_growing_reply_writes_little_of_a_long_conversation() {
    let (dir, space, _) = temp();
    let (mut registry, id, transcript) = unattended(dir.path(), space.path());
    registry.apply(id, Event::Prompted("x".repeat(100_000).into()));
    registry.apply(id, Event::ReplyChunk("Hello".into()));
    registry.save();
    let before = std::fs::read(&transcript).unwrap();

    registry.apply(id, Event::ReplyChunk(" world".into()));
    registry.save();

    let after = std::fs::read(&transcript).unwrap();
    assert!(after.starts_with(&before));
    assert!(after.len() - before.len() < 200);
}

#[test]
fn a_transcript_stays_near_the_size_of_its_conversation() {
    let (dir, space, _) = temp();
    let (mut registry, id, transcript) = unattended(dir.path(), space.path());
    registry.apply(id, Event::Prompted("hi".into()));
    for _ in 0..500 {
        registry.apply(id, Event::ReplyChunk("0123456789".into()));
        registry.save();
    }

    assert_eq!(items(&load(dir.path())), restored(&registry));
    // The Reply has 5,000 bytes. All that its saves wrote is over a million.
    assert!(std::fs::metadata(&transcript).unwrap().len() < 20_000);
}

#[test]
fn a_damaged_line_does_not_move_a_change_to_another_item() {
    let (dir, space, _) = temp();
    let (_, _, transcript) = unattended(dir.path(), space.path());
    let lines = concat!(
        "{\"hologram\":{}}\n",
        r#"{"user":"hi"}"#,
        "\n",
        r#"{"reply":{"text":"Hel","ended":false}}"#,
        "\n",
        r#"{"changed":[2,{"reply":{"text":"Hello","ended":true}}]}"#,
        "\n",
        r#"{"changed":[9,{"user":"nowhere"}]}"#,
        "\n"
    );
    std::fs::write(transcript, lines).unwrap();

    let (registry, problems) = Registry::load(Store::new(dir.path().into()));

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].ends_with("2 unreadable line(s)"),
        "{problems:?}"
    );
    let reply = Item::Reply {
        text: "Hello".into(),
        ended: true,
    };
    assert_eq!(items(&registry), [Item::User("hi".into()), reply]);
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A record as it was last saved `age` ago, with a transcript and an image.
fn record(store: &Path, key: &str, parent: Option<&str>, open: bool, age: Duration) -> PathBuf {
    let session = store.join("sessions").join(key);
    std::fs::create_dir_all(session.join("images")).unwrap();
    std::fs::write(session.join("images/a.png"), "a").unwrap();
    std::fs::write(session.join("transcript.jsonl"), "").unwrap();
    let record = serde_json::json!({
        "space": 1, "directory": store, "agent": "Fake", "acp": null, "title": "hi",
        "parent": parent, "status": "Done", "open": open, "created": 1, "changed": 1
    });
    let file = session.join("session.json");
    std::fs::write(&file, record.to_string()).unwrap();
    let file = std::fs::File::options().write(true).open(file).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
    session
}

#[test]
fn a_long_closed_parent_and_child_are_removed_for_good() {
    let (dir, _, _) = temp();
    let parent = record(dir.path(), "parent", None, false, 8 * DAY);
    let child = record(dir.path(), "child", Some("parent"), false, 8 * DAY);
    let mut registry = load(dir.path());

    let problems = registry.remove_long_closed(SystemTime::now());

    assert_eq!(problems, Vec::<String>::new());
    assert!(!parent.exists() && !child.exists());
    assert!(registry.spaces()[0].sessions.is_empty());
    assert!(
        load(dir.path())
            .spaces()
            .iter()
            .all(|s| s.sessions.is_empty())
    );
}

#[test]
fn a_tree_with_a_recently_closed_or_open_session_stays_whole() {
    let (dir, _, _) = temp();
    let sessions = [
        record(dir.path(), "a", None, false, 8 * DAY),
        record(dir.path(), "a-old", Some("a"), false, 8 * DAY),
        record(dir.path(), "a-recent", Some("a"), false, 6 * DAY),
        record(dir.path(), "b", None, false, 8 * DAY),
        record(dir.path(), "b-open", Some("b"), true, 8 * DAY),
    ];
    let mut registry = load(dir.path());

    let problems = registry.remove_long_closed(SystemTime::now());

    assert_eq!(problems, Vec::<String>::new());
    assert!(sessions.iter().all(|session| session.is_dir()));
    assert_eq!(registry.spaces()[0].sessions.len(), 5);
}

#[test]
fn a_session_open_for_long_and_closed_just_now_is_kept() {
    let (dir, _, _) = temp();
    let session = record(dir.path(), "a", None, true, 8 * DAY);
    let mut registry = load(dir.path());
    registry.close(only(&registry));
    assert_eq!(registry.save(), Vec::<String>::new());

    let problems = registry.remove_long_closed(SystemTime::now());

    assert_eq!(problems, Vec::<String>::new());
    assert!(session.is_dir());
}

/// A Session with a prompt and a Reply, closed and saved. Returns its directory too.
fn closed(store: &Path, space: &Path) -> (Registry, SessionId, PathBuf) {
    let agent = fake(store, r#"[{"load_session": []}, {"reply": "Hello"}]"#);
    let mut registry = load(store);
    let space = registry.find_or_add_space(space.into());
    let (id, events) = registry.open_session(space, &agent);
    prompt(&mut registry, id, "hi");
    finish(&mut registry, id, &events);
    registry.close(id);
    assert_eq!(registry.save(), Vec::<String>::new());
    let session = store.join("sessions").join(registry.key(id).unwrap());
    (registry, id, session)
}

/// The title and the id of each conversation that `/resume` lists.
fn listed(registry: &Registry, space: &Path) -> Vec<(Option<String>, String)> {
    let found = registry.conversations("Fake", space, Vec::new());
    found.into_iter().map(|c| (c.title, c.id)).collect()
}

fn reopen(registry: &mut Registry, directory: &Path, past: &str) -> Result<SessionId, String> {
    let space = registry.spaces()[0].id;
    registry.reopen("Fake", past, space, directory.into(), 0)
}

#[test]
fn a_closed_session_leaves_its_items_to_the_store_until_it_is_opened_again() {
    let (dir, space, _) = temp();
    let (before, id, _) = closed(dir.path(), space.path());
    let hello = [
        Item::User("hi".into()),
        Item::Reply {
            text: "Hello".into(),
            ended: true,
        },
    ];

    // The one that closed it, and one that found it closed.
    for (mut registry, id) in [(before, Some(id)), (load(dir.path()), None)] {
        let id = id.unwrap_or_else(|| only(&registry));
        assert_eq!(items(&registry), []);
        assert_eq!(registry.session(id).unwrap().title(), Some("hi"));
        let past = listed(&registry, space.path());
        assert_eq!(past.len(), 1);
        assert_eq!(past[0].0.as_deref(), Some("hi"));

        assert_eq!(reopen(&mut registry, space.path(), &past[0].1), Ok(id));

        assert_eq!(items(&registry), hello);
    }
}

#[test]
fn saving_a_closed_session_again_keeps_its_transcript() {
    let (dir, space, _) = temp();
    let (mut registry, id, session) = closed(dir.path(), space.path());
    let transcript = std::fs::read(session.join("transcript.jsonl")).unwrap();

    registry.direct(id, "/elsewhere".into(), None);
    assert!(registry.unsaved());
    assert_eq!(registry.save(), Vec::<String>::new());

    assert_eq!(
        std::fs::read(session.join("transcript.jsonl")).unwrap(),
        transcript
    );
    let registry = load(dir.path());
    let session = registry.session(only(&registry)).unwrap();
    assert_eq!(session.directory, Path::new("/elsewhere"));
    assert_eq!(session.title(), Some("hi"));
}

#[test]
fn a_closed_session_with_nothing_in_it_is_not_listed() {
    let (dir, space, _) = temp();
    let (_, _, session) = closed(dir.path(), space.path());
    std::fs::write(session.join("transcript.jsonl"), "").unwrap();

    assert_eq!(listed(&load(dir.path()), space.path()), []);
}

#[test]
fn a_closed_session_whose_transcript_cannot_be_read_stays_closed_and_untouched() {
    let (dir, space, _) = temp();
    let (mut registry, id, session) = closed(dir.path(), space.path());
    let past = listed(&registry, space.path()).remove(0).1;
    let transcript = session.join("transcript.jsonl");
    std::fs::remove_file(&transcript).unwrap();
    std::fs::create_dir(&transcript).unwrap();

    let why = reopen(&mut registry, space.path(), &past).unwrap_err();

    assert!(why.contains("transcript.jsonl"), "{why}");
    assert!(!registry.session(id).unwrap().open);
    assert_eq!(registry.save(), Vec::<String>::new());
    assert!(transcript.is_dir());
}

#[test]
fn a_damaged_line_of_a_closed_session_is_told_of_once_it_is_opened_again() {
    let (dir, space, _) = temp();
    let (_, _, session) = closed(dir.path(), space.path());
    let transcript = session.join("transcript.jsonl");
    let mut damaged = std::fs::read(&transcript).unwrap();
    damaged.extend_from_slice(b"{\"user\":\"cut");
    std::fs::write(&transcript, &damaged).unwrap();
    let mut registry = load(dir.path());
    let past = listed(&registry, space.path()).remove(0).1;

    reopen(&mut registry, space.path(), &past).unwrap();

    assert_eq!(items(&registry).len(), 2);
    let problems = registry.save();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].ends_with("1 unreadable line(s)"));
    let aside = std::fs::read(session.join("transcript.jsonl.bak")).unwrap();
    assert_eq!(aside, damaged);
}
