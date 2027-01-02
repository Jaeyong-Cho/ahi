//! What the main column of a window shows and which part of it has the focus, and how wide the
//! sidebar beside it is.

use crate::registry::{Registry, SessionId, Tab};

/// The share of the width that the Panes take, until the border beside them is dragged.
pub const FIRST_SHARE: f32 = 1. / 3.;

/// The share of the Panes with the border `from_right` of the right edge of a column `width` wide.
/// Neither side gets under a quarter: a fifth of the smallest window cut off the status line.
pub fn share_at(from_right: f32, width: f32) -> f32 {
    (from_right / width).clamp(0.25, 0.75)
}

/// The width of the sidebar, until the border beside it is dragged.
pub const FIRST_SIDEBAR_WIDTH: f32 = 240.;

/// The width of a sidebar `wanted` that wide in a window `window` wide: never more than half of
/// it, unless that is under the least a sidebar gets.
pub fn sidebar_at(wanted: f32, window: f32) -> f32 {
    wanted.clamp(180., (window / 2.).clamp(180., 480.))
}

/// A Terminal or a Session on the left, and a Pane for each open Child of that Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panes {
    /// On the left, or alone.
    left: Tab,
    /// The Child of `left` that has the focus, unless `left` has it.
    pane: Option<SessionId>,
    /// The Pane that had the focus before it went elsewhere.
    last: Option<SessionId>,
}

/// Where the keys move the focus to: the left, the Pane below or above, or back to a Pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Left,
    Down,
    Up,
    Right,
}

impl Panes {
    /// Gives `tab` the focus: a Child in its Pane, all else on the left.
    pub fn new(tab: Tab, registry: &Registry) -> Self {
        let child = match tab {
            Tab::Session(id) => parent(registry, id).map(|parent| (parent, id)),
            Tab::Terminal(_) => None,
        };
        let (left, pane) = match child {
            Some((parent, id)) => (Tab::Session(parent), Some(id)),
            None => (tab, None),
        };
        Self {
            left,
            pane,
            last: None,
        }
    }

    /// As [`Panes::new`], but what is on the left already stays there.
    pub fn select(&mut self, tab: Tab, registry: &Registry) {
        let last = self.pane.or(self.last);
        if tab == self.left {
            self.pane = None;
        } else {
            *self = Self::new(tab, registry);
        }
        self.last = last;
    }

    pub fn left(&self) -> Tab {
        self.left
    }

    pub fn focused(&self) -> Tab {
        self.pane.map_or(self.left, Tab::Session)
    }

    /// The Sessions of the Panes: the open direct Children of the left, in the order of the sidebar.
    pub fn children(&self, registry: &Registry) -> Vec<SessionId> {
        let Tab::Session(left) = self.left else {
            return Vec::new();
        };
        let Some(space) = registry.space_of(left) else {
            return Vec::new();
        };
        let tree = space.tree().into_iter().map(|(_, session)| session);
        tree.filter(|session| session.open && session.parent == Some(left))
            .map(|session| session.id)
            .collect()
    }

    /// The tab that the focus goes to, unless there is nowhere to go that way.
    pub fn toward(&self, toward: Toward, registry: &Registry) -> Option<Tab> {
        let children = self.children(registry);
        let at = |pane| children.iter().position(|&child| Some(child) == pane);
        let to = match (toward, at(self.pane)) {
            (Toward::Left, Some(_)) => return Some(self.left),
            (Toward::Down, Some(here)) => children.get(here + 1),
            (Toward::Up, Some(here)) => children.get(here.checked_sub(1)?),
            (Toward::Right, None) => children.get(at(self.last).unwrap_or(0)),
            _ => None,
        };
        to.copied().map(Tab::Session)
    }

    /// Follows a change of the Registry. `false` when the left is gone, and another tab is to be
    /// selected.
    pub fn settle(&mut self, registry: &Registry) -> bool {
        let there = |id| registry.session(id).is_some_and(|session| session.open);
        if self.pane.is_some_and(|id| !there(id)) {
            self.last = self.pane.take();
        }
        let Tab::Session(left) = self.left else {
            return registry.space_holding(self.left).is_some();
        };
        if !there(left) {
            return false;
        }
        // A Child that was on the left for its Children, of which none is left.
        if let Some(parent) = parent(registry, left)
            && self.children(registry).is_empty()
        {
            self.left = Tab::Session(parent);
            self.pane = Some(left);
        }
        true
    }
}

/// The Parent of the Session, unless it has none or has lost it.
fn parent(registry: &Registry, id: SessionId) -> Option<SessionId> {
    let parent = registry.session(id)?.parent?;
    registry.session(parent).map(|_| parent)
}
