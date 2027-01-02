//! The Queued Prompts of a Session: those the user gave while its Agent was working.

use serde::{Deserialize, Serialize};

use crate::connection::Command;
use crate::prompt::{MOST_IMAGES, Prompt};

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
    pub prompt: Prompt,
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

    /// Whether any of them is to go out without the user sending it on.
    pub(crate) fn waits(&self) -> bool {
        !self.held && !self.prompts.is_empty()
    }

    pub fn hold(&mut self) {
        self.held = !self.prompts.is_empty();
    }

    /// Takes the prompts of the next turn, unless they are held, as its one prompt: those up to
    /// the next one that runs one of `commands`, or that one alone, as a Command is read from the
    /// start of a prompt. With no `commands`, as before a restarted Agent lists them, any `/name`
    /// counts: a text that goes alone for nothing is harmless.
    pub fn take_turn(&mut self, commands: &[Command]) -> Option<Prompt> {
        if self.held {
            return None;
        }
        let count = self.next_turn(commands);
        let mut taken = self.prompts.drain(..count).map(|queued| queued.prompt);
        let mut turn = taken.next()?;
        for prompt in taken {
            turn.join(prompt, "\n\n");
        }
        Some(turn)
    }

    /// Whether the prompts of the next turn hold an image.
    pub fn next_has_images(&self, commands: &[Command]) -> bool {
        let next = &self.prompts[..self.next_turn(commands)];
        next.iter().any(|queued| !queued.prompt.images.is_empty())
    }

    /// How many the next turn takes: as [`Queue::take_turn`] says, and no more than one turn can
    /// have images.
    fn next_turn(&self, commands: &[Command]) -> usize {
        let mut prompts = self.prompts.iter();
        let count = match prompts.position(|queued| runs(&queued.prompt.text, commands)) {
            Some(0) => 1,
            Some(before) => before,
            None => self.prompts.len(),
        };
        let mut images = 0;
        let within = self.prompts[..count].iter().take_while(|queued| {
            images += queued.prompt.images.len();
            images <= MOST_IMAGES
        });
        // The first goes whatever it has.
        within.count().max(count.min(1))
    }
}

fn runs(prompt: &str, commands: &[Command]) -> bool {
    prompt.strip_prefix('/').is_some_and(|rest| {
        let name = rest.split(char::is_whitespace).next().unwrap_or(rest);
        !name.is_empty() && (commands.is_empty() || commands.iter().any(|c| c.name == name))
    })
}
