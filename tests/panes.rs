//! What the main column shows of a Registry, and which part of it has the focus.

mod common;

use ahi::panes::{FIRST_SIDEBAR_WIDTH, Panes, Toward, share_at, sidebar_at};
use ahi::protocol::Message;
use ahi::registry::{Registry, SessionId, SpaceId, Tab, Terminal, TerminalId};
use common::fake;

/// A window's copy of a Server with a Session `root`, its Children `a` and `b`, the Child `deep`
/// of `a`, and a Session `other`.
struct Window {
    registry: Registry,
    space: SpaceId,
    root: SessionId,
    a: SessionId,
    b: SessionId,
    deep: SessionId,
    other: SessionId,
}

impl Window {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let agent = fake(directory.path(), "[]");
        let mut server = Registry::default();
        let space = server.find_or_add_space(directory.path().into());
        let root = server.open_session(space, &agent).0;
        let mut child = |parent| {
            let at = directory.path().into();
            let opened = server.open_child(parent, &agent, at, None, Default::default());
            opened.expect("the Parent is there").0
        };
        let (a, b) = (child(root), child(root));
        let deep = child(a);
        let other = server.open_session(space, &agent).0;
        Self {
            registry: Registry::mirror(server.snapshot(&[agent])),
            space,
            root,
            a,
            b,
            deep,
            other,
        }
    }

    fn terminal(&mut self) -> TerminalId {
        let terminal = Terminal {
            id: serde_json::from_str("99").unwrap(),
            name: None,
            screen: Default::default(),
            directory: "/".into(),
        };
        let id = terminal.id;
        let space = self.space;
        self.registry.follow(Message::TerminalOpened {
            space,
            terminal,
            yours: false,
        });
        id
    }

    fn close(&mut self, session: SessionId) {
        self.registry.follow(Message::SessionClosed { session });
    }

    fn select(&self, panes: &mut Panes, session: SessionId) {
        panes.select(Tab::Session(session), &self.registry);
    }

    fn new_panes(&self, session: SessionId) -> Panes {
        Panes::new(Tab::Session(session), &self.registry)
    }

    /// Moves the focus as the window does, and tells where it is then.
    fn go(&self, panes: &mut Panes, toward: Toward) -> Tab {
        if let Some(tab) = panes.toward(toward, &self.registry) {
            panes.select(tab, &self.registry);
        }
        panes.focused()
    }

    /// The left, the Panes and the focus.
    fn shown(&self, panes: &Panes) -> (Tab, Vec<SessionId>, Tab) {
        let children = panes.children(&self.registry);
        (panes.left(), children, panes.focused())
    }
}

#[test]
fn a_parent_is_on_the_left_with_its_open_direct_children_in_the_order_of_the_sidebar() {
    let mut window = Window::new();
    let panes = window.new_panes(window.root);
    let root = Tab::Session(window.root);
    assert_eq!(window.shown(&panes), (root, vec![window.a, window.b], root));

    window.close(window.a);
    assert_eq!(window.shown(&panes), (root, vec![window.b], root));
}

#[test]
fn a_child_has_the_focus_in_its_pane_beside_its_parent() {
    let window = Window::new();
    let (root, b) = (Tab::Session(window.root), Tab::Session(window.b));
    let mut panes = window.new_panes(window.b);
    assert_eq!(window.shown(&panes), (root, vec![window.a, window.b], b));

    window.select(&mut panes, window.root);
    assert_eq!(window.shown(&panes), (root, vec![window.a, window.b], root));

    window.select(&mut panes, window.other);
    let other = Tab::Session(window.other);
    assert_eq!(window.shown(&panes), (other, vec![], other));
}

#[test]
fn a_grandchild_shows_its_parent_on_the_left_until_a_tab_is_chosen() {
    let window = Window::new();
    let (a, deep) = (Tab::Session(window.a), Tab::Session(window.deep));
    let mut panes = window.new_panes(window.deep);
    assert_eq!(window.shown(&panes), (a, vec![window.deep], deep));

    // What is on the left already stays there.
    window.select(&mut panes, window.a);
    assert_eq!(window.shown(&panes), (a, vec![window.deep], a));

    window.select(&mut panes, window.root);
    let root = Tab::Session(window.root);
    assert_eq!(window.shown(&panes), (root, vec![window.a, window.b], root));
}

#[test]
fn the_focus_of_a_pane_that_closes_goes_to_the_left() {
    let mut window = Window::new();
    let mut panes = window.new_panes(window.b);

    window.close(window.b);
    assert!(panes.settle(&window.registry));

    let root = Tab::Session(window.root);
    assert_eq!(window.shown(&panes), (root, vec![window.a], root));
}

#[test]
fn a_child_on_the_left_with_no_child_left_keeps_the_focus_in_a_pane_one_level_up() {
    let mut window = Window::new();
    let (root, a) = (Tab::Session(window.root), Tab::Session(window.a));
    let mut on_the_left = window.new_panes(window.deep);
    window.select(&mut on_the_left, window.a);
    let mut on_the_pane = window.new_panes(window.deep);

    window.close(window.deep);

    for panes in [&mut on_the_left, &mut on_the_pane] {
        assert!(panes.settle(&window.registry));
        assert_eq!(window.shown(panes), (root, vec![window.a, window.b], a));
    }
}

#[test]
fn nothing_is_shown_once_the_left_is_gone() {
    let mut window = Window::new();
    let mut panes = window.new_panes(window.other);

    window.close(window.other);

    assert!(!panes.settle(&window.registry));
}

#[test]
fn a_session_whose_parent_is_lost_stands_on_its_own() {
    let mut window = Window::new();
    window.close(window.root);
    let a = Tab::Session(window.a);

    let mut panes = window.new_panes(window.a);
    assert_eq!(window.shown(&panes), (a, vec![window.deep], a));

    assert!(panes.settle(&window.registry));
    window.close(window.deep);
    assert!(panes.settle(&window.registry));
    assert_eq!(window.shown(&panes), (a, vec![], a));
}

#[test]
fn a_terminal_has_no_pane() {
    let mut window = Window::new();
    let terminal = window.terminal();
    let tab = Tab::Terminal(terminal);

    let panes = Panes::new(tab, &window.registry);

    assert_eq!(window.shown(&panes), (tab, vec![], tab));
}

#[test]
fn a_dragged_border_gives_the_panes_what_is_right_of_the_pointer() {
    assert_eq!(share_at(500., 1000.), 0.5);
    assert_eq!(share_at(400., 1000.), 0.4);
}

#[test]
fn a_border_dragged_past_either_limit_stops_there() {
    // Past the right edge of the column, and past its left one.
    assert_eq!(share_at(-50., 1000.), 0.25);
    assert_eq!(share_at(1200., 1000.), 0.75);
}

#[test]
fn down_and_up_go_through_the_panes_and_stop_at_the_ends() {
    let window = Window::new();
    let (a, b) = (Tab::Session(window.a), Tab::Session(window.b));
    let mut panes = window.new_panes(window.a);

    assert_eq!(window.go(&mut panes, Toward::Up), a);
    assert_eq!(window.go(&mut panes, Toward::Down), b);
    assert_eq!(window.go(&mut panes, Toward::Down), b);
    assert_eq!(window.go(&mut panes, Toward::Up), a);
}

#[test]
fn left_goes_to_the_left_and_right_back_to_the_pane_that_last_had_the_focus() {
    let window = Window::new();
    let (root, b) = (Tab::Session(window.root), Tab::Session(window.b));
    let mut panes = window.new_panes(window.b);

    assert_eq!(window.go(&mut panes, Toward::Left), root);
    // Nothing is further left, or above or below the left.
    for toward in [Toward::Left, Toward::Up, Toward::Down] {
        assert_eq!(window.go(&mut panes, toward), root);
    }
    assert_eq!(window.go(&mut panes, Toward::Right), b);
    assert_eq!(window.go(&mut panes, Toward::Right), b);

    // Also where a click took the focus to the left, or another tab was looked at.
    window.select(&mut panes, window.root);
    window.select(&mut panes, window.other);
    window.select(&mut panes, window.root);
    assert_eq!(window.go(&mut panes, Toward::Right), b);
}

#[test]
fn right_goes_to_the_top_pane_when_none_had_the_focus_or_the_last_is_gone() {
    let mut window = Window::new();
    let a = Tab::Session(window.a);
    let mut panes = window.new_panes(window.root);
    assert_eq!(window.go(&mut panes, Toward::Right), a);

    // `a` had the focus before `b`, which closes while it has it.
    window.go(&mut panes, Toward::Left);
    window.select(&mut panes, window.b);
    window.close(window.b);
    assert!(panes.settle(&window.registry));
    assert_eq!(window.go(&mut panes, Toward::Right), a);
}

#[test]
fn the_focus_moves_nowhere_without_panes() {
    let window = Window::new();
    let panes = window.new_panes(window.other);

    for toward in [Toward::Left, Toward::Down, Toward::Up, Toward::Right] {
        assert_eq!(panes.toward(toward, &window.registry), None);
    }
}

#[test]
fn the_sidebar_stays_within_its_limits() {
    assert_eq!(sidebar_at(FIRST_SIDEBAR_WIDTH, 1200.), 240.);
    assert_eq!(sidebar_at(300., 1200.), 300.);
    assert_eq!(sidebar_at(-5., 1200.), 180.);
    assert_eq!(sidebar_at(900., 1200.), 480.);
}

#[test]
fn a_narrow_window_gives_the_sidebar_half_at_most() {
    assert_eq!(sidebar_at(400., 600.), 300.);
    assert_eq!(sidebar_at(400., 300.), 180.);
}
