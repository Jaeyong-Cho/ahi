//! The Spaces and their Sessions, with the fake Agent of `examples/fake_agent.rs`.

mod common;

use std::time::{Duration, Instant};

use ahi::connection::{Event, PermissionRequest};
use ahi::conversation::{Item, Status, ToolCallUpdate};
use ahi::registry::{Registry, SessionId, became_needs_you};
use common::fake;
use smol::channel::Receiver;

/// Applies the events of all `sessions` until `reached`, and fails if one of them says that its
/// Session came to need the user, which the fake Agent never does.
fn until(
    registry: &mut Registry,
    sessions: &[(SessionId, Receiver<Event>)],
    reached: impl Fn(&Registry) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !reached(registry) {
        assert!(Instant::now() < deadline, "timed out");
        for (id, events) in sessions {
            if let Ok(event) = events.try_recv() {
                assert!(!registry.apply(*id, event));
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// As the Server does: the prompt is recorded before anything that comes of it.
fn prompt(registry: &mut Registry, id: SessionId, text: &str) {
    registry.apply(id, Event::Prompted(text.into()));
    let session = registry.session(id).unwrap();
    session.connection.as_ref().unwrap().prompt(text.into());
}

fn all(registry: &Registry, status: Status) -> bool {
    registry
        .spaces()
        .iter()
        .flat_map(|space| &space.sessions)
        .all(|session| session.conversation.status() == status)
}

#[test]
fn sessions_of_several_spaces_run_at_once_each_in_its_directory() {
    let scenario = tempfile::tempdir().unwrap();
    let agent = fake(scenario.path(), r#"["cwd", {"wait": 500}]"#);
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut registry = Registry::default();
    let first = registry.find_or_add_space(one.path().into());
    let second = registry.find_or_add_space(two.path().into());
    let sessions = [first, first, second].map(|space| registry.open_session(space, &agent));
    // A Session that nothing was sent to yet.
    assert!(all(&registry, Status::Idle));

    for (id, _) in &sessions {
        prompt(&mut registry, *id, "where");
    }
    until(&mut registry, &sessions, |r| all(r, Status::Working));
    until(&mut registry, &sessions, |r| all(r, Status::Done));

    for ((id, _), directory) in sessions.iter().zip([&one, &one, &two]) {
        assert_eq!(
            registry.session(*id).unwrap().conversation.items(),
            [
                Item::User("where".into()),
                Item::Reply {
                    text: directory.path().display().to_string(),
                    ended: true
                }
            ]
        );
    }
}

#[test]
fn a_session_is_named_after_its_first_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let agent = fake(dir.path(), r#"[{"reply": "yes"}]"#);
    let mut registry = Registry::default();
    let space = registry.find_or_add_space(dir.path().into());
    let sessions = [registry.open_session(space, &agent)];
    let id = sessions[0].0;
    assert_eq!(registry.session(id).unwrap().title(), None);

    for text in ["\n  Fix the build  \nPlease.", "and the tests"] {
        prompt(&mut registry, id, text);
        until(&mut registry, &sessions, |r| all(r, Status::Working));
        until(&mut registry, &sessions, |r| all(r, Status::Done));
    }

    assert_eq!(registry.session(id).unwrap().title(), Some("Fix the build"));
}

#[test]
fn a_directory_can_have_several_spaces_and_adding_it_finds_the_oldest() {
    let mut registry = Registry::default();

    let first = registry.find_or_add_space("/work/a".into());
    let other = registry.new_space("/work/a".into());

    assert_ne!(other, first);
    assert_eq!(registry.find_or_add_space("/work/a".into()), first);
    assert_ne!(registry.find_or_add_space("/work/b".into()), first);
    assert_eq!(registry.spaces().len(), 3);
}

#[test]
fn only_coming_to_need_the_user_is_notified() {
    use Status::{Done, Idle, NeedsYou, Working};
    for before in [Working, NeedsYou, Done, Idle] {
        for after in [Working, NeedsYou, Done, Idle] {
            let expected = matches!((before, after), (Working | Done | Idle, NeedsYou));
            assert_eq!(
                became_needs_you(before, after),
                expected,
                "{before:?} {after:?}"
            );
        }
    }
}

fn asks() -> Event {
    Event::PermissionRequested(PermissionRequest {
        id: 1,
        tool_call: ToolCallUpdate {
            id: "call".into(),
            title: None,
            kind: None,
            status: None,
            content: None,
        },
        choices: Vec::new(),
    })
}

#[test]
fn the_most_urgent_status_of_a_session_and_all_below_it() {
    use Status::{Done, Idle, NeedsYou, Working};
    let dir = tempfile::tempdir().unwrap();
    let agent = fake(dir.path(), "[]");
    let mut registry = Registry::default();
    let space = registry.find_or_add_space(dir.path().into());
    let (parent, _events) = registry.open_session(space, &agent);
    let mut child_of = |of| {
        let child = registry.open_child(of, &agent, dir.path().into(), None, Default::default());
        child.unwrap().0
    };
    let child = child_of(parent);
    let grandchild = child_of(child);
    let sibling = child_of(parent);
    let urgent = |registry: &Registry, of| {
        let space = &registry.spaces()[0];
        space.most_urgent_status(registry.session(of).unwrap())
    };
    let prompted = || Event::Prompted("go".into());
    assert_eq!(urgent(&registry, parent), Idle);

    registry.apply(sibling, prompted());
    assert_eq!(urgent(&registry, parent), Working);
    // Done is told of over Working, as it waits to be read.
    registry.apply(child, prompted());
    registry.apply(child, Event::TurnEnded);
    assert_eq!(urgent(&registry, parent), Done);
    for id in [parent, child, grandchild] {
        registry.apply(id, prompted());
    }
    assert_eq!(urgent(&registry, parent), Working);

    registry.apply(grandchild, asks());
    assert_eq!(urgent(&registry, parent), NeedsYou);
    assert_eq!(urgent(&registry, child), NeedsYou);
    // Nothing above or beside counts.
    assert_eq!(urgent(&registry, sibling), Working);
}

#[test]
fn the_status_of_a_space_is_the_most_urgent_of_all_its_sessions() {
    use Status::{Done, Idle, NeedsYou, Working};
    let dir = tempfile::tempdir().unwrap();
    let agent = fake(dir.path(), "[]");
    let mut registry = Registry::default();
    let space = registry.find_or_add_space(dir.path().into());
    let status = |registry: &Registry| registry.spaces()[0].status();
    assert_eq!(status(&registry), None);

    let (first, _events) = registry.open_session(space, &agent);
    let (second, _events) = registry.open_session(space, &agent);
    let (child, _events) = registry
        .open_child(second, &agent, dir.path().into(), None, Default::default())
        .unwrap();
    assert_eq!(status(&registry), Some(Idle));

    registry.apply(first, Event::Prompted("go".into()));
    assert_eq!(status(&registry), Some(Working));
    registry.apply(second, Event::Prompted("go".into()));
    registry.apply(second, Event::TurnEnded);
    assert_eq!(status(&registry), Some(Done));
    registry.apply(child, asks());
    assert_eq!(status(&registry), Some(NeedsYou));
}

#[test]
fn a_session_is_busy_while_it_or_one_below_it_has_a_turn_open() {
    let dir = tempfile::tempdir().unwrap();
    let agent = fake(dir.path(), "[]");
    let mut registry = Registry::default();
    let space = registry.find_or_add_space(dir.path().into());
    let (parent, _events) = registry.open_session(space, &agent);
    let mut child_of = |of| {
        let child = registry.open_child(of, &agent, dir.path().into(), None, Default::default());
        child.unwrap().0
    };
    let child = child_of(parent);
    let sibling = child_of(parent);
    let busy = |registry: &Registry, of| registry.spaces()[0].busy(registry.session(of).unwrap());
    assert!(!busy(&registry, parent));

    // A result that waits to be read does not hide a turn that is open.
    registry.apply(sibling, Event::Prompted("go".into()));
    registry.apply(sibling, Event::TurnEnded);
    assert!(!busy(&registry, parent));
    registry.apply(child, Event::Prompted("go".into()));

    assert!(busy(&registry, parent));
    assert!(busy(&registry, child));
    assert!(!busy(&registry, sibling));
}

#[test]
fn the_ancestors_of_a_session_are_its_parents_up_to_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let agent = fake(dir.path(), "[]");
    let mut registry = Registry::default();
    let space = registry.find_or_add_space(dir.path().into());
    let (parent, _events) = registry.open_session(space, &agent);
    let mut child_of = |of| {
        let child = registry.open_child(of, &agent, dir.path().into(), None, Default::default());
        child.unwrap().0
    };
    let child = child_of(parent);
    let grandchild = child_of(child);
    child_of(parent);

    let ancestors = |of| registry.ancestors(of).collect::<Vec<_>>();
    assert_eq!(ancestors(grandchild), [child, parent]);
    assert_eq!(ancestors(parent), []);
}
