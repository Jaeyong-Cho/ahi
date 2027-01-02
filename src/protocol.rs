//! What a window and the Server say to each other: over its socket, one JSON object a line. The
//! window says [`Request::Hello`] first, and the Server answers with [`Message::Hello`] and
//! [`Message::Snapshot`]. Independent of GPUI.
//!
//! The two may be of different versions, which the hello tells. The two hellos and
//! [`Request::Stop`] keep their shape across versions, but for new fields that have a default; all
//! else may change with each.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::AgentIcon;
use crate::connection::Event;
use crate::conversation::{Conversation, Status};
use crate::language::tr;
use crate::prompt::{Composed, Picture};
use crate::question::{Answer, Question};
use crate::queue::Queue;
use crate::registry::{SessionId, SpaceId, Tab, Terminal, TerminalId};
use crate::screen::{Place, ScreenUpdate, Size};
use crate::shim::{Program, Start};
use crate::store::ModelDefaults;

/// That of this program, which each side tells the other.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Inspect {
        session: SessionId,
    },
    /// Brings the Session to these model settings, each an id and a value, and saves what its
    /// Agent confirmed as Agent Model Defaults.
    Apply {
        session: SessionId,
        settings: ModelDefaults,
    },
    ClearAgentDefaults {
        session: SessionId,
    },
    Hello {
        version: String,
    },
    /// Takes the oldest open Space that is now in `directory`, else makes one. Answered with
    /// [`Message::SpaceAdded`].
    AddSpace {
        directory: PathBuf,
    },
    /// Makes a Space in the home directory of the Server and starts its first shell. Neither is
    /// there if the shell does not start.
    NewSpace,
    /// Starts the Agent that `config.toml` names `agent` for a new Session in the Space.
    OpenSession {
        space: SpaceId,
        agent: String,
        /// The tab of the Space that the window last had in front, in whose directory the Session
        /// is to be. Without one, that of [`crate::registry::Space::shown_tab`].
        from: Option<Tab>,
    },
    /// Starts a shell for a new Terminal in the Space.
    OpenTerminal {
        space: SpaceId,
        /// As of [`Request::OpenSession`].
        from: Option<Tab>,
    },
    /// `claude`, `codex` or `kiro-cli`, typed in the Terminal that the Server named `terminal` to
    /// it: a Session takes the tab of that. Answered with [`Message::Ended`] once the Session is
    /// closed, which is also what the client going away does to it, with [`Message::Declined`]
    /// when the program of the user is to run instead, or with why neither.
    Run {
        terminal: String,
        program: Program,
        /// Where its Agent is to work: that of the shell, absolute.
        directory: PathBuf,
        start: Start,
    },
    /// What the user typed into the Terminal, as the bytes a terminal sends, from a window that
    /// shows it at `size`. The Terminal takes that size.
    Input {
        terminal: TerminalId,
        text: String,
        size: Size,
    },
    /// Moves what every window is shown of the Terminal `lines` up into its scrollback, or down
    /// when negative. An [`Request::Input`] brings it back to the bottom.
    Scroll {
        terminal: TerminalId,
        lines: i32,
    },
    /// Comes back as [`Message::Copied`], with the text from one of these cells to the other.
    Copy {
        terminal: TerminalId,
        from: Place,
        to: Place,
    },
    /// The window now shows the Terminal at `size`, which it takes unless another window typed
    /// into it last.
    Resize {
        terminal: TerminalId,
        size: Size,
    },
    /// Starts a turn, or waits in the queue of the Session while one is open. Comes back as
    /// [`Message::Unsent`] when there is no Agent to take it, or when its images cannot be taken,
    /// which a [`Message::Problem`] says first.
    Prompt {
        session: SessionId,
        prompt: Composed,
    },
    /// Takes the Queued Prompt of the id `prompt` out of the queue. To `edit` it, it comes
    /// back to this window as [`Message::Unsent`]. Nothing when it was sent just before.
    Unqueue {
        session: SessionId,
        prompt: u64,
        edit: bool,
    },
    /// The bytes of the image `file` of a prompt of the Session. Answered with
    /// [`Message::Image`].
    Image {
        session: SessionId,
        file: String,
    },
    /// Sends on the Queued Prompts that are held. Where no Agent can take them, they stay so.
    SendQueued {
        session: SessionId,
    },
    Cancel {
        session: SessionId,
    },
    /// Ends the Agent of the Session and of all below it. Their records are kept.
    Close {
        session: SessionId,
    },
    /// Ends the shell of the Terminal.
    CloseTerminal {
        terminal: TerminalId,
    },
    /// Closes every tab of the Space, its Terminals and its Sessions, which leaves the Space
    /// unlisted.
    CloseSpace {
        space: SpaceId,
    },
    /// Closes it as the request for that does, unless an Agent at work or a program in a shell
    /// would end with it. Then it comes back as [`Message::Busy`] and nothing closes, for the
    /// user to confirm by [`Closing::request`].
    AskClose(Closing),
    /// Names the tab in every window. An empty `name` takes the name from it.
    Rename {
        tab: Tab,
        name: String,
    },
    /// The user has the Session in front of them, with its turn over: it is idle, in every window.
    Seen {
        session: SessionId,
    },
    /// The Session that now has the focus of the window, active or not, or that none has. A Child
    /// Session stays open while it has the focus of a window.
    Showing {
        session: Option<SessionId>,
    },
    /// Whether the window is dark, for the shells that ask for the colors of their Terminal. The
    /// window that told last wins.
    Theme {
        dark: bool,
    },
    /// The past conversations of the Agent of the Session in its directory, which `/resume`
    /// offers. Answered with [`Message::Conversations`].
    Conversations {
        session: SessionId,
    },
    /// Closes the Session as [`Request::Close`] does, and opens `conversation` of its Agent in its
    /// place. One that is open already is only selected, by [`Message::Resumed`].
    Resume {
        session: SessionId,
        /// The id by which the Agent knows it.
        conversation: String,
    },
    /// Closes the Session as [`Request::Close`] does, and opens a new one of the same Agent in its
    /// place, in the same directory and with the same model settings. A Child is not cleared.
    Clear {
        session: SessionId,
    },
    /// The user's choice for the permission request of `request`.
    Answer {
        session: SessionId,
        request: u64,
        choice: String,
    },
    /// The user's Answers to the Question of `question`. Ignored once nothing waits for them.
    Submit {
        session: SessionId,
        question: u64,
        answers: Vec<Answer>,
    },
    /// `ahi-cli ask`, which the Agent of the Session `from` runs in a turn of its own. Answered
    /// with [`Message::Answered`] once the user has, or with why it will not be, which is also how
    /// it ends with the turn of `from`.
    Ask {
        from: String,
        question: Question,
    },
    /// `ahi-cli start`, which the Agent of the Session `parent` runs: a Child Session is opened and
    /// prompted with `task`. Answered with [`Message::Started`], or why not.
    Start {
        parent: String,
        task: String,
        /// Its name in `config.toml`. `None` is that of the Parent.
        agent: Option<String>,
        title: Option<String>,
        /// Absolute. `None` is that of the Parent.
        directory: Option<PathBuf>,
        /// With any, the answer waits for the Agent to take them.
        #[serde(default)]
        choices: Choices,
    },
    /// `ahi-cli send`, which the Agent of the Session `from` runs: `to` is prompted with `text`,
    /// after the turn it has open and what else was sent to it. Answered with [`Message::Sent`], or
    /// why not.
    Send {
        from: String,
        to: String,
        text: String,
    },
    /// `ahi-cli wait`, which the Agent of the Session `from` runs in a turn of its own. Answered
    /// with [`Message::Waited`] once something was sent to `from`, the awaited Sessions are no
    /// longer working, or `timeout` is over, or with why it cannot wait, which is also how it ends
    /// with the turn of `from`.
    Wait {
        from: String,
        /// None are the Children of `from`.
        sessions: Vec<String>,
        /// Whether to wait for all of them, not only for one.
        all: bool,
        /// Seconds.
        timeout: u64,
    },
    /// Saves, ends every Agent and exits.
    Stop,
}

/// What the user asks to close.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Closing {
    /// As [`Request::Close`].
    Session(SessionId),
    /// As [`Request::CloseTerminal`].
    Terminal(TerminalId),
    /// As [`Request::CloseSpace`].
    Space(SpaceId),
}

impl Closing {
    /// The request that closes it, whatever ends with it.
    pub fn request(&self) -> Request {
        match *self {
            Self::Session(session) => Request::Close { session },
            Self::Terminal(terminal) => Request::CloseTerminal { terminal },
            Self::Space(space) => Request::CloseSpace { space },
        }
    }
}

/// Why a [`Request::Clear`] of a Child Session is refused.
pub fn child_not_cleared() -> &'static str {
    tr(
        "A Child Session cannot be cleared: its Parent knows it by its id.",
        "Child Session은 clear할 수 없습니다. Parent가 ID로 기억합니다.",
    )
}

/// What `ahi-cli start` chooses for its Child alone, in place of the Agent Model Defaults: the ids
/// of values that the Agent offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub role: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Message {
    Hello {
        version: String,
        #[serde(flatten)]
        ending: Ending,
    },
    /// All that the Server holds. Every change after it follows.
    Snapshot(Snapshot),
    /// Told ahead of anything in the Space. One that the window has already may be told again.
    SpaceAdded {
        space: SpaceId,
        directory: PathBuf,
        /// Whether that is the home directory of the Server.
        home: bool,
        /// Whether this window asked for it by [`Request::AddSpace`].
        yours: bool,
    },
    /// The first tab of the Space is now in this directory.
    SpaceMoved {
        space: SpaceId,
        directory: PathBuf,
        home: bool,
    },
    SessionOpened {
        space: SpaceId,
        session: SessionSnapshot,
        /// Whether this window asked for it.
        yours: bool,
    },
    Event {
        session: SessionId,
        event: Event,
    },
    /// A turn of the Session completed or failed, and no other follows it by itself.
    TurnOver {
        session: SessionId,
        failed: bool,
    },
    /// The Queued Prompts of the Session are now these.
    Queue {
        session: SessionId,
        queue: Queue,
    },
    /// A window is to hold the Session no longer.
    SessionClosed {
        session: SessionId,
    },
    TerminalOpened {
        space: SpaceId,
        terminal: Terminal,
        /// Whether this window asked for it.
        yours: bool,
    },
    /// The tab now has this name, or none.
    Renamed {
        tab: Tab,
        name: Option<String>,
    },
    TerminalScreen {
        terminal: TerminalId,
        update: ScreenUpdate,
    },
    /// What a [`Request::Copy`] of this window asked for.
    Copied {
        terminal: TerminalId,
        text: String,
    },
    /// What a [`Request::AskClose`] of this window would end, which the user is to confirm.
    Busy {
        closing: Closing,
        /// Whether an Agent is at work, of a Session or of a Child of it.
        agent: bool,
        /// Whether a program runs in a shell.
        program: bool,
    },
    /// Its shell is over.
    TerminalClosed {
        terminal: TerminalId,
    },
    /// What a [`Request::Conversations`] of this window came to.
    Conversations {
        session: SessionId,
        /// The newest first.
        conversations: Vec<PastConversation>,
        /// Why those that the Agent has are not among them.
        problem: Option<String>,
    },
    /// The conversation that this window chose is open in this Session.
    Resumed {
        session: SessionId,
    },
    /// What went wrong that belongs to no Session, for the user.
    Problem(String),
    /// A prompt for the input of this window: a [`Request::Prompt`] of it that no Agent could
    /// take, or the Queued Prompt that its [`Request::Unqueue`] is to edit.
    Unsent {
        session: SessionId,
        prompt: Composed,
    },
    /// What a [`Request::Image`] of this window asked for.
    Image {
        session: SessionId,
        file: String,
        /// `None` when it cannot be read.
        picture: Option<Picture>,
    },
    /// The Session of the [`Request::Run`] of this client is closed.
    Ended,
    /// The Server has no Session to open for the [`Request::Run`] of this client.
    Declined,
    /// The Child Session of a [`Request::Start`] of this client, as `ahi-cli` names it.
    Started {
        session: String,
    },
    /// The Server took the text of a [`Request::Send`] of this client.
    Sent {
        /// Whether it waits for a turn of the Session to end.
        queued: bool,
    },
    /// What a [`Request::Wait`] of this client came to.
    Waited(Waited),
    /// The Answers to the [`Request::Ask`] of this client, in the order of its questions.
    Answered(Vec<Answer>),
    /// Why the directory of an [`Request::AddSpace`] of this window made no Space, why a
    /// [`Request::Start`] made no Session, why a [`Request::Send`] was not taken, or why a
    /// [`Request::Wait`] or a [`Request::Ask`] does not go on.
    Refused(String),
}

/// What stopping the Server would end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ending {
    /// The Sessions that have a turn open.
    pub working: usize,
    /// The open Sessions.
    pub sessions: usize,
    /// The shells of the Terminals.
    pub shells: usize,
}

/// A conversation that can be resumed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastConversation {
    /// The id by which the Agent knows it.
    pub id: String,
    pub title: Option<String>,
    /// Milliseconds since the Unix epoch, of its last activity, when that is known.
    pub changed: Option<u64>,
    /// Whether a Session of it is open.
    pub open: bool,
}

/// As `ahi-cli wait` prints it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Waited {
    #[serde(flatten)]
    pub reason: Reason,
    /// The awaited ones, as they now are.
    pub sessions: Vec<Awaited>,
}

/// Why a [`Request::Wait`] is over.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Reason {
    Done,
    /// One of the awaited Sessions waits for the user.
    NeedsYou,
    /// Something was sent to the one that waits, which no turn of it starts with any more.
    Message {
        message: Letter,
    },
    Timeout,
}

/// What one Session sent to another.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Letter {
    /// As `ahi-cli` names the Session.
    pub from: String,
    pub text: String,
}

/// What a prompt that delivers a [`Letter`] starts and ends with.
const LETTER_OPEN: &str = "<ahi from=\"";
const LETTER_CLOSE: &str = "</ahi>";

/// A prompt in three: what [`Letter::wrapped`] put before the text, the text, and what it put
/// after. A prompt that delivers no letter is all text.
pub(crate) struct Split<'a> {
    pub head: &'a str,
    pub text: &'a str,
    pub tail: &'a str,
}

impl Letter {
    /// The prompt that delivers it, which tells the Agent who says it. `title` is that of the
    /// sender.
    pub(crate) fn wrapped(&self, title: &str) -> String {
        let Self { from, text } = self;
        // Neither may end the attribute or the element early.
        let inside = |part: &str| part.replace("</ahi", "<\\/ahi");
        let title = inside(&title.replace('"', "'").replace(['\n', '\r'], " "));
        let text = inside(text);
        format!("{LETTER_OPEN}{from} {title}\">{text}{LETTER_CLOSE}")
    }

    pub(crate) fn split(prompt: &str) -> Split<'_> {
        let parts = || {
            let inner = prompt.strip_prefix(LETTER_OPEN)?;
            // The title has no `"`, so the first `">` ends the opening tag.
            let text = inner.split_once("\">")?.1.strip_suffix(LETTER_CLOSE)?;
            let (head, tail) = prompt.split_at(prompt.len() - LETTER_CLOSE.len());
            let head = &head[..head.len() - text.len()];
            Some(Split { head, text, tail })
        };
        parts().unwrap_or(Split {
            head: "",
            text: prompt,
            tail: "",
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Awaited {
    /// As `ahi-cli` names the Session.
    pub id: String,
    #[serde(with = "StatusName")]
    pub status: Status,
    /// Its last one, as far as it is written.
    pub reply: Option<String>,
    /// How its latest turn ended. `None` while one is open, and before the first.
    pub outcome: Option<TurnOutcome>,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Failed,
    Cancelled,
}

/// How `ahi-cli` names a [`Status`].
#[derive(Serialize, Deserialize)]
#[serde(remote = "Status", rename_all = "snake_case")]
enum StatusName {
    Working,
    NeedsYou,
    Done,
    Idle,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub spaces: Vec<SpaceSnapshot>,
    /// Those of the `config.toml` of the Server, which starts them.
    #[serde(default)]
    pub agents: Vec<ListedAgent>,
    pub problems: Vec<String>,
}

/// What a window knows of an Agent of the Server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedAgent {
    pub name: String,
    pub icon: AgentIcon,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpaceSnapshot {
    pub id: SpaceId,
    pub directory: PathBuf,
    pub home: bool,
    pub sessions: Vec<SessionSnapshot>,
    pub terminals: Vec<Terminal>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub id: SessionId,
    pub agent: String,
    pub conversation: Conversation,
    pub queue: Queue,
    /// Where its Agent works.
    pub directory: PathBuf,
    /// The Session whose Agent started it.
    pub parent: Option<SessionId>,
    /// The title it was given, if it was.
    pub name: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub changed: u64,
    /// Where its tab stands among those of its Space.
    pub place: u64,
    /// The Terminal whose tab it takes.
    pub terminal: Option<TerminalId>,
    /// Whether the user is to pick a past conversation for it.
    pub picks: bool,
    /// `None` while it takes prompts.
    pub read_only: Option<ReadOnly>,
}

/// Why a restored Session takes no prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadOnly {
    /// `config.toml` lists no Agent of its name.
    NoSuchAgent,
    /// Its Agent cannot load the session it had.
    AgentCannotContinue,
}

/// Carries `outgoing` to the other end of `stream`, and what comes from it to `incoming`, on two
/// threads. The one returned ends once `outgoing` is closed and all of it is written, and shuts the
/// stream down. `incoming` is closed when the other end does.
#[cfg(unix)]
pub(crate) fn bridge<Out, In>(
    stream: std::os::unix::net::UnixStream,
    outgoing: smol::channel::Receiver<Out>,
    incoming: smol::channel::Sender<In>,
) -> std::io::Result<std::thread::JoinHandle<()>>
where
    Out: Serialize + Send + 'static,
    In: serde::de::DeserializeOwned + Send + 'static,
{
    use std::io::{BufRead as _, BufReader, Write as _};

    let read = BufReader::new(stream.try_clone()?);
    std::thread::spawn(move || {
        for line in read.lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(message) => {
                    if incoming.send_blocking(message).is_err() {
                        break;
                    }
                }
                Err(error) => eprintln!("unreadable message: {error}"),
            }
        }
    });
    let mut write = stream;
    Ok(std::thread::spawn(move || {
        while let Ok(message) = outgoing.recv_blocking() {
            let sent = serde_json::to_vec(&message)
                .map_err(std::io::Error::from)
                .and_then(|mut line| {
                    line.push(b'\n');
                    write.write_all(&line)
                });
            if sent.is_err() {
                break;
            }
        }
        let _ = write.shutdown(std::net::Shutdown::Both);
    }))
}
