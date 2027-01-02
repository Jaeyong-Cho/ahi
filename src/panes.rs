//! What the main column of a window shows, and which part of it has the focus.

use crate::registry::{Registry, SessionId, Tab};

/// The share of the width that the Panes take, until the border beside them is dragged.
pub const FIRST_SHARE: f32 = 1. / 3.;

/// The share of the Panes with the border `from_right` of the right edge of a column `width` wide.
/// Neither side gets under a quarter: a fifth of the smallest window cut off the status line.
pub fn share_at(from_right: f32, width: f32) -> f32 {
    (from_right / width).clamp(0.25, 0.75)
}

/// A Terminal or a Session on the left, and a Pane for each open Child of that Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panes {
    /// On the left, or alone.
    left: Tab,
    /// The Child of `left` that has the focus, unless `left` has it.
    pane: Option<SessionId>,
}

impl Panes {
    /// Gives `tab` the focus: a Child in its Pane, all else on the left.
    pub fn new(tab: Tab, registry: &Registry) -> Self {
        let child = match tab {
            Tab::Session(id) => parent(registry, id).map(|parent| (parent, id)),
            Tab::Terminal(_) => None,
        };
        match child {
            Some((parent, id)) => Self {
                left: Tab::Session(parent),
                pane: Some(id),
            },
            None => Self {
                left: tab,
                pane: None,
            },
        }
    }

    /// As [`Panes::new`], but what is on the left already stays there.
    pub fn select(&mut self, tab: Tab, registry: &Registry) {
        if tab == self.left {
            self.pane = None;
        } else {
            *self = Self::new(tab, registry);
        }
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

    /// Follows a change of the Registry. `false` when the left is gone, and another tab is to be
    /// selected.
    pub fn settle(&mut self, registry: &Registry) -> bool {
        let there = |id| registry.session(id).is_some_and(|session| session.open);
        if self.pane.is_some_and(|id| !there(id)) {
            self.pane = None;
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
