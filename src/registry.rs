//! The Spaces and the Sessions in each of them. Independent of GPUI.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use smol::channel::Receiver;

use crate::config::Agent;
use crate::connection::{self, Connection, Event};
use crate::conversation::{Conversation, Item, Status};
use crate::store::{AcpSession, Record, Store};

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
    /// The process of the Agent. `None` once disconnected, and for a restored Session until
    /// [`Registry::resume`].
    pub connection: Option<Connection>,
    /// `None` until the Agent has one.
    acp: Option<AcpSession>,
    /// What the Store knows it by.
    key: String,
    created: u64,
    changed: u64,
    /// Whether the Store is behind.
    unsaved: bool,
}

impl Session {
    /// Whether it has no Agent running and one can be started to go on with it. One that is neither
    /// this nor connected can only be read.
    pub fn resumable(&self) -> bool {
        self.connection.is_none() && self.acp.as_ref().is_some_and(|acp| acp.loads)
    }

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
    /// How many Sessions were ever opened or restored.
    opened: u64,
    /// Where it outlives the app. Without one it does not.
    store: Option<Store>,
    /// Whether the Store is behind on the Spaces.
    spaces_unsaved: bool,
}

impl Registry {
    /// What `store` has, with no Agent started, and what of it could not be read. Saves go there.
    pub fn load(store: Store) -> (Registry, Vec<String>) {
        let stored = store.load();
        let mut registry = Registry::default();
        for directory in stored.spaces {
            registry.add_space(directory);
        }
        // A Space that `spaces.json` lost comes back with its Sessions.
        registry.spaces_unsaved = false;
        for session in stored.sessions {
            let record = session.record;
            let space = registry.add_space(record.directory);
            registry.opened += 1;
            registry.spaces[space].sessions.push(Session {
                id: SessionId(registry.opened),
                agent: record.agent,
                conversation: Conversation::restored(session.items),
                connection: None,
                acp: record.acp,
                key: session.key,
                created: record.created,
                changed: record.changed,
                unsaved: false,
            });
        }
        registry.store = Some(store);
        (registry, stored.problems)
    }

    /// Writes what changed since the last save, and returns what went wrong. A Session that holds
    /// nothing is not written.
    pub fn save(&mut self) -> Vec<String> {
        let mut problems = Vec::new();
        let Some(store) = &self.store else {
            return problems;
        };
        if self.spaces_unsaved {
            let directories: Vec<&Path> =
                self.spaces.iter().map(|s| s.directory.as_path()).collect();
            match store.save_spaces(&directories) {
                Ok(()) => self.spaces_unsaved = false,
                Err(error) => problems.push(error.to_string()),
            }
        }
        for space in &mut self.spaces {
            for session in &mut space.sessions {
                if !session.unsaved || session.conversation.items().is_empty() {
                    continue;
                }
                let record = Record {
                    directory: space.directory.clone(),
                    agent: session.agent.clone(),
                    acp: session.acp.clone(),
                    title: session.title().map(str::to_owned),
                    status: session.conversation.status(),
                    created: session.created,
                    changed: session.changed,
                };
                match store.save_session(&session.key, &record, session.conversation.items()) {
                    Ok(()) => session.unsaved = false,
                    Err(error) => problems.push(error.to_string()),
                }
            }
        }
        problems
    }

    /// Whether [`Registry::save`] has anything to write.
    pub fn unsaved(&self) -> bool {
        let mut sessions = self.spaces.iter().flat_map(|space| &space.sessions);
        self.store.is_some()
            && (self.spaces_unsaved
                || sessions.any(|s| s.unsaved && !s.conversation.items().is_empty()))
    }

    /// The Session that changed last.
    pub fn latest(&self) -> Option<SessionId> {
        let sessions = self.spaces.iter().flat_map(|space| &space.sessions);
        sessions.max_by_key(|session| session.changed).map(|s| s.id)
    }

    /// Starts `agent` for a restored Session, to go on with it. `None` unless it is
    /// [`Session::resumable`]. The receiver is as that of [`Registry::open_session`].
    pub fn resume(&mut self, id: SessionId, agent: &Agent) -> Option<Receiver<Event>> {
        let (space, session) = self.spaces.iter_mut().find_map(|space| {
            let session = space.sessions.iter_mut().find(|s| s.id == id)?;
            Some((&space.directory, session))
        })?;
        let acp = session.acp.as_ref().filter(|_| session.resumable())?;
        let (connection, events) = connection::resume(agent, space, &session.key, &acp.id);
        session.connection = Some(connection);
        Some(events)
    }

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
            self.spaces_unsaved = true;
            self.spaces.len() - 1
        })
    }

    /// Starts `agent` for a new Session in the Space at `space`. Whoever calls this passes what
    /// the receiver gets to [`Registry::apply`].
    pub fn open_session(&mut self, space: usize, agent: &Agent) -> (SessionId, Receiver<Event>) {
        let space = &mut self.spaces[space];
        self.opened += 1;
        let id = SessionId(self.opened);
        let now = now();
        // Unlike the id, never that of an earlier run, or of another window of the app.
        let key = format!("{now}-{}-{}", std::process::id(), id);
        let (connection, events) = connection::connect(agent, &space.directory, &key);
        space.sessions.push(Session {
            id,
            agent: agent.name.clone(),
            conversation: Conversation::default(),
            connection: Some(connection),
            acp: None,
            key,
            created: now,
            changed: now,
            unsaved: false,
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
        match &event {
            Event::Started(acp) => {
                session.acp = Some(acp.clone());
                session.unsaved = true;
            }
            // Not stored.
            Event::Commands(_) => {}
            _ => {
                session.changed = now();
                session.unsaved = true;
            }
        }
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

/// Milliseconds since the Unix epoch.
fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Whether going from `before` to `after` is what the user is to be told of.
pub fn became_needs_you(before: Status, after: Status) -> bool {
    before != Status::NeedsYou && after == Status::NeedsYou
}
