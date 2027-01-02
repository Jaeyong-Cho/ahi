//! The app restarted: a Registry saved to a directory and loaded from it again.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use ahi::config::Agent;
use ahi::connection::Event;
use ahi::conversation::{Item, Status};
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
        .save_session("1-2-3", &record, &items)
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
        "status": "Done", "created": 1, "changed": 1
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
