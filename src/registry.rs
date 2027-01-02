//! The Spaces and the Sessions in each of them. Independent of GPUI.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::DateTime;
use serde::{Deserialize, Serialize};
use smol::channel::Receiver;

use crate::config::Agent;
use crate::connection::{self, Connection, Event, Listed};
use crate::conversation::{Conversation, Item, Status, TurnEnd};
use crate::language::tr;
use crate::prompt::{Composed, Picture, Prompt};
use crate::protocol::{
    Choices, Closing, Ending, Message, PastConversation, ReadOnly, SessionSnapshot, SpaceSnapshot,
};
use crate::queue::Queue;
use crate::screen::{Screen, ScreenUpdate};
use crate::store::{
    AcpSession, AgentDefaults, ModelDefaults, Record, SavedTab, SpaceEntry, SpaceLayout, Store,
};

/// How long the record of a closed Session is kept.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Tells a Session apart from every other one of a [`Registry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(u64);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Tells a Terminal apart. Its numbers are those of [`SessionId`], and none is both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalId(u64);

impl fmt::Display for TerminalId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Tells a Space apart. Unlike the other ids, it is the same after a restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SpaceId(u64);

/// A Terminal of a Space and what it shows: to the Server, what it last told the windows.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Terminal {
    pub id: TerminalId,
    pub screen: Screen,
    /// The one the user gave its tab.
    pub name: Option<String>,
    /// The last one that its shell was seen in, where a restarted Server starts another.
    pub directory: PathBuf,
}

/// What a Space shows as a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tab {
    Terminal(TerminalId),
    Session(SessionId),
}

/// What stands in memory for the items of a Session that only the Store has.
struct Released {
    /// The title of the Session.
    title: Option<String>,
    /// Whether there are any.
    any: bool,
}

pub struct Session {
    pub id: SessionId,
    /// The name of the Agent in `config.toml`.
    pub agent: String,
    /// Without its items while they are `released`.
    pub conversation: Conversation,
    /// Set for a closed Session from its last save until [`Registry::recall`]. Saving it then
    /// leaves the transcript alone.
    released: Option<Released>,
    pub queue: Queue,
    /// Where its Agent works, which need not be the directory of its Space.
    pub directory: PathBuf,
    /// The Session whose Agent started it, which makes this its Child.
    pub parent: Option<SessionId>,
    /// Until the user closes it. A closed one keeps no Agent, and a mirror does not hold it.
    pub open: bool,
    /// Whether its latest turn ended and no `ahi-cli wait` of its Parent has told of it.
    pub untold: bool,
    /// Whether a turn of it ended since this Server started. Not stored.
    pub ended_since_start: bool,
    /// Whether a prompt of the user ever started a turn of it.
    pub prompted: bool,
    /// The Terminal whose tab it takes, for one that a command there opened. While it is open the
    /// Terminal has no tab of its own.
    pub terminal: Option<TerminalId>,
    /// Whether the user is to pick a past conversation for it, as `claude --resume` asks.
    pub picks: bool,
    /// The title it was given, if it was.
    name: Option<String>,
    /// The process of the Agent. `None` once disconnected, and for a restored Session until
    /// [`Registry::resume`].
    pub connection: Option<Connection>,
    /// `None` until the Agent has one.
    acp: Option<AcpSession>,
    /// The model settings its Agent is to hold: the Agent Model Defaults it was opened with, until
    /// the Agent confirms its own. Empty in a mirror.
    settings: ModelDefaults,
    /// The Role its Agent is to have. With one, `settings` holds only what was asked for, as the
    /// Role says the rest. `None` in a mirror.
    role: Option<String>,
    /// What the Store and `ahi-cli` know it by, the same in every run. Empty in a mirror.
    key: String,
    /// That of `parent`. Empty in a mirror.
    parent_key: Option<String>,
    created: u64,
    changed: u64,
    /// Whether the Store is behind.
    unsaved: bool,
    /// Whether the Store has a record of it.
    recorded: bool,
    /// Why it takes no prompt, as the Server told the window. The Server itself does not set it.
    pub read_only: Option<ReadOnly>,
    /// Where its tab stands: its number, or that of the Session it was resumed in place of.
    pub place: u64,
}

impl Session {
    /// An open one with nothing in it, no Agent and no Parent, in a tab of its own.
    fn new(id: SessionId, agent: String, directory: PathBuf) -> Session {
        Session {
            id,
            agent,
            conversation: Conversation::default(),
            released: None,
            queue: Queue::default(),
            directory,
            parent: None,
            open: true,
            untold: false,
            ended_since_start: false,
            prompted: false,
            terminal: None,
            picks: false,
            name: None,
            connection: None,
            acp: None,
            settings: Vec::new(),
            role: None,
            key: String::new(),
            parent_key: None,
            created: 0,
            changed: 0,
            unsaved: false,
            recorded: false,
            read_only: None,
            place: id.0,
        }
    }

    /// The Status to show: that of its conversation, but a Child whose Agent has work in the
    /// background is working until that is over, unless it needs the user.
    pub fn status(&self) -> Status {
        let background = self.parent.is_some() && self.conversation.background_work();
        match self.conversation.status() {
            Status::Done | Status::Idle if background => Status::Working,
            status => status,
        }
    }

    /// Marks a turn that has just ended as one that its Parent has yet to be told of.
    fn note_end(&mut self, was_in_turn: bool) {
        if was_in_turn && self.conversation.turn_end.is_some() {
            self.untold = true;
            self.ended_since_start = true;
        }
    }

    /// Whether it holds anything to store, or has a record that is to follow it.
    fn worth_saving(&self) -> bool {
        self.recorded || self.has_items() || !self.queue.prompts.is_empty()
    }

    /// Whether anything is in its conversation, in memory or only in the Store.
    fn has_items(&self) -> bool {
        match &self.released {
            Some(released) => released.any,
            None => !self.conversation.items().is_empty(),
        }
    }

    /// Leaves its items to the Store, which has them all.
    fn release(&mut self) {
        self.released = Some(Released {
            title: self.title().map(str::to_owned),
            any: self.has_items(),
        });
        self.conversation.release();
    }

    /// Whether it has no Agent running and one can be started to go on with it: to load its
    /// session, or to make the one that none ever made. One that is neither this nor connected can
    /// only be read.
    pub fn resumable(&self) -> bool {
        self.open && self.connection.is_none() && self.acp.as_ref().is_none_or(|acp| acp.loads)
    }

    /// Whether it is the conversation that `agent` knows as `conversation`.
    fn is_of(&self, agent: &str, conversation: &str) -> bool {
        let acp = self.acp.as_ref();
        self.agent == agent && acp.is_some_and(|acp| acp.id == conversation)
    }

    /// Whether [`Registry::resume`] is to read its history from the Agent.
    pub fn unread(&self) -> bool {
        self.acp.as_ref().is_some_and(|acp| acp.unread)
    }

    /// Why a window is to take no prompt for it. `agents` are those of `config.toml`.
    pub fn read_only(&self, agents: &[Agent]) -> Option<ReadOnly> {
        if self.connection.is_some() {
            None
        } else if !agents.iter().any(|agent| agent.name == self.agent) {
            Some(ReadOnly::NoSuchAgent)
        } else if !self.resumable() {
            Some(ReadOnly::AgentCannotContinue)
        } else {
            None
        }
    }

    /// As a window is to hold it.
    pub fn snapshot(&self, read_only: Option<ReadOnly>) -> SessionSnapshot {
        SessionSnapshot {
            id: self.id,
            agent: self.agent.clone(),
            conversation: self.conversation.clone(),
            queue: self.queue.clone(),
            directory: self.directory.clone(),
            parent: self.parent,
            name: self.name.clone(),
            changed: self.changed,
            place: self.place,
            terminal: self.terminal,
            picks: self.picks,
            read_only,
        }
    }

    /// The one it was given, else the first line of the first prompt. `None` before there is
    /// either.
    pub fn title(&self) -> Option<&str> {
        self.name.as_deref().or_else(|| {
            if let Some(released) = &self.released {
                return released.title.as_deref();
            }
            self.conversation
                .items()
                .iter()
                .find_map(|item| match item {
                    Item::User(prompt) => prompt.headline(),
                    _ => None,
                })
        })
    }
}

/// What a [`Message`] changed that a window has to act on.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    SpaceAdded {
        space: SpaceId,
        /// Whether this window asked for it.
        yours: bool,
    },
    SessionOpened {
        session: SessionId,
        /// Whether this window asked for it.
        yours: bool,
    },
    TerminalOpened {
        terminal: TerminalId,
        /// Whether this window asked for it.
        yours: bool,
    },
    /// The mirror no longer holds the Session or the Terminal, which was in the Space of `space`.
    TabClosed {
        tab: Tab,
        space: SpaceId,
        /// Where its tab stood, for [`Space::tab_beside`].
        place: u64,
    },
    /// What this window asked to close would end an Agent at work or a program.
    Busy {
        closing: Closing,
        agent: bool,
        program: bool,
    },
    /// The text that this window asked of the Terminal.
    Copied {
        terminal: TerminalId,
        text: String,
    },
    /// What this window asked to list for the Session.
    Conversations {
        session: SessionId,
        conversations: Vec<PastConversation>,
        problem: Option<String>,
    },
    /// The conversation that this window chose is open in this Session.
    Resumed(SessionId),
    /// The Session came to need the user.
    NeedsYou(SessionId),
    /// See [`Message::TurnOver`].
    TurnOver {
        session: SessionId,
        failed: bool,
    },
    Problem(String),
    /// A prompt for the input of this window: one that the Server did not take, or a Queued Prompt
    /// to edit.
    Unsent {
        session: SessionId,
        prompt: Composed,
    },
    /// An image that this window asked for.
    Image {
        session: SessionId,
        file: String,
        picture: Option<Picture>,
    },
}

pub struct Space {
    pub id: SpaceId,
    /// Where its first tab now is, or where the last one was.
    pub directory: PathBuf,
    /// Whether that is the home directory of the Server.
    pub home: bool,
    /// Added, and yet to get its first tab: open, unlike one whose tabs were all closed.
    awaits_tab: bool,
    pub sessions: Vec<Session>,
    pub terminals: Vec<Terminal>,
}

impl Space {
    /// What it is called: `~` at home, else the name of its directory.
    pub fn name(&self) -> String {
        if self.home {
            return "~".to_owned();
        }
        let name = self.directory.file_name();
        let name = name.unwrap_or(self.directory.as_os_str());
        name.to_string_lossy().into_owned()
    }

    /// Where the tab is: where the Agent of its Session works, or its shell was last seen.
    pub(crate) fn directory_of(&self, tab: Tab) -> Option<&Path> {
        let session = match tab {
            Tab::Session(id) => self.sessions.iter().find(|s| s.id == id),
            Tab::Terminal(id) => self.cover(id),
        };
        if let Some(session) = session {
            return Some(&session.directory);
        }
        let mut terminals = self.terminals.iter();
        let terminal = terminals.find(|t| Tab::Terminal(t.id) == tab);
        terminal.map(|terminal| terminal.directory.as_path())
    }

    /// Its Terminals and its Sessions of no Parent that is there, in the order of their places:
    /// the oldest first, but a resumed one where the Session that it took over from was.
    pub fn tabs(&self) -> Vec<Tab> {
        let mut tabs: Vec<Tab> = self.unordered_tabs().collect();
        tabs.sort_by_key(|&tab| self.place(tab));
        tabs
    }

    fn unordered_tabs(&self) -> impl Iterator<Item = Tab> {
        let sessions = self.sessions.iter();
        let sessions = sessions.filter(|session| session.open && self.is_root(session));
        let sessions = sessions.map(|session| Tab::Session(session.id));
        let shown = self.terminals.iter().filter(|t| self.cover(t.id).is_none());
        sessions.chain(shown.map(|t| Tab::Terminal(t.id)))
    }

    /// Whether the Session is no Child. One whose Parent is lost stands on its own.
    fn is_root(&self, session: &Session) -> bool {
        !self.sessions.iter().any(|s| Some(s.id) == session.parent)
    }

    /// The open Session that takes the tab of the Terminal.
    pub fn cover(&self, terminal: TerminalId) -> Option<&Session> {
        let mut sessions = self.sessions.iter();
        sessions.find(|s| s.open && s.terminal == Some(terminal))
    }

    /// Where `tab` stands: the number of its Terminal, or the place of its Session.
    fn place(&self, tab: Tab) -> u64 {
        match tab {
            Tab::Terminal(id) => id.0,
            Tab::Session(id) => {
                let session = self.sessions.iter().find(|s| s.id == id);
                session.map_or(id.0, |session| session.place)
            }
        }
    }

    /// The tab to show once the one at `closed` is gone: the Terminal that it took the place of,
    /// else the one before it, else the first.
    pub fn tab_beside(&self, closed: u64) -> Option<Tab> {
        let tabs = self.tabs();
        let before = tabs.iter().rev().find(|&&tab| self.place(tab) <= closed);
        before.or(tabs.first()).copied()
    }

    /// Whether `tab` is one of its Terminals or Sessions.
    pub fn holds(&self, tab: Tab) -> bool {
        match tab {
            Tab::Terminal(id) => self.terminals.iter().any(|t| t.id == id),
            Tab::Session(id) => self.sessions.iter().any(|s| s.id == id),
        }
    }

    /// The Sessions, each followed by its Children, and by how many Parents each is under.
    pub fn tree(&self) -> Vec<(usize, &Session)> {
        let mut tree = Vec::with_capacity(self.sessions.len());
        for root in self.sessions.iter().filter(|s| self.is_root(s)) {
            self.branch(root, 0, &mut tree);
        }
        tree
    }

    /// The Status of `of` and all below it that the user is to see first.
    pub fn most_urgent_status(&self, of: &Session) -> Status {
        let mut tree = Vec::new();
        self.branch(of, 0, &mut tree);
        let tree = tree.into_iter().map(|(_, session)| session);
        most_urgent(tree).expect("`of` is in its own tree")
    }

    /// The Status of all its Sessions that the user is to see first. `None` without any.
    pub fn status(&self) -> Option<Status> {
        most_urgent(&self.sessions)
    }

    /// What choosing it shows: the latest of its open Sessions, else its last Terminal.
    pub fn shown_tab(&self) -> Option<Tab> {
        let open = self.sessions.iter().filter(|session| session.open);
        let latest = open.max_by_key(|session| session.changed);
        let latest = latest.map(|session| Tab::Session(session.id));
        latest.or_else(|| self.tabs().last().copied())
    }

    /// Whether `of` or one below it is at work, which closing it would end.
    pub fn busy(&self, of: &Session) -> bool {
        let mut tree = Vec::new();
        self.branch(of, 0, &mut tree);
        let mut statuses = tree.iter().map(|(_, s)| s.status());
        statuses.any(Status::at_work)
    }

    fn branch<'a>(&'a self, of: &'a Session, depth: usize, tree: &mut Vec<(usize, &'a Session)>) {
        tree.push((depth, of));
        let children = self.sessions.iter().filter(|s| s.parent == Some(of.id));
        for child in children {
            self.branch(child, depth + 1, tree);
        }
    }
}

/// The Status of `sessions` that the user is to see first: needs you, then done, then working,
/// then idle.
fn most_urgent<'a>(sessions: impl IntoIterator<Item = &'a Session>) -> Option<Status> {
    let statuses = sessions.into_iter().map(Session::status);
    statuses.max_by_key(|status| match status {
        Status::NeedsYou => 3,
        Status::Done => 2,
        Status::Working => 1,
        Status::Idle => 0,
    })
}

#[derive(Default)]
pub struct Registry {
    spaces: Vec<Space>,
    /// How many Sessions were ever opened or restored.
    opened: u64,
    /// The greatest id that a Space had.
    last_space: u64,
    /// Where it outlives the app. Without one it does not.
    store: Option<Store>,
    agent_defaults: AgentDefaults,
    /// Whether the Store is behind on the Spaces.
    spaces_unsaved: bool,
    /// The tabs as the Store last took them.
    saved_layout: Vec<SpaceLayout>,
    /// What could not be read of the items taken from the Store since the last save, which tells.
    damaged: Vec<String>,
    /// Of a mirror: see [`Registry::refused`].
    refused: Option<String>,
}

impl Registry {
    /// What `store` has, with no Agent started, and what of it could not be read. Saves go there.
    pub fn load(store: Store) -> (Registry, Vec<String>) {
        let stored = store.load();
        let mut registry = Registry::default();
        // Ahead of any that is given to one stored without, so that none gets the id of another.
        let ids = stored.spaces.iter().map(|space| space.id);
        let ids = ids.chain(stored.layout.iter().map(|layout| layout.space));
        let ids = ids.chain(stored.sessions.iter().map(|session| session.record.space));
        registry.last_space = ids.flatten().map(|id| id.0).max().unwrap_or(0);
        // The ids that it is yet to keep are to be saved.
        let unnamed = stored.spaces.iter().any(|space| space.id.is_none());
        for space in stored.spaces {
            registry.restore_space(space.id, space.directory);
        }
        // A Space that `spaces.json` lost comes back with its Sessions.
        registry.spaces_unsaved = unnamed;
        for session in stored.sessions {
            let record = session.record;
            let directory = record
                .working_directory
                .unwrap_or_else(|| record.directory.clone());
            // One stored without is to be written with it, before the Space can move.
            let unsaved = record.space.is_none();
            let space = registry.restore_space(record.space, record.directory);
            registry.opened += 1;
            let id = SessionId(registry.opened);
            // Stored in a turn that no one saw end: the Server stopped or was killed in it. One with
            // an end has work in the background, and an unread one was reading its history.
            let cut_off = record.status.at_work()
                && record.turn_end.is_none()
                && !record.acp.as_ref().is_some_and(|acp| acp.unread);
            // Also that of a Server that was killed in a turn: nothing goes out by itself.
            let mut queue = record.queue;
            queue.hold();
            let released = session.items.is_none().then(|| Released {
                title: record.title,
                any: store.has_items(&session.key),
            });
            registry.spaces[space].sessions.push(Session {
                queue,
                recorded: true,
                released,
                conversation: {
                    let mut c = Conversation::restored(session.items.unwrap_or_default());
                    c.tokens = record.tokens;
                    c.takes_images = record.takes_images;
                    c.set_unseen(record.status == Status::Done);
                    c.turn_end = record.turn_end.or(cut_off.then_some(TurnEnd::Cancelled));
                    c
                },
                open: record.open,
                untold: record.untold || cut_off,
                prompted: record.prompted,
                parent_key: record.parent,
                name: record.name,
                acp: record.acp,
                settings: record.settings,
                role: record.role,
                key: session.key,
                created: record.created,
                changed: record.changed,
                unsaved,
                ..Session::new(id, record.agent, directory)
            });
        }
        registry.link_parents();
        registry.lay_out(stored.layout);
        registry.store = Some(store);
        registry.agent_defaults = stored.agent_defaults;
        (registry, stored.problems)
    }

    /// Puts the restored Sessions in the tabs that `layout` has, with a Terminal, whose shell is
    /// yet to be started, wherever there was one.
    fn lay_out(&mut self, layout: Vec<SpaceLayout>) {
        for saved in layout {
            let space = self.restore_space(saved.space, saved.directory);
            for tab in saved.tabs {
                // The places of the tabs are numbers of the ids, which count up.
                self.opened += 1;
                let (terminal, key) = match tab {
                    SavedTab::Terminal {
                        directory,
                        name,
                        session,
                    } => {
                        let id = TerminalId(self.opened);
                        self.spaces[space].terminals.push(Terminal {
                            id,
                            screen: Screen::default(),
                            name,
                            directory,
                        });
                        (Some(id), session)
                    }
                    SavedTab::Session(key) => (None, Some(key)),
                };
                let mut sessions = self.spaces[space].sessions.iter_mut();
                // One that held nothing when the Server ended has no record.
                let session = sessions.find(|s| s.open && Some(&s.key) == key.as_ref());
                if let Some(session) = session {
                    session.terminal = terminal;
                    session.place = self.opened;
                }
            }
        }
    }

    /// The tabs of all Spaces, as the Store is to keep them.
    fn layout(&self) -> Vec<SpaceLayout> {
        let saved = |space: &Space, tab: Tab| {
            let (terminal, session) = match tab {
                Tab::Terminal(id) => (Some(id), None),
                Tab::Session(id) => {
                    let session = space.sessions.iter().find(|s| s.id == id)?;
                    (session.terminal, Some(session))
                }
            };
            let session = session.map(|session| session.key.clone());
            let terminal = terminal.and_then(|id| space.terminals.iter().find(|t| t.id == id));
            match terminal {
                Some(terminal) => Some(SavedTab::Terminal {
                    directory: terminal.directory.clone(),
                    name: terminal.name.clone(),
                    session,
                }),
                None => session.map(SavedTab::Session),
            }
        };
        let spaces = self.spaces.iter().map(|space| SpaceLayout {
            space: Some(space.id),
            directory: space.directory.clone(),
            tabs: space
                .tabs()
                .into_iter()
                .filter_map(|tab| saved(space, tab))
                .collect(),
        });
        spaces.filter(|space| !space.tabs.is_empty()).collect()
    }

    /// Gives each restored Child the id that its Parent has in this run.
    fn link_parents(&mut self) {
        let sessions = self.spaces.iter().flat_map(|space| &space.sessions);
        let ids: HashMap<String, SessionId> = sessions.map(|s| (s.key.clone(), s.id)).collect();
        for session in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            let parent = session.parent_key.as_ref();
            session.parent = parent.and_then(|key| ids.get(key).copied());
        }
    }

    /// A window's copy of what the Server holds, with no Agent and no Store of its own.
    pub fn mirror(spaces: Vec<SpaceSnapshot>) -> Registry {
        let mut registry = Registry::default();
        for space in spaces {
            let at = registry.mirror_space(space.id, space.directory, space.home);
            registry.spaces[at].terminals = space.terminals;
            for session in space.sessions {
                registry.insert(at, session);
            }
        }
        registry
    }

    /// The open Sessions of all Spaces, for a window that attaches. `agents` are those of
    /// `config.toml`.
    pub fn snapshot(&self, agents: &[Agent]) -> Vec<SpaceSnapshot> {
        self.spaces
            .iter()
            .map(|space| SpaceSnapshot {
                id: space.id,
                directory: space.directory.clone(),
                home: space.home,
                sessions: space
                    .sessions
                    .iter()
                    .filter(|session| session.open)
                    .map(|session| session.snapshot(session.read_only(agents)))
                    .collect(),
                terminals: space.terminals.clone(),
            })
            .collect()
    }

    /// Changes a mirror as the Server says.
    pub fn follow(&mut self, message: Message) -> Change {
        match message {
            // Only for attaching.
            Message::Hello { .. } | Message::Snapshot(_) => Change::Nothing,
            Message::SpaceAdded {
                space,
                directory,
                home,
                yours,
            } => {
                self.mirror_space(space, directory, home);
                if yours {
                    self.refused = None;
                }
                Change::SpaceAdded { space, yours }
            }
            Message::SpaceMoved {
                space,
                directory,
                home,
            } => {
                if let Some(at) = self.index(space) {
                    self.spaces[at].directory = directory;
                    self.spaces[at].home = home;
                }
                Change::Nothing
            }
            Message::SessionOpened {
                space,
                session,
                yours,
            } => {
                let id = session.id;
                // The Server tells of a Space ahead of what is in it.
                if let Some(at) = self.index(space) {
                    self.insert(at, session);
                }
                Change::SessionOpened { session: id, yours }
            }
            Message::SessionClosed { session } => self.remove(Tab::Session(session)),
            Message::TerminalOpened {
                space,
                terminal,
                yours,
            } => {
                let id = terminal.id;
                if let Some(at) = self.index(space) {
                    self.spaces[at].terminals.push(terminal);
                }
                // A new Space is not announced as `yours`, its first shell is.
                if yours {
                    self.refused = None;
                }
                Change::TerminalOpened {
                    terminal: id,
                    yours,
                }
            }
            Message::Renamed { tab, name } => {
                self.rename(tab, name);
                Change::Nothing
            }
            Message::TerminalScreen { terminal, update } => {
                if let Some(terminal) = self.terminal_mut(terminal) {
                    terminal.screen.apply(update);
                }
                Change::Nothing
            }
            Message::Copied { terminal, text } => Change::Copied { terminal, text },
            Message::Busy {
                closing,
                agent,
                program,
            } => Change::Busy {
                closing,
                agent,
                program,
            },
            Message::TerminalClosed { terminal } => self.remove(Tab::Terminal(terminal)),
            Message::Event { session, event } => {
                if self.apply(session, event) {
                    Change::NeedsYou(session)
                } else {
                    Change::Nothing
                }
            }
            Message::TurnOver { session, failed } => Change::TurnOver { session, failed },
            Message::Queue { session, queue } => {
                if let Some(session) = self.session_mut(session) {
                    session.queue = queue;
                }
                Change::Nothing
            }
            Message::Problem(problem) => Change::Problem(problem),
            Message::Unsent { session, prompt } => Change::Unsent { session, prompt },
            Message::Image {
                session,
                file,
                picture,
            } => Change::Image {
                session,
                file,
                picture,
            },
            Message::Conversations {
                session,
                conversations,
                problem,
            } => Change::Conversations {
                session,
                conversations,
                problem,
            },
            Message::Resumed { session } => Change::Resumed(session),
            // Only for `ahi-cli`.
            Message::Started { .. }
            | Message::Sent { .. }
            | Message::Waited(_)
            | Message::Answered(_)
            | Message::Ended
            | Message::Declined => Change::Nothing,
            Message::Refused(why) => {
                self.refused = Some(why);
                Change::Nothing
            }
        }
    }

    /// Takes `tab` out of a mirror.
    fn remove(&mut self, tab: Tab) -> Change {
        let Some(space) = self.spaces.iter_mut().find(|space| space.holds(tab)) else {
            return Change::Nothing;
        };
        let place = space.place(tab);
        match tab {
            Tab::Terminal(id) => space.terminals.retain(|t| t.id != id),
            Tab::Session(id) => space.sessions.retain(|s| s.id != id),
        }
        Change::TabClosed {
            tab,
            space: space.id,
            place,
        }
    }

    /// Closes every turn of a mirror: the Server, and with it every Agent, is gone.
    pub fn close_turns(&mut self) {
        for session in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            session.conversation.close();
        }
    }

    fn insert(&mut self, space: usize, session: SessionSnapshot) {
        self.spaces[space].sessions.push(Session {
            conversation: session.conversation,
            queue: session.queue,
            parent: session.parent,
            terminal: session.terminal,
            picks: session.picks,
            name: session.name,
            changed: session.changed,
            place: session.place,
            read_only: session.read_only,
            ..Session::new(session.id, session.agent, session.directory)
        });
    }

    /// Writes what changed since the last save, and returns what went wrong. A Session that holds
    /// nothing is not written. A closed one that is written keeps its items in the Store alone.
    pub fn save(&mut self) -> Vec<String> {
        let mut problems = std::mem::take(&mut self.damaged);
        let Some(store) = &self.store else {
            return problems;
        };
        if self.spaces_unsaved {
            let spaces = self.spaces.iter().map(|space| SpaceEntry {
                id: Some(space.id),
                directory: space.directory.clone(),
            });
            match store.save_spaces(&spaces.collect::<Vec<_>>()) {
                Ok(()) => self.spaces_unsaved = false,
                Err(error) => problems.push(error.to_string()),
            }
        }
        for space in &mut self.spaces {
            for session in &mut space.sessions {
                if !session.unsaved || !session.worth_saving() {
                    continue;
                }
                let record = Record {
                    tokens: session.conversation.tokens.clone(),
                    space: Some(space.id),
                    directory: space.directory.clone(),
                    working_directory: Some(session.directory.clone()),
                    parent: session.parent_key.clone(),
                    name: session.name.clone(),
                    agent: session.agent.clone(),
                    acp: session.acp.clone(),
                    settings: session.settings.clone(),
                    role: session.role.clone(),
                    title: session.title().map(str::to_owned),
                    status: session.status(),
                    open: session.open,
                    turn_end: session.conversation.turn_end.clone(),
                    untold: session.untold,
                    prompted: session.prompted,
                    takes_images: session.conversation.takes_images,
                    queue: session.queue.clone(),
                    created: session.created,
                    changed: session.changed,
                };
                let saved = if session.released.is_some() {
                    store.save_record(&session.key, &record)
                } else {
                    let (items, saved) = session.conversation.to_save();
                    store.save_session(&session.key, &record, items, saved)
                };
                match saved {
                    Ok(()) => {
                        session.unsaved = false;
                        session.recorded = true;
                        if !session.open && session.released.is_none() {
                            session.release();
                        }
                    }
                    Err(error) => problems.push(error.to_string()),
                }
            }
        }
        // After the records, which it names.
        let layout = self.layout();
        if layout != self.saved_layout {
            match store.save_layout(&layout) {
                Ok(()) => self.saved_layout = layout,
                Err(error) => problems.push(error.to_string()),
            }
        }
        problems
    }

    /// Removes, with its records, every tree of a Session and all below it in which each was
    /// closed and last saved more than [`KEPT`] before `now`, and returns what went wrong. The
    /// conversation that the Agent keeps is not touched.
    pub fn remove_long_closed(&mut self, now: SystemTime) -> Vec<String> {
        let mut problems = Vec::new();
        let Some(store) = &self.store else {
            return problems;
        };
        // Not by `changed`, which closing leaves as it was.
        let long_closed = |session: &Session| {
            let saved = store.saved_at(&session.key).ok();
            let age = saved.and_then(|saved| now.duration_since(saved).ok());
            !session.open && !session.unsaved && age.is_some_and(|age| age > KEPT)
        };
        // How many Parents the Session is under, and the topmost of them.
        let above = |id| {
            let held = self
                .ancestors(id)
                .take_while(|&id| self.session(id).is_some());
            held.fold((0, id), |(depth, _), parent| (depth + 1, parent))
        };
        let mut kept: HashSet<SessionId> = self
            .sessions()
            .filter(|session| !long_closed(session))
            .map(|session| above(session.id).1)
            .collect();
        let mut old: Vec<(usize, SessionId, SessionId, String)> = self
            .sessions()
            .map(|session| {
                let (depth, top) = above(session.id);
                (depth, top, session.id, session.key.clone())
            })
            .filter(|(_, top, ..)| !kept.contains(top))
            .collect();
        // Children before their Parent.
        old.sort_by_key(|&(depth, ..)| Reverse(depth));
        for (_, top, id, key) in old {
            // One that stays keeps what is above it.
            if kept.contains(&top) {
                continue;
            }
            match store.remove_session(&key) {
                Ok(()) => {
                    for space in &mut self.spaces {
                        space.sessions.retain(|session| session.id != id);
                    }
                }
                Err(error) => {
                    problems.push(error.to_string());
                    kept.insert(top);
                }
            }
        }
        problems
    }

    pub(crate) fn set_agent_defaults(
        &mut self,
        agent: &str,
        settings: Option<ModelDefaults>,
    ) -> std::io::Result<()> {
        let mut defaults = self.agent_defaults.clone();
        if let Some(settings) = settings {
            defaults.insert(agent.to_owned(), settings);
        } else if defaults.remove(agent).is_none() {
            return Ok(());
        }
        self.store
            .as_ref()
            .expect("only the Server sets defaults")
            .save_agent_defaults(&defaults)?;
        self.agent_defaults = defaults;
        Ok(())
    }

    /// Whether [`Registry::save`] has anything to write.
    pub fn unsaved(&self) -> bool {
        let mut sessions = self.spaces.iter().flat_map(|space| &space.sessions);
        self.store.is_some()
            && (self.spaces_unsaved
                || !self.damaged.is_empty()
                || sessions.any(|s| s.unsaved && s.worth_saving())
                || self.layout() != self.saved_layout)
    }

    /// What stopping the Server that holds this would end. A turn is open whether or not it waits
    /// for the user.
    pub fn ending(&self) -> Ending {
        let open: Vec<&Session> = self.sessions().filter(|session| session.open).collect();
        let working = open.iter().filter(|s| s.status().at_work());
        Ending {
            working: working.count(),
            sessions: open.len(),
            shells: self.spaces.iter().map(|space| space.terminals.len()).sum(),
        }
    }

    /// The Session that changed last.
    pub fn latest(&self) -> Option<SessionId> {
        let sessions = self.spaces.iter().flat_map(|space| &space.sessions);
        sessions.max_by_key(|session| session.changed).map(|s| s.id)
    }

    /// Starts `agent` for a restored Session, to go on with it. `None` unless it is
    /// [`Session::resumable`]. The receiver is as that of [`Registry::open_session`].
    pub fn resume(&mut self, id: SessionId, agent: &Agent) -> Option<Receiver<Event>> {
        let session = self.session_mut(id)?;
        if !session.resumable() {
            return None;
        }
        let (directory, key) = (&session.directory, &session.key);
        let settings = session.settings.clone();
        let role = session.role.clone();
        let (connection, events) = match &session.acp {
            Some(acp) if acp.unread => connection::load(agent, directory, key, &acp.id, settings),
            Some(acp) => connection::resume(agent, directory, key, &acp.id, settings, role),
            None => {
                let choices = Choices {
                    role,
                    ..Choices::default()
                };
                connection::connect(agent, directory, key, settings, choices)
            }
        };
        session.connection = Some(connection);
        // The Agent that starts says anew.
        session.conversation.takes_images = None;
        Some(events)
    }

    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    pub fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.iter().find(|space| space.id == id)
    }

    fn index(&self, id: SpaceId) -> Option<usize> {
        self.spaces.iter().position(|space| space.id == id)
    }

    /// The oldest open Space that is now in `directory`, else a new one. One whose tabs were all
    /// closed is not open.
    pub fn find_or_add_space(&mut self, directory: PathBuf) -> SpaceId {
        let mut spaces = self.spaces.iter();
        let open = spaces.find(|s| {
            (s.awaits_tab || !s.tabs().is_empty()) && same_directory(&s.directory, &directory)
        });
        let found = open.map(|space| space.id);
        found.unwrap_or_else(|| {
            let id = self.new_space(directory);
            let at = self.index(id).expect("just added");
            self.spaces[at].awaits_tab = true;
            id
        })
    }

    /// Notes that the user closed the Space, which may have had no tab yet.
    pub(crate) fn abandon_space(&mut self, id: SpaceId) {
        if let Some(at) = self.index(id) {
            self.spaces[at].awaits_tab = false;
        }
    }

    /// Has each Space be where its first tab is, and returns those that moved.
    pub(crate) fn follow_first_tabs(&mut self) -> Vec<SpaceId> {
        let mut moved = Vec::new();
        for space in &mut self.spaces {
            let first = space.unordered_tabs().min_by_key(|&tab| space.place(tab));
            let Some(first) = first.and_then(|tab| space.directory_of(tab)) else {
                continue;
            };
            let first = (first != space.directory).then(|| first.to_owned());
            space.awaits_tab = false;
            if let Some(directory) = first {
                space.home = is_home(&directory);
                space.directory = directory;
                self.spaces_unsaved = true;
                moved.push(space.id);
            }
        }
        moved
    }

    /// A new Space in `directory`, whatever others are there.
    pub fn new_space(&mut self, directory: PathBuf) -> SpaceId {
        let id = SpaceId(self.last_space + 1);
        let home = is_home(&directory);
        self.mirror_space(id, directory, home);
        self.spaces_unsaved = true;
        id
    }

    /// Takes out a Space that holds nothing, and so was told to no window.
    pub(crate) fn discard_space(&mut self, id: SpaceId) {
        self.spaces.retain(|space| space.id != id);
        self.spaces_unsaved = true;
    }

    /// The index of the Space of `id`, which is added unless it is there already.
    fn mirror_space(&mut self, id: SpaceId, directory: PathBuf, home: bool) -> usize {
        self.index(id).unwrap_or_else(|| {
            self.last_space = self.last_space.max(id.0);
            self.spaces.push(Space {
                id,
                directory,
                home,
                awaits_tab: false,
                sessions: Vec::new(),
                terminals: Vec::new(),
            });
            self.spaces.len() - 1
        })
    }

    /// The index of the Space that a stored file names by `id`. One of before there were ids names
    /// the only Space that its directory had.
    fn restore_space(&mut self, id: Option<SpaceId>, directory: PathBuf) -> usize {
        let id = id.unwrap_or_else(|| {
            let mut spaces = self.spaces.iter();
            let found = spaces.find(|space| space.directory == directory);
            let found = found.map(|space| space.id);
            found.unwrap_or_else(|| self.new_space(directory.clone()))
        });
        let home = is_home(&directory);
        self.mirror_space(id, directory, home)
    }

    /// Starts `agent` for a new Session in the Space of `space`, which is there, as for all that
    /// opens into one. Whoever calls this passes what the receiver gets to [`Registry::apply`].
    pub fn open_session(&mut self, space: SpaceId, agent: &Agent) -> (SessionId, Receiver<Event>) {
        let directory = self.space(space).expect("it is there").directory.clone();
        let settings = self.defaults_of(agent, None);
        self.open(
            space,
            agent,
            directory,
            None,
            None,
            settings,
            Choices::default(),
        )
    }

    /// As [`Registry::open_session`], for a Child of `parent`, which is in the Space of that and
    /// works in `directory`. `None` when there is no such Parent.
    pub fn open_child(
        &mut self,
        parent: SessionId,
        agent: &Agent,
        directory: PathBuf,
        name: Option<String>,
        choices: Choices,
    ) -> Option<(SessionId, Receiver<Event>)> {
        let space = self.space_of(parent)?.id;
        let settings = self.defaults_of(agent, None);
        let parent = Some(parent);
        Some(self.open(space, agent, directory, parent, name, settings, choices))
    }

    /// As [`Registry::open_session`], for one that a command asks for: it works in `directory`,
    /// with `model` in place of the default one.
    pub fn open_in(
        &mut self,
        space: SpaceId,
        agent: &Agent,
        directory: PathBuf,
        model: Option<String>,
    ) -> (SessionId, Receiver<Event>) {
        let settings = self.defaults_of(agent, model);
        self.open(
            space,
            agent,
            directory,
            None,
            None,
            settings,
            Choices::default(),
        )
    }

    /// As [`Registry::open_session`], for one to take the place of the Session of `id`, which is
    /// there: in its Space and its tab, with its directory, model settings and Role, and `model`
    /// in place of theirs if there is one.
    pub fn open_like(
        &mut self,
        id: SessionId,
        agent: &Agent,
        model: Option<String>,
    ) -> (SessionId, Receiver<Event>) {
        let space = self.space_of(id).expect("it is there").id;
        let session = self.session(id).expect("it is there");
        let (directory, place) = (session.directory.clone(), session.place);
        let (mut settings, role) = (session.settings.clone(), session.role.clone());
        if let Some(model) = model {
            choose_model(&mut settings, model);
        }
        let choices = Choices {
            role,
            ..Choices::default()
        };
        let (id, events) = self.open(space, agent, directory, None, None, settings, choices);
        self.session_mut(id).expect("just opened").place = place;
        (id, events)
    }

    /// The Agent Model Defaults of `agent`, with `model` in place of theirs if there is one.
    fn defaults_of(&self, agent: &Agent, model: Option<String>) -> ModelDefaults {
        let defaults = self.agent_defaults.get(&agent.name);
        let mut defaults = defaults.cloned().unwrap_or_default();
        if let Some(model) = model {
            choose_model(&mut defaults, model);
        }
        defaults
    }

    fn open(
        &mut self,
        space: SpaceId,
        agent: &Agent,
        directory: PathBuf,
        parent: Option<SessionId>,
        name: Option<String>,
        settings: ModelDefaults,
        choices: Choices,
    ) -> (SessionId, Receiver<Event>) {
        let parent_key = parent.and_then(|id| self.key(id)).map(str::to_owned);
        let (id, now, key) = self.next_session();
        let at = self.index(space).expect("it is there");
        let space = &mut self.spaces[at];
        let role = choices.role.clone();
        let (connection, events) =
            connection::connect(agent, &directory, &key, settings.clone(), choices);
        space.sessions.push(Session {
            parent,
            parent_key,
            name,
            connection: Some(connection),
            settings,
            role,
            key,
            created: now,
            changed: now,
            ..Session::new(id, agent.name.clone(), directory)
        });
        (id, events)
    }

    /// Has the Session, which no window holds yet, take the tab of the Terminal, in the Space of
    /// that.
    pub fn take_over(&mut self, id: SessionId, terminal: TerminalId) {
        let tab = Tab::Terminal(terminal);
        let Some(to) = self.space_holding(tab).map(|space| space.id) else {
            return;
        };
        let Some(session) = self.move_to(id, to) else {
            return;
        };
        session.terminal = Some(terminal);
        session.place = terminal.0;
        session.parent = None;
        session.parent_key = None;
        session.unsaved = true;
    }

    /// Moves the Session, which no window holds, to the Space of `space`.
    fn move_to(&mut self, id: SessionId, space: SpaceId) -> Option<&mut Session> {
        let to = self.index(space)?;
        let session = self.spaces.iter_mut().find_map(|space| {
            let at = space.sessions.iter().position(|s| s.id == id)?;
            Some(space.sessions.remove(at))
        })?;
        self.spaces[to].sessions.push(session);
        self.spaces[to].sessions.last_mut()
    }

    /// Takes the items of a closed Session back from the Store, for it to be opened again. Fails,
    /// and leaves them there, when they cannot be read.
    pub fn recall(&mut self, id: SessionId) -> Result<(), String> {
        let released = self.session(id).filter(|s| s.released.is_some());
        if let Some((session, store)) = released.zip(self.store.as_ref()) {
            let mut damaged = Vec::new();
            let items = store.read_items(&session.key, &mut damaged)?;
            self.damaged.append(&mut damaged);
            let session = self.session_mut(id).expect("found above");
            session.conversation.restore(items);
            session.released = None;
        }
        Ok(())
    }

    /// As [`Conversation::latest_reply`] of `session`, whose items stay where they are. Adds to
    /// `problems` what of them could not be read.
    pub(crate) fn latest_reply(
        &self,
        session: &Session,
        problems: &mut Vec<String>,
    ) -> Option<String> {
        let Some(store) = self.store.as_ref().filter(|_| session.released.is_some()) else {
            return session.conversation.latest_reply();
        };
        match store.read_items(&session.key, problems) {
            Ok(items) => Conversation::restored(items).latest_reply(),
            Err(why) => {
                problems.push(why);
                None
            }
        }
    }

    /// Marks a closed Child open again, where it was. Its Agent has yet to be started. Fails as
    /// [`Registry::recall`].
    pub(crate) fn reopen_child(&mut self, id: SessionId) -> Result<(), String> {
        self.recall(id)?;
        if let Some(session) = self.session_mut(id) {
            session.open = true;
            session.unsaved = true;
        }
        Ok(())
    }

    /// Has a closed Session that is reopened for a command work in `directory`, with `model` if it
    /// asks for one. Its Agent has yet to be started.
    pub fn direct(&mut self, id: SessionId, directory: PathBuf, model: Option<String>) {
        if let Some(session) = self.session_mut(id) {
            session.directory = directory;
            if let Some(model) = model {
                choose_model(&mut session.settings, model);
            }
            session.unsaved = true;
        }
    }

    /// Has the windows ask the user which past conversation the Session is to be.
    pub fn pick(&mut self, id: SessionId) {
        if let Some(session) = self.session_mut(id) {
            session.picks = true;
        }
    }

    /// A new Terminal in the Space of `space`, with an empty screen.
    pub fn open_terminal(&mut self, space: SpaceId) -> TerminalId {
        self.opened += 1;
        let id = TerminalId(self.opened);
        let space = self.index(space).expect("it is there");
        let directory = self.spaces[space].directory.clone();
        self.spaces[space].terminals.push(Terminal {
            id,
            screen: Screen::default(),
            name: None,
            directory,
        });
        id
    }

    /// Gives the tab `name`, or takes its name from it. Whether there is such a tab.
    pub fn rename(&mut self, tab: Tab, name: Option<String>) -> bool {
        let named = match tab {
            Tab::Terminal(id) => self.terminal_mut(id).map(|terminal| terminal.name = name),
            Tab::Session(id) => self.session_mut(id).map(|session| {
                session.name = name;
                session.unsaved = true;
            }),
        };
        named.is_some()
    }

    pub fn close_terminal(&mut self, id: TerminalId) {
        self.remove(Tab::Terminal(id));
        // One whose restored shell did not start keeps its Session, in a tab of its own.
        for session in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            session.terminal.take_if(|terminal| *terminal == id);
        }
    }

    /// Where the shell of the Terminal now is.
    pub fn locate(&mut self, id: TerminalId, directory: PathBuf) {
        // The system tells the real path, which is not to rename what was opened by a link.
        if let Some(terminal) = self.terminal_mut(id)
            && !same_directory(&terminal.directory, &directory)
        {
            terminal.directory = directory;
        }
    }

    pub fn terminal(&self, id: TerminalId) -> Option<&Terminal> {
        let mut terminals = self.spaces.iter().flat_map(|space| &space.terminals);
        terminals.find(|terminal| terminal.id == id)
    }

    fn terminal_mut(&mut self, id: TerminalId) -> Option<&mut Terminal> {
        let mut terminals = self.spaces.iter_mut().flat_map(|s| &mut s.terminals);
        terminals.find(|terminal| terminal.id == id)
    }

    /// Has the Terminal show `screen`, and returns what that changed.
    pub fn show(&mut self, id: TerminalId, screen: Screen) -> Option<ScreenUpdate> {
        let terminal = self.terminal_mut(id)?;
        let update = terminal.screen.update_to(&screen);
        terminal.screen = screen;
        update
    }

    /// The Space that holds `tab`.
    pub fn space_holding(&self, tab: Tab) -> Option<&Space> {
        self.spaces.iter().find(|space| space.holds(tab))
    }

    /// The id of a new Session, the time, and what the Store is to know it by.
    fn next_session(&mut self) -> (SessionId, u64, String) {
        self.opened += 1;
        let id = SessionId(self.opened);
        let now = now();
        // Unlike the id, never that of an earlier run, or of another window of the app.
        let key = format!("{now}-{}-{}", std::process::id(), id);
        (id, now, key)
    }

    /// The conversations of `agent` in `directory` that can be resumed, the newest first: those of
    /// the Sessions, open or closed, and those that the Agent `listed`.
    pub fn conversations(
        &self,
        agent: &str,
        directory: &Path,
        listed: Vec<Listed>,
    ) -> Vec<PastConversation> {
        let mut found: HashMap<String, PastConversation> = HashMap::new();
        for listed in listed {
            let updated = listed.updated.as_deref();
            let updated = updated.and_then(|at| DateTime::parse_from_rfc3339(at).ok());
            let past = PastConversation {
                id: listed.id.clone(),
                title: listed.title,
                changed: updated.and_then(|at| u64::try_from(at.timestamp_millis()).ok()),
                open: false,
            };
            found.insert(listed.id, past);
        }
        let stored = self.sessions().filter(|session| {
            session.agent == agent
                && session.directory == directory
                // One with nothing in it is no conversation to go back to.
                && session.has_items()
        });
        for session in stored {
            let Some(acp) = &session.acp else {
                continue;
            };
            let past = found.entry(acp.id.clone()).or_insert(PastConversation {
                id: acp.id.clone(),
                title: None,
                changed: None,
                open: false,
            });
            past.title = session.title().map(str::to_owned).or(past.title.take());
            past.changed = past.changed.max(Some(session.changed));
            past.open |= session.open;
        }
        let mut found: Vec<PastConversation> = found.into_values().collect();
        found.sort_by(|a, b| (b.changed, &a.id).cmp(&(a.changed, &b.id)));
        found
    }

    /// The Session of the conversation that `agent` knows as `conversation`, an open one first.
    pub fn conversation(&self, agent: &str, conversation: &str) -> Option<&Session> {
        let sessions = self.sessions();
        let of = sessions.filter(|session| session.is_of(agent, conversation));
        of.max_by_key(|session| session.open)
    }

    /// Opens the Session of `conversation` again, or else a new one for one that ahi does not
    /// have, which [`Registry::resume`] then reads from the Agent. Either is in the Space of
    /// `space`, in a tab of its own at `place`, and no Child. Fails as [`Registry::recall`].
    pub fn reopen(
        &mut self,
        agent: &str,
        conversation: &str,
        space: SpaceId,
        directory: PathBuf,
        place: u64,
    ) -> Result<SessionId, String> {
        let known = self.sessions().find(|s| s.is_of(agent, conversation));
        if let Some(id) = known.map(|session| session.id) {
            self.recall(id)?;
            let session = self.move_to(id, space).expect("found above");
            session.parent = None;
            session.parent_key = None;
            session.open = true;
            session.terminal = None;
            session.picks = false;
            session.place = place;
            session.changed = now();
            session.unsaved = true;
            return Ok(session.id);
        }
        let (id, now, key) = self.next_session();
        let space = self.index(space).expect("it is there");
        self.spaces[space].sessions.push(Session {
            acp: Some(AcpSession {
                id: conversation.to_owned(),
                loads: true,
                unread: true,
            }),
            key,
            created: now,
            changed: now,
            place,
            ..Session::new(id, agent.to_owned(), directory)
        });
        Ok(id)
    }

    /// Takes out a Session that holds nothing, and so was never saved, and ends its Agent.
    pub(crate) fn discard(&mut self, id: SessionId) {
        for space in &mut self.spaces {
            space.sessions.retain(|session| session.id != id);
        }
    }

    /// The Space that the Session is in.
    pub fn space_of(&self, id: SessionId) -> Option<&Space> {
        let mut spaces = self.spaces.iter();
        spaces.find(|space| space.sessions.iter().any(|session| session.id == id))
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.sessions().find(|session| session.id == id)
    }

    /// Takes the prompts of the next turn of `id` out of its queue. See [`Queue::take_turn`].
    /// One with images waits for an Agent that said it takes them.
    pub(crate) fn take_queued_turn(&mut self, id: SessionId) -> Option<Prompt> {
        let session = self.session_mut(id)?;
        let commands = session.conversation.commands();
        if session.conversation.takes_images != Some(true)
            && session.queue.next_has_images(commands)
        {
            return None;
        }
        let turn = session.queue.take_turn(commands);
        session.unsaved |= turn.is_some();
        turn
    }

    pub(crate) fn queue_mut(&mut self, id: SessionId) -> Option<&mut Queue> {
        self.session_mut(id).map(|session| {
            session.unsaved = true;
            &mut session.queue
        })
    }

    fn session_mut(&mut self, id: SessionId) -> Option<&mut Session> {
        let mut sessions = self.spaces.iter_mut().flat_map(|s| &mut s.sessions);
        sessions.find(|session| session.id == id)
    }

    /// The Session that `ahi-cli` names `key`.
    pub fn keyed(&self, key: &str) -> Option<&Session> {
        self.sessions().find(|session| session.key == key)
    }

    pub(crate) fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.spaces.iter().flat_map(|space| &space.sessions)
    }

    /// The Parent of the Session, its Parent, and so on up.
    pub fn ancestors(&self, id: SessionId) -> impl Iterator<Item = SessionId> {
        let parent = |id| self.session(id).and_then(|session| session.parent);
        std::iter::successors(parent(id), move |&id| parent(id))
    }

    /// What `ahi-cli` names the Session of `id`.
    pub fn key(&self, id: SessionId) -> Option<&str> {
        self.session(id).map(|session| session.key.as_str())
    }

    /// Closes the Session and all below it, ending their Agents, and returns those that were open,
    /// each after its Children. Their records are kept.
    pub fn close(&mut self, id: SessionId) -> Vec<SessionId> {
        let Some((space, session)) = self.space_of(id).zip(self.session(id)) else {
            return Vec::new();
        };
        let mut tree = Vec::new();
        space.branch(session, 0, &mut tree);
        let open = tree.into_iter().rev().filter(|(_, session)| session.open);
        let closed: Vec<SessionId> = open.map(|(_, session)| session.id).collect();
        for session in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            if closed.contains(&session.id) {
                session.open = false;
                session.connection = None;
                if let Some(store) = &self.store {
                    let queued = session.queue.prompts.iter();
                    let images = queued.flat_map(|queued| &queued.prompt.images);
                    store.remove_images(&session.key, images);
                }
                session.queue = Queue::default();
                let in_turn = session.conversation.turn_open();
                session.conversation.close();
                session.note_end(in_turn);
                session.unsaved = true;
            }
        }
        closed
    }

    pub fn take_defaults_feedback(&mut self, id: SessionId) -> Option<String> {
        self.session_mut(id)?.conversation.defaults_feedback.take()
    }

    /// Whether the Session came to need the user with this event.
    pub fn apply(&mut self, id: SessionId, event: Event) -> bool {
        // What its Agent said last may arrive after it was closed.
        let Some(session) = self.session_mut(id).filter(|session| session.open) else {
            return false;
        };
        let before = session.conversation.status();
        match &event {
            Event::Started(acp) => {
                session.acp = Some(acp.clone());
                session.unsaved = true;
            }
            Event::Asked(asked) => {
                for (id, value) in asked {
                    match session.settings.iter_mut().find(|(held, _)| held == id) {
                        Some((_, held)) if held == value => continue,
                        Some((_, held)) => held.clone_from(value),
                        None => session.settings.push((id.clone(), value.clone())),
                    }
                    session.unsaved = true;
                }
            }
            Event::Settings(settings) => {
                let mut confirmed = connection::values(settings);
                if session.role.is_some() {
                    // What was asked for, and what changed since it was last told.
                    let told = connection::values(&session.conversation.settings);
                    confirmed.retain(|(id, value)| {
                        session.settings.iter().any(|(asked, _)| asked == id)
                            || told.iter().any(|(was, from)| was == id && from != value)
                    });
                }
                if session.settings != confirmed {
                    session.settings = confirmed;
                    session.unsaved = true;
                }
            }
            // Nor does what its Agent can do.
            Event::TakesImages(takes) => {
                session.unsaved |= session.conversation.takes_images != Some(*takes);
            }
            // Seeing it does not change it.
            Event::Seen => session.unsaved = true,
            // Not stored.
            Event::Commands(_)
            | Event::RecalledImage(_)
            | Event::ClearRequested { .. }
            | Event::Ready
            | Event::Applying
            | Event::Applied { .. }
            | Event::SettingFailed(_)
            | Event::DefaultsFeedback(_)
            | Event::DefaultsFailed(_)
            | Event::Usage { .. }
            | Event::Quota(_) => {}
            // That of a failed Agent is dropped, for the next prompt to start another.
            Event::Failed(_)
                if session
                    .connection
                    .as_ref()
                    .is_some_and(Connection::is_closed) =>
            {
                session.connection = None;
                session.changed = now();
                session.unsaved = true;
            }
            _ => {
                session.changed = now();
                session.unsaved = true;
            }
        }
        session.conversation.apply(event);
        session.note_end(before.at_work());
        became_needs_you(before, session.conversation.status())
    }

    /// A prompt of the user started a turn of it.
    pub(crate) fn prompted(&mut self, id: SessionId) {
        if let Some(session) = self.session_mut(id) {
            session.prompted = true;
            session.unsaved = true;
        }
    }

    /// Its Parent has been told how its latest turn ended.
    pub(crate) fn told(&mut self, id: SessionId) {
        if let Some(session) = self.session_mut(id).filter(|session| session.untold) {
            session.untold = false;
            session.unsaved = true;
        }
    }

    /// The title and body of the OS notification that the Session needs the user.
    pub fn needs_you_notice(&self, id: SessionId) -> Option<(String, String)> {
        let (space, title) = self.notice_of(id)?;
        let body = tr(format!("Needs you: {title}"), format!("확인 필요: {title}"));
        Some((space, body))
    }

    /// The title and body of the OS notification that a turn of the Session is over.
    pub fn turn_over_notice(&self, id: SessionId, failed: bool) -> Option<(String, String)> {
        let (space, title) = self.notice_of(id)?;
        let body = if failed {
            tr(format!("Failed: {title}"), format!("실패: {title}"))
        } else {
            tr(format!("Done: {title}"), format!("완료: {title}"))
        };
        Some((space, body))
    }

    /// The names of the Space and of the Session, which a notification of it tells.
    fn notice_of(&self, id: SessionId) -> Option<(String, &str)> {
        let space = self.space_of(id)?;
        let title = self.session(id).and_then(Session::title).unwrap_or("");
        Some((space.name(), title))
    }

    /// Why the Server refused the directory of a new Space, until it adds one that was asked for, or
    /// opens a Terminal that was.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// Ends the processes of all Agents.
    pub fn disconnect(&mut self) {
        for session in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            session.connection = None;
        }
    }
}

/// Whether the paths name one directory, by links or not.
fn same_directory(one: &Path, other: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().ok();
    one == other || real(one).is_some_and(|one| real(other) == Some(one))
}

fn is_home(directory: &Path) -> bool {
    dirs::home_dir().is_some_and(|home| same_directory(&home, directory))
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

/// Puts `model` in place of any that `settings` choose. ACP names that setting `model`.
fn choose_model(settings: &mut ModelDefaults, model: String) {
    settings.retain(|(id, _)| id != "model");
    settings.push(("model".to_owned(), model));
}
