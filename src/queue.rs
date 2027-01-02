//! The Queued Prompts of a Session: those the user gave while its Agent was working.

use serde::{Deserialize, Serialize};

use crate::connection::Command;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    /// The next to be sent first.
    pub prompts: Vec<QueuedPrompt>,
    /// Whether they wait for the user to send them on. Only with prompts in it.
    pub held: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    /// Unique within the Server.
    pub id: u64,
    pub text: String,
}

impl Queue {
    /// A new prompt also sends on those that are held.
    pub fn push(&mut self, prompt: QueuedPrompt) {
        self.prompts.push(prompt);
        self.held = false;
    }

    pub fn remove(&mut self, id: u64) -> Option<QueuedPrompt> {
        let at = self.prompts.iter().position(|prompt| prompt.id == id)?;
        let removed = self.prompts.remove(at);
        self.held &= !self.prompts.is_empty();
        Some(removed)
    }

    pub fn hold(&mut self) {
        self.held = !self.prompts.is_empty();
    }

    /// Takes the prompts of the next turn, unless they are held, as its one prompt: those up to
    /// the next one that runs one of `commands`, or that one alone, as a Command is read from the
    /// start of a prompt. With no `commands`, as before a restarted Agent lists them, any `/name`
    /// counts: a text that goes alone for nothing is harmless.
    pub fn take_turn(&mut self, commands: &[Command]) -> Option<String> {
        if self.held {
            return None;
        }
        let mut prompts = self.prompts.iter();
        let count = match prompts.position(|prompt| runs(&prompt.text, commands)) {
            Some(0) => 1,
            Some(before) => before,
            None => self.prompts.len(),
        };
        let texts: Vec<String> = self.prompts.drain(..count).map(|p| p.text).collect();
        (!texts.is_empty()).then(|| texts.join("\n\n"))
    }
}

fn runs(prompt: &str, commands: &[Command]) -> bool {
    prompt.strip_prefix('/').is_some_and(|rest| {
        let name = rest.split(char::is_whitespace).next().unwrap_or(rest);
        !name.is_empty() && (commands.is_empty() || commands.iter().any(|c| c.name == name))
    })
}
