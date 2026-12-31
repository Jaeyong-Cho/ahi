//! The Spaces and the Sessions in each of them. Independent of GPUI.

use std::fmt;
use std::path::PathBuf;

use smol::channel::Receiver;

use crate::config::Agent;
use crate::connection::{self, Connection, Event};
use crate::conversation::{Conversation, Item, Status};

/// Tells a Session apart from every other one of a [`Registry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}

pub struct Session {
    pub id: SessionId,
    /// The name of the Agent in `config.toml`.
    pub agent: String,
    pub conversation: Conversation,
    /// The process of the Agent. `None` once disconnected.
    pub connection: Option<Connection>,
}

impl Session {
    /// The first line of the first prompt. `None` before there is one.
    pub fn title(&self) -> Option<&str> {
        self.conversation
            .items()
            .iter()
            .find_map(|item| match item {
                Item::User(text) => text.trim().lines().next().map(str::trim_end),
                _ => None,
            })
    }
}

pub struct Space {
    pub directory: PathBuf,
    pub sessions: Vec<Session>,
}

#[derive(Default)]
pub struct Registry {
    spaces: Vec<Space>,
    /// How many Sessions were ever opened.
    opened: u64,
}

impl Registry {
    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    /// The index of the Space of `directory`, which is added unless it is there already.
    pub fn add_space(&mut self, directory: PathBuf) -> usize {
        let found = self.spaces.iter().position(|s| s.directory == directory);
        found.unwrap_or_else(|| {
            self.spaces.push(Space {
                directory,
                sessions: Vec::new(),
            });
            self.spaces.len() - 1
        })
    }

    /// Starts `agent` for a new Session in the Space at `space`. Whoever calls this passes what
    /// the receiver gets to [`Registry::apply`].
    pub fn open_session(&mut self, space: usize, agent: &Agent) -> (SessionId, Receiver<Event>) {
        let space = &mut self.spaces[space];
        self.opened += 1;
        let id = SessionId(self.opened);
        let (connection, events) = connection::connect(agent, &space.directory, &id.to_string());
        space.sessions.push(Session {
            id,
            agent: agent.name.clone(),
            conversation: Conversation::default(),
            connection: Some(connection),
        });
        (id, events)
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        let mut sessions = self.spaces.iter().flat_map(|space| &space.sessions);
        sessions.find(|session| session.id == id)
    }

    /// Whether the Session came to need the user with this event.
    pub fn apply(&mut self, id: SessionId, event: Event) -> bool {
        let mut sessions = self.spaces.iter_mut().flat_map(|s| &mut s.sessions);
        let Some(session) = sessions.find(|session| session.id == id) else {
            return false;
        };
        let before = session.conversation.status();
        session.conversation.apply(event);
        became_needs_you(before, session.conversation.status())
    }

    /// Ends the processes of all Agents.
    pub fn disconnect(&mut self) {
        for session in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            session.connection = None;
        }
    }
}

/// Whether going from `before` to `after` is what the user is to be told of.
pub fn became_needs_you(before: Status, after: Status) -> bool {
    before != Status::NeedsYou && after == Status::NeedsYou
}
