//! A Question that an Agent puts to the user, and the Answers to it. Independent of GPUI.
//!
//! It is read with the same checks from `ahi-cli ask`, from the socket and from a transcript. Only
//! what an Agent asks now is also checked for [`Question::drawable`]: a record of the user is read
//! whatever ahi can draw of it.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::{block::unreadable_blocks, language::tr};

/// Markdown, and the questions that are answered together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Written")]
pub struct Question {
    pub body: String,
    /// Never empty.
    pub questions: Vec<Field>,
}

/// One of the questions of a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Field {
    pub prompt: String,
    #[serde(flatten)]
    pub input: Input,
}

/// How a [`Field`] is answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    /// One of the options, which are distinct and at least one.
    Single {
        options: Vec<String>,
        /// Whether the user may type an answer of their own instead.
        allow_other: bool,
    },
    /// At least one of the options, which are distinct.
    Multi {
        options: Vec<String>,
        allow_other: bool,
    },
    /// A short text.
    Text,
    /// Yes or no.
    Confirm,
}

/// What the user gave for one [`Field`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Answer {
    Confirm(bool),
    Text(String),
    Many(Vec<String>),
}

/// What the user has entered for a [`Field`] so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    /// The indices of the chosen options.
    pub chosen: BTreeSet<usize>,
    /// The text, or the answer of the user's own beside the options.
    pub typed: String,
    pub confirmed: Option<bool>,
}

impl Field {
    /// `None` while `draft` does not answer it.
    pub fn answer(&self, draft: &Draft) -> Option<Answer> {
        let typed = Some(draft.typed.trim()).filter(|typed| !typed.is_empty());
        let chosen = |options: &[String]| -> Vec<String> {
            let chosen = draft.chosen.iter();
            chosen.filter_map(|&i| options.get(i).cloned()).collect()
        };
        match &self.input {
            Input::Single {
                options,
                allow_other,
            } => chosen(options)
                .pop()
                .or_else(|| typed.filter(|_| *allow_other).map(str::to_owned))
                .map(Answer::Text),
            Input::Multi {
                options,
                allow_other,
            } => {
                let mut all = chosen(options);
                all.extend(typed.filter(|_| *allow_other).map(str::to_owned));
                (!all.is_empty()).then_some(Answer::Many(all))
            }
            Input::Text => typed.map(|typed| Answer::Text(typed.to_owned())),
            Input::Confirm => draft.confirmed.map(Answer::Confirm),
        }
    }
}

impl Question {
    /// Why Blocks of the body cannot be drawn, a line for each.
    pub fn drawable(&self) -> Result<(), String> {
        let unreadable = unreadable_blocks([self.body.as_str()]);
        if unreadable.is_empty() {
            Ok(())
        } else {
            Err(unreadable.join("\n"))
        }
    }

    /// The Answers, one for each of the questions in order, once `drafts` answers all of them.
    pub fn answers(&self, drafts: &[Draft]) -> Option<Vec<Answer>> {
        if drafts.len() != self.questions.len() {
            return None;
        }
        let fields = self.questions.iter().zip(drafts);
        fields.map(|(field, draft)| field.answer(draft)).collect()
    }
}

/// A [`Question`] as it is written, not yet checked.
#[derive(Deserialize)]
struct Written {
    /// Markdown shown above the questions: what the user needs to know to answer. It may hold
    /// mermaid Blocks and tables.
    #[serde(default)]
    body: String,
    /// The questions to answer together. At least one.
    questions: Vec<WrittenField>,
}

#[derive(Deserialize)]
struct WrittenField {
    /// The question, as plain text.
    prompt: String,
    /// single: one of the options. multi: any number of them. text: a short text. confirm: yes
    /// or no.
    kind: Kind,
    /// The choices of single and multi. Leave out for text and confirm.
    #[serde(default)]
    options: Vec<String>,
    /// Whether the user may also type an answer of their own to single or multi. Default true.
    #[serde(default)]
    allow_other: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Single,
    Multi,
    Text,
    Confirm,
}

impl TryFrom<Written> for Question {
    type Error = String;

    fn try_from(written: Written) -> Result<Self, String> {
        if written.questions.is_empty() {
            return Err(tr("`questions` is empty", "`questions`가 비어 있습니다").into());
        }
        let questions: Result<_, _> = written.questions.into_iter().map(field).collect();
        Ok(Question {
            body: written.body,
            questions: questions?,
        })
    }
}

fn field(written: WrittenField) -> Result<Field, String> {
    let WrittenField {
        prompt,
        kind,
        options,
        allow_other,
    } = written;
    if prompt.trim().is_empty() {
        return Err(tr("a `prompt` is empty", "`prompt`가 비어 있습니다").into());
    }
    let allow_other = allow_other.unwrap_or(true);
    let input = match kind {
        Kind::Single | Kind::Multi => {
            let mut seen = HashSet::new();
            if options.is_empty()
                || !options
                    .iter()
                    .all(|o| !o.trim().is_empty() && seen.insert(o))
            {
                return Err(tr(
                    format!(
                        "`options` of \"{prompt}\" must be distinct, not blank and at least one"
                    ),
                    format!(
                        "\"{prompt}\"의 `options`는 하나 이상이어야 하며, 비거나 겹칠 수 없습니다"
                    ),
                ));
            }
            match kind {
                Kind::Single => Input::Single {
                    options,
                    allow_other,
                },
                _ => Input::Multi {
                    options,
                    allow_other,
                },
            }
        }
        Kind::Text | Kind::Confirm if !options.is_empty() => {
            return Err(tr(
                format!("\"{prompt}\" takes no `options`"),
                format!("\"{prompt}\"에는 `options`를 쓸 수 없습니다"),
            ));
        }
        Kind::Text => Input::Text,
        Kind::Confirm => Input::Confirm,
    };
    Ok(Field { prompt, input })
}
