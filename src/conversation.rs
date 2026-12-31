//! What one Session holds: the items of its conversation, changed only by the [`Event`]s of its
//! connection. Independent of GPUI.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::connection::{Command, Event};
use crate::guidance::Guidance;

/// As stored, one on a line of a transcript: a kind that a version does not know is left out of
/// what it reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Item {
    /// What the user sent.
    User(String),
    /// Markdown the Agent wrote in one turn, up to a tool call. It grows until `ended`.
    Reply {
        text: String,
        ended: bool,
    },
    ToolCall(ToolCall),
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
#[derive(Debug)]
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
    Done,
}

#[derive(Debug, Default)]
pub struct Conversation {
    items: Vec<Item>,
    commands: Vec<Command>,
    /// A turn is open from its prompt until its end or failure.
    working: bool,
}

impl Conversation {
    /// What a transcript held. Nothing of it grows any further.
    pub fn restored(mut items: Vec<Item>) -> Self {
        for item in &mut items {
            if let Item::Reply { ended, .. } = item {
                *ended = true;
            }
        }
        Self {
            items,
            ..Self::default()
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// A turn is open while its prompt has no answer yet or its Reply has not ended.
    pub fn status(&self) -> Status {
        if self.working {
            Status::Working
        } else {
            Status::Done
        }
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Commands(commands) => self.commands = commands,
            // The Registry's to keep.
            Event::Started(_) => {}
            Event::Prompted(text) => {
                self.working = true;
                self.items.push(Item::User(text));
            }
            Event::ReplyChunk(chunk) => match self.items.last_mut() {
                Some(Item::Reply { text, ended: false }) => text.push_str(&chunk),
                _ => self.items.push(Item::Reply {
                    text: chunk,
                    ended: false,
                }),
            },
            Event::ToolCalled(call) => match self.tool_call(&call.id) {
                Some(known) => *known = call,
                None => {
                    self.end_reply();
                    self.items.push(Item::ToolCall(call));
                }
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
            Event::TurnEnded => {
                self.working = false;
                self.end_reply();
            }
            Event::Failed(why) => {
                self.working = false;
                self.end_reply();
                let error = Item::Error(why);
                // A dead Agent reports the same thing for its death and for a prompt it never got.
                let last = self
                    .items
                    .iter()
                    .rfind(|item| !matches!(item, Item::Guidance(_)));
                if last != Some(&error) {
                    self.items.push(error);
                }
            }
            Event::Needs(guidance) => {
                let guidance = Item::Guidance(guidance);
                if self.items.last() != Some(&guidance) {
                    self.items.push(guidance);
                }
            }
        }
    }

    fn end_reply(&mut self) {
        if let Some(Item::Reply { ended, .. }) = self.items.last_mut() {
            *ended = true;
        }
    }

    fn tool_call(&mut self, id: &str) -> Option<&mut ToolCall> {
        self.items.iter_mut().rev().find_map(|item| match item {
            Item::ToolCall(call) if call.id == id => Some(call),
            _ => None,
        })
    }
}
