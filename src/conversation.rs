//! What one Session holds: the items of its conversation, changed only by the [`Event`]s of its
//! connection. Independent of GPUI.

use std::collections::BTreeSet;
use std::ops::Deref;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use markdown::ParseOptions;
use serde::{Deserialize, Serialize};

use crate::block::unreadable_blocks;
use crate::connection::{Command, Event};
use crate::guidance::Guidance;
use crate::language::tr;
use crate::prompt::Prompt;
use crate::question::{Answer, Question};

/// How every prompt starts that ahi itself writes to have a Block corrected. By it a replayed
/// history tells that one from what the user sent.
const CORRECTION: &str = "[ahi block correction]";
/// As an earlier ahi wrote it, which a replayed history may hold.
const MOCKUP_CORRECTION: &str = "[ahi mockup correction]";

/// As stored, one on a line of a transcript: a kind that a version does not know is left out of
/// what it reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Item {
    /// What the user sent.
    User(Prompt),
    /// What ahi sent to have the Agent correct a Block that cannot be drawn.
    Correction(String),
    /// Markdown the Agent wrote in one turn, up to a tool call. It grows until `ended`.
    Reply {
        text: String,
        ended: bool,
    },
    /// What the Agent showed of its reasoning, as Markdown. It grows until `ended`.
    Thought {
        text: String,
        ended: bool,
    },
    ToolCall(ToolCall),
    Permission(Permission),
    Question {
        /// Names it to [`Request::Submit`](crate::protocol::Request::Submit).
        id: u64,
        question: Question,
        /// `None` while the Agent waits.
        outcome: Option<QuestionOutcome>,
    },
    /// Why a turn, or the Agent itself, failed, in the words of whoever reported it.
    Error(String),
    /// What the user has to do about the error before it.
    Guidance(Guidance),
}

/// A tool the Agent used, as far as it has reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub title: String,
    pub kind: ToolKind,
    pub status: ToolStatus,
    pub content: Vec<ToolContent>,
}

impl ToolCall {
    /// What its one line says, and the whole title when that leaves lines of it out.
    pub fn heading(&self) -> (String, Option<&str>) {
        let title = self.title.trim();
        match title.split_once('\n') {
            Some((first, _)) => (format!("{} …", first.trim_end()), Some(title)),
            None => (title.to_owned(), None),
        }
    }

    /// Whether it shows in full until the user folds it: what changed, what failed and what runs
    /// in a terminal. The rest is one line.
    pub fn expands_by_default(&self) -> bool {
        self.status == ToolStatus::Failed
            || self
                .content
                .iter()
                .any(|c| matches!(c, ToolContent::Diff { .. } | ToolContent::Terminal(_)))
    }
}

/// What changed about the [`ToolCall`] of `id`. `None` keeps what it was.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCallUpdate {
    pub id: String,
    pub title: Option<String>,
    pub kind: Option<ToolKind>,
    pub status: Option<ToolStatus>,
    pub content: Option<Vec<ToolContent>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    /// Its turn was cancelled or failed before it was finished.
    Stopped,
}

/// The Agent asking whether it may do something. The turn waits for the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permission {
    /// Names it to [`Connection::answer`](crate::connection::Connection::answer).
    pub id: u64,
    /// What it wants to do, as the request or the tool call that it is about says.
    pub title: String,
    pub content: Vec<ToolContent>,
    pub choices: Vec<Choice>,
    /// `None` while the Agent waits.
    pub outcome: Option<Outcome>,
}

impl Permission {
    /// The first choice of `kind`, which is the one that its key answers.
    pub fn choice(&self, kind: ChoiceKind) -> Option<&Choice> {
        self.choices.iter().find(|choice| choice.kind == kind)
    }
}

/// An answer that the Agent offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    /// In the words of the Agent, which may say what "always" covers.
    pub name: String,
    pub kind: ChoiceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// The id of the [`Choice`].
    Chosen(String),
    /// The turn ended before the user answered.
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestionOutcome {
    /// One Answer for each of its questions.
    Answered(Vec<Answer>),
    /// Nothing waits for the Answers any more.
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolContent {
    Text(String),
    /// A change of the file at `path`. `old` is `None` for a new file.
    Diff {
        path: PathBuf,
        old: Option<String>,
        new: String,
    },
    /// The id of a terminal that shows the output.
    Terminal(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Working,
    NeedsYou,
    /// The turn is over and the user has not seen it.
    Done,
    /// Nothing to see: the user has, or there was no turn yet.
    Idle,
}

impl Status {
    /// Whether the Agent is at work, waiting for the user or not: in a turn, or, for the Status of
    /// a Session, on work in the background.
    pub fn at_work(self) -> bool {
        matches!(self, Status::Working | Status::NeedsYou)
    }
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnEnd {
    Completed,
    Cancelled,
    /// With why.
    Failed(String),
}

/// What the transcript of a conversation has of its items. The default is of one that has none.
#[derive(Clone, Debug, Default)]
pub struct Saved {
    /// How many of the items it has, from the first.
    pub(crate) items: usize,
    /// Which of those have changed since.
    pub(crate) changed: BTreeSet<usize>,
    /// The bytes it had when it was last written whole.
    pub(crate) whole: u64,
}

/// The items, which are changed only through it, so that it knows which the Store is behind on.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
struct Items {
    list: Vec<Item>,
    #[serde(skip)]
    saved: Saved,
}

impl Deref for Items {
    type Target = [Item];

    fn deref(&self) -> &[Item] {
        &self.list
    }
}

impl Items {
    fn push(&mut self, item: Item) {
        self.list.push(item);
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn get_mut(&mut self, index: usize) -> &mut Item {
        if index < self.saved.items {
            self.saved.changed.insert(index);
        }
        &mut self.list[index]
    }

    fn last_mut(&mut self) -> Option<&mut Item> {
        let last = self.list.len().checked_sub(1)?;
        Some(self.get_mut(last))
    }

    /// `change` says of each item whether it changed it.
    fn update(&mut self, mut change: impl FnMut(&mut Item) -> bool) {
        for index in 0..self.list.len() {
            if change(&mut self.list[index]) {
                self.get_mut(index);
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Conversation {
    items: Items,
    commands: Vec<Command>,
    pub settings: Vec<crate::connection::Setting>,
    pub setting_error: Option<String>,
    /// Whether the Agent has started, and so told what settings it has.
    #[serde(default)]
    ready: bool,
    /// How many applies of model settings wait for the Agent.
    #[serde(default)]
    applying: usize,
    /// What saving or clearing the defaults came to. A window takes it, to show it for a while.
    #[serde(default)]
    pub defaults_feedback: Option<String>,
    #[serde(default)]
    pub default_failures: Vec<String>,
    /// Whether the Agent said that it takes images. `None` until it has.
    #[serde(default)]
    pub takes_images: Option<bool>,
    /// The Context Usage, in percent.
    pub context: Option<f64>,
    pub tokens: Option<crate::connection::Tokens>,
    cumulative: bool,
    pub cost: Option<String>,
    pub quota: Vec<crate::connection::Meter>,
    /// A turn is open from its prompt until its end or failure.
    working: bool,
    /// Whether what is open is the reading of its history, which is no turn.
    loading: bool,
    /// When the open turn started, by the clock of this process.
    #[serde(default, with = "time_since")]
    turn_started: Option<Instant>,
    /// How the latest turn ended. `None` while one is open, and before the first.
    pub turn_end: Option<TurnEnd>,
    /// Whether the user has yet to see how its latest turn went.
    unseen: bool,
    /// Whether the Agent has work that goes on with no turn open, and the Reply that follows it.
    #[serde(default)]
    background: bool,
    /// How many times the items were cleared for a history to be read: an index from before the
    /// last time names another item, or none.
    #[serde(default)]
    loads: u32,
}

impl Conversation {
    /// What a transcript held. Nothing of it grows any further.
    pub fn restored(items: Vec<Item>) -> Self {
        let mut conversation = Self::default();
        conversation.restore(items);
        conversation
    }

    /// Takes back the items that a transcript held. Nothing of them grows any further.
    pub(crate) fn restore(&mut self, items: Vec<Item>) {
        self.items = Items {
            list: items,
            // So the first save writes it whole, without what was damaged.
            saved: Saved::default(),
        };
        self.close();
    }

    /// Drops the items, which the transcript has.
    pub(crate) fn release(&mut self) {
        self.items.clear();
    }

    /// Ends the open turn when its Agent is gone and can tell no more.
    pub fn close(&mut self) {
        self.ended(TurnEnd::Cancelled);
        self.loading = false;
        self.working = false;
        self.turn_started = None;
        self.background = false;
        self.applying = 0;
        self.items.update(|item| match item {
            Item::Reply { ended, .. } | Item::Thought { ended, .. } if !*ended => {
                *ended = true;
                true
            }
            _ => false,
        });
        // The Agent that asked is gone.
        self.cancel_asks();
        self.stop_tool_calls();
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The items, and what the transcript has of them, for the Store to bring up to date.
    pub(crate) fn to_save(&mut self) -> (&[Item], &mut Saved) {
        (&self.items.list, &mut self.items.saved)
    }

    /// Changes when items that had an index are gone.
    pub fn loads(&self) -> u32 {
        self.loads
    }

    /// Whether nothing has been said in it: none of it is there, or on its way.
    pub fn is_new(&self) -> bool {
        self.items.is_empty() && !self.working
    }

    /// The last Reply of the latest turn, as far as it is written. One that only Thoughts cut is
    /// whole, its parts a blank line apart.
    pub fn latest_reply(&self) -> Option<String> {
        let newest_first = self.items.iter().rev();
        let mut parts = Vec::new();
        let mut cut = true;
        for item in newest_first
            .take_while(|item| !matches!(item, Item::User(_)))
            .skip_while(|item| !matches!(item, Item::Reply { .. }))
        {
            match item {
                Item::Reply { text, .. } if cut => {
                    parts.push(text.as_str());
                    cut = false;
                }
                Item::Thought { .. } => cut = true,
                // Another Reply right before is one of its own, as one after background work is.
                _ => break,
            }
        }
        parts.reverse();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// The prompt that has the Agent correct the Blocks of its Replies to the latest prompt of
    /// the user that cannot be drawn. `None` when all can be, or once it was asked to.
    pub fn correction_due(&self) -> Option<String> {
        let mut turns = self.items.rsplit(|item| matches!(item, Item::User(_)));
        let since_user = turns.next()?;
        if since_user
            .iter()
            .any(|item| matches!(item, Item::Correction(_)))
        {
            return None;
        }
        let errors = unreadable_blocks(since_user.iter().filter_map(|item| match item {
            Item::Reply { text, .. } => Some(text.as_str()),
            _ => None,
        }));
        (!errors.is_empty()).then(|| {
            format!(
                "{CORRECTION}\nahi could not draw a Block that you wrote. Write each one below \
                 again, corrected, in a block of its own kind.\n\n- {}",
                errors.join("\n- ")
            )
        })
    }

    /// Whether model settings wait for the Agent.
    pub fn applying(&self) -> bool {
        self.applying > 0
    }

    /// The model settings of the Agent, or `None` while it has yet to tell whether it has any.
    pub fn offered_settings(&self) -> Option<&[crate::connection::Setting]> {
        (self.ready || !self.settings.is_empty()).then_some(&self.settings[..])
    }

    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// The oldest permission request that waits for the user.
    pub fn pending_permission(&self) -> Option<&Permission> {
        self.items.iter().find_map(|item| match item {
            Item::Permission(permission) if permission.outcome.is_none() => Some(permission),
            _ => None,
        })
    }

    fn has_open_question(&self) -> bool {
        let mut items = self.items.iter();
        items.any(|item| matches!(item, Item::Question { outcome: None, .. }))
    }

    pub fn background_work(&self) -> bool {
        self.background
    }

    /// Whether a prompt of its own has a turn open, which background work has not.
    pub fn turn_open(&self) -> bool {
        self.status().at_work()
    }

    /// How long the open turn has been going, if there is one.
    pub fn turn_elapsed(&self) -> Option<Duration> {
        self.turn_started.map(|started| started.elapsed())
    }

    /// Needs you while the Agent waits for an answer. Otherwise a turn is open while its prompt has
    /// no answer yet or its Reply has not ended. A turn that is over is done until it is seen.
    pub fn status(&self) -> Status {
        if self.pending_permission().is_some() || self.has_open_question() {
            Status::NeedsYou
        } else if self.working {
            Status::Working
        } else if self.unseen {
            Status::Done
        } else {
            Status::Idle
        }
    }

    /// What a restored one was saved with.
    pub(crate) fn set_unseen(&mut self, unseen: bool) {
        self.unseen = unseen;
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Settings(settings) => {
                self.settings = settings;
                self.setting_error = None;
            }
            Event::Ready => self.ready = true,
            Event::SettingFailed(error) => self.setting_error = Some(error),
            Event::Applying => self.applying += 1,
            Event::Applied { failures, .. } => {
                self.applying = self.applying.saturating_sub(1);
                self.setting_error = (!failures.is_empty()).then(|| failures.join("\n"));
            }
            Event::DefaultsFeedback(message) => self.defaults_feedback = Some(message),
            Event::DefaultsFailed(failures) => self.default_failures = failures,
            Event::ClearRequested { .. } | Event::ChoicesChecked(_) | Event::Asked(_) => {}
            Event::Usage { context, cost } => {
                self.context = context;
                self.cost = cost;
            }
            Event::Tokens(t) => {
                self.cumulative = t.is_some();
                self.tokens = t;
            }
            Event::CallTokens(t) if !self.cumulative => {
                if let Some(sum) = &mut self.tokens {
                    sum.total = sum.total.saturating_add(t.total);
                    sum.input = sum.input.zip(t.input).map(|(a, b)| a.saturating_add(b));
                    sum.output = sum.output.zip(t.output).map(|(a, b)| a.saturating_add(b));
                } else {
                    self.tokens = Some(t);
                }
            }
            Event::CallTokens(_) => {}
            Event::Quota(q) => self.quota = q,
            Event::Commands(commands) => self.commands = commands,
            // The Registry's to keep, and an image the Server's, which records it as `Recalled`.
            Event::Started(_) | Event::RecalledImage(_) => {}
            Event::TakesImages(takes) => self.takes_images = Some(takes),
            Event::Seen => self.unseen = false,
            Event::BackgroundWork(there) => {
                self.background = there;
                // No end of a turn ends the Reply that followed the work.
                if !there && !self.working {
                    self.end_writing();
                }
            }
            // All of it is about to be replayed, whatever an earlier try left.
            Event::Loading => {
                self.items.clear();
                self.loads += 1;
                self.working = true;
                self.turn_started = None;
                self.loading = true;
            }
            Event::Recalled(part)
                if [CORRECTION, MOCKUP_CORRECTION]
                    .iter()
                    .any(|marker| part.text.starts_with(marker)) =>
            {
                self.push(Item::Correction(part.text));
            }
            Event::Recalled(part) => match self.items.last_mut() {
                // The blocks of one message.
                Some(Item::User(sent)) => sent.join(part, "\n"),
                _ => self.push(Item::User(part)),
            },
            // What waits for the Agent that read it still does.
            Event::Loaded => {
                let applying = self.applying;
                self.close();
                self.applying = applying;
            }
            Event::Prompted(prompt) => self.start_turn(Item::User(prompt)),
            Event::Corrected(text) => self.start_turn(Item::Correction(text)),
            Event::ReplyChunk(chunk) => match self.items.last_mut() {
                Some(Item::Reply { text, ended: false }) => text.push_str(&chunk),
                _ => self.push(Item::Reply {
                    text: chunk,
                    ended: false,
                }),
            },
            Event::ThoughtChunk(chunk) => match self.items.last_mut() {
                Some(Item::Thought { text, ended: false }) => text.push_str(&chunk),
                // Nothing but space is no Thought.
                _ if chunk.trim().is_empty() => {}
                _ => self.push(Item::Thought {
                    text: chunk,
                    ended: false,
                }),
            },
            Event::ToolCalled(call) => match self.tool_call(&call.id) {
                Some(known) => *known = call,
                None => self.push(Item::ToolCall(call)),
            },
            Event::ToolCallUpdated(update) => {
                if let Some(call) = self.tool_call(&update.id) {
                    call.title = update
                        .title
                        .unwrap_or_else(|| std::mem::take(&mut call.title));
                    call.kind = update.kind.unwrap_or(call.kind);
                    call.status = update.status.unwrap_or(call.status);
                    if let Some(content) = update.content {
                        call.content = content;
                    }
                }
            }
            Event::PermissionRequested(request) => {
                let asked = request.tool_call;
                let (title, content) = match self.tool_call(&asked.id) {
                    Some(call) => {
                        let content = asked.content.unwrap_or_else(|| call.content.clone());
                        // What the call has open right above the card is not said twice.
                        let shown = call.expands_by_default() && content == call.content;
                        (
                            asked.title.unwrap_or_else(|| call.title.clone()),
                            if shown { Vec::new() } else { content },
                        )
                    }
                    None => (
                        asked.title.unwrap_or_default(),
                        asked.content.unwrap_or_default(),
                    ),
                };
                self.push(Item::Permission(Permission {
                    id: request.id,
                    title,
                    content,
                    choices: request.choices,
                    outcome: None,
                }));
            }
            Event::PermissionClosed { id, outcome } => {
                self.items.update(|item| {
                    if let Item::Permission(permission) = item
                        && permission.id == id
                        // The Agent of a resumed Session counts from the start again.
                        && permission.outcome.is_none()
                    {
                        permission.outcome = Some(outcome.clone());
                        return true;
                    }
                    false
                });
            }
            Event::QuestionAsked { id, question } => {
                self.push(Item::Question {
                    id,
                    question,
                    outcome: None,
                });
            }
            Event::QuestionClosed { id, outcome } => {
                self.items.update(|item| {
                    if let Item::Question {
                        id: asked,
                        outcome: open @ None,
                        ..
                    } = item
                        && *asked == id
                    {
                        *open = Some(outcome.clone());
                        return true;
                    }
                    false
                });
            }
            Event::TurnEnded => {
                self.ended(TurnEnd::Completed);
                self.end_turn();
            }
            Event::TurnCancelled => {
                self.ended(TurnEnd::Cancelled);
                self.end_turn();
                self.stop_tool_calls();
            }
            Event::Failed(why) => {
                // A dead Agent takes no more of what waits.
                self.applying = 0;
                // Work in the background is lost with a dead Agent, with no turn open for it.
                if self.background {
                    self.turn_end = Some(TurnEnd::Failed(why.clone()));
                }
                self.ended(TurnEnd::Failed(why.clone()));
                self.end_turn();
                self.stop_tool_calls();
                let error = Item::Error(why);
                // A dead Agent reports the same thing for its death and for a prompt it never got.
                let last = self
                    .items
                    .iter()
                    .rfind(|item| !matches!(item, Item::Guidance(_)));
                if last != Some(&error) {
                    self.push(error);
                }
            }
            Event::Needs(guidance) => {
                let guidance = Item::Guidance(guidance);
                if self.items.last() != Some(&guidance) {
                    self.push(guidance);
                }
            }
        }
    }

    fn start_turn(&mut self, prompt: Item) {
        self.working = true;
        self.turn_started = Some(Instant::now());
        self.unseen = true;
        self.turn_end = None;
        self.push(prompt);
    }

    /// Keeps how the open turn, if there is one, ends.
    fn ended(&mut self, end: TurnEnd) {
        if self.working && !self.loading {
            self.turn_end = Some(end);
        }
    }

    /// Nothing waits for the user once the turn is over.
    fn end_turn(&mut self) {
        self.working = false;
        self.turn_started = None;
        self.end_writing();
        self.cancel_asks();
    }

    /// Cancels the permission requests and Questions that still wait.
    fn cancel_asks(&mut self) {
        self.items.update(|item| {
            match item {
                Item::Permission(Permission {
                    outcome: open @ None,
                    ..
                }) => *open = Some(Outcome::Cancelled),
                Item::Question {
                    outcome: open @ None,
                    ..
                } => *open = Some(QuestionOutcome::Cancelled),
                _ => return false,
            }
            true
        });
    }

    fn stop_tool_calls(&mut self) {
        self.items.update(|item| {
            if let Item::ToolCall(call) = item
                && matches!(call.status, ToolStatus::Pending | ToolStatus::InProgress)
            {
                call.status = ToolStatus::Stopped;
                return true;
            }
            false
        });
    }

    fn push(&mut self, item: Item) {
        self.end_writing();
        self.items.push(item);
    }

    /// Ends the Reply or the Thought that is still being written, which is the last item.
    fn end_writing(&mut self) {
        if let Some(Item::Reply { ended: false, .. } | Item::Thought { ended: false, .. }) =
            self.items.last()
            && let Some(Item::Reply { ended, .. } | Item::Thought { ended, .. }) =
                self.items.last_mut()
        {
            *ended = true;
        }
    }

    fn tool_call(&mut self, id: &str) -> Option<&mut ToolCall> {
        let known = |item: &Item| matches!(item, Item::ToolCall(call) if call.id == id);
        let index = self.items.iter().rposition(known)?;
        match self.items.get_mut(index) {
            Item::ToolCall(call) => Some(call),
            _ => None,
        }
    }
}

/// How much of the Thoughts the user sees, in every Session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThoughtLevel {
    Hidden,
    /// One line, which a click opens.
    #[default]
    Line,
    /// All of it, which a click folds.
    Full,
}

impl ThoughtLevel {
    /// As `config.toml` writes it.
    pub fn code(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Line => "line",
            Self::Full => "full",
        }
    }
}

/// What the one line of a Thought says: its first line with text, or while it is written its last
/// one, without the marks of Markdown. "Thought" when no line has more than marks.
pub fn thought_line(text: &str, ended: bool) -> String {
    // A line at a time, so that a fence or a list that is not over cannot hide it.
    let plain = |line: &str| {
        let tree = markdown::to_mdast(line, &ParseOptions::gfm()).ok()?;
        Some(tree.to_string().trim().to_owned()).filter(|plain| !plain.is_empty())
    };
    let mut lines = text.lines();
    let line = if ended {
        lines.find_map(plain)
    } else {
        lines.rev().find_map(plain)
    };
    line.unwrap_or_else(|| tr("Thought", "추론").into())
}

/// The time a turn has taken, in whole seconds: `5s`, `1m 05s`, `1h 02m`.
pub fn elapsed_text(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        tr(
            format!("{hours}h {minutes:02}m"),
            format!("{hours}시간 {minutes}분"),
        )
    } else if minutes > 0 {
        tr(
            format!("{minutes}m {seconds:02}s"),
            format!("{minutes}분 {seconds}초"),
        )
    } else {
        tr(format!("{seconds}s"), format!("{seconds}초"))
    }
}

/// An [`Instant`] as the milliseconds since it, so that each process reads it by its own clock: the
/// clocks of the Server and of a window on another Machine need not agree.
mod time_since {
    use std::time::{Duration, Instant};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(at: &Option<Instant>, to: S) -> Result<S::Ok, S::Error> {
        at.map(|at| at.elapsed().as_millis() as u64).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Instant>, D::Error> {
        let since = Option::<u64>::deserialize(from)?;
        Ok(since.and_then(|since| Instant::now().checked_sub(Duration::from_millis(since))))
    }
}
