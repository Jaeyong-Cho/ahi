//! What one Session holds: the items of its conversation, changed only by the [`Event`]s of its
//! connection. Independent of GPUI.

use crate::connection::Event;
use crate::guidance::Guidance;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// What the user sent.
    User(String),
    /// The Markdown the Agent wrote in one turn. It grows until `ended`.
    Reply { text: String, ended: bool },
    /// Why a turn, or the Agent itself, failed, in the words of whoever reported it.
    Error(String),
    /// What the user has to do about the error before it.
    Guidance(Guidance),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Working,
    NeedsYou,
    Done,
}

#[derive(Debug, Default)]
pub struct Conversation {
    items: Vec<Item>,
}

impl Conversation {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// A turn is open while its prompt has no answer yet or its Reply has not ended.
    pub fn status(&self) -> Status {
        match self.items.last() {
            Some(Item::User(_) | Item::Reply { ended: false, .. }) => Status::Working,
            _ => Status::Done,
        }
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Prompted(text) => self.items.push(Item::User(text)),
            Event::ReplyChunk(chunk) => match self.items.last_mut() {
                Some(Item::Reply { text, ended: false }) => text.push_str(&chunk),
                _ => self.items.push(Item::Reply {
                    text: chunk,
                    ended: false,
                }),
            },
            // What the Agent writes next is apart from what it wrote before the tool call. Markdown
            // would otherwise read the two as one line, and miss a heading that starts the second.
            Event::ToolCalled => {
                if let Some(Item::Reply { text, ended: false }) = self.items.last_mut()
                    && !text.ends_with("\n\n")
                {
                    text.push_str("\n\n");
                }
            }
            Event::TurnEnded => match self.items.last_mut() {
                Some(Item::Reply { ended, .. }) => *ended = true,
                // The Agent ended its turn without a word.
                Some(Item::User(_)) => self.items.push(Item::Reply {
                    text: String::new(),
                    ended: true,
                }),
                _ => {}
            },
            Event::Failed(why) => {
                if let Some(Item::Reply { ended, .. }) = self.items.last_mut() {
                    *ended = true;
                }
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
}
