//! `/model` and `/effort`, which ahi handles for an Agent that offers the setting. Independent of
//! GPUI.

use crate::connection::{Command, Setting};
use crate::language::tr;

/// What becomes of the prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum ModelCommand {
    /// It is for the Agent.
    Pass,
    /// It may be a command of ahi: the Agent has yet to tell its settings, or an apply that waits
    /// for it may yet offer the setting.
    Wait,
    /// The model picker opens with the setting of the id `row` highlighted, or the effort.
    Open {
        row: Option<String>,
        /// The title of the setting and what was typed, when no choice of it has that.
        unmatched: Option<(String, String)>,
    },
    /// The setting of `id` is to be `value`.
    Apply { id: String, value: String },
}

/// A command of ahi, for one of the settings.
struct Ours {
    name: &'static str,
    /// Whether it is for `setting`.
    sets: fn(setting: &Setting) -> bool,
    /// In English and in Korean.
    description: (&'static str, &'static str),
}

const OURS: [Ours; 2] = [
    Ours {
        name: "model",
        sets: |setting| setting.model,
        description: ("Choose the model", "모델 선택"),
    },
    Ours {
        name: "effort",
        sets: |setting| setting.effort,
        description: ("Choose the reasoning effort", "추론 강도 선택"),
    },
];

impl Ours {
    fn setting<'a>(&self, settings: &'a [Setting]) -> Option<&'a Setting> {
        settings.iter().find(|s| (self.sets)(s))
    }
}

/// What `text` asks for, with `None` for `settings` that the Agent has yet to tell, and `applying`
/// while some wait for it.
pub fn interpret(text: &str, settings: Option<&[Setting]>, applying: bool) -> ModelCommand {
    // A command is one line, which starts with it.
    let line = text.trim_end();
    let (word, value) = line.split_once(' ').unwrap_or((line, ""));
    let ours = word
        .strip_prefix('/')
        .and_then(|name| OURS.iter().find(|our| our.name == name));
    let Some(ours) = ours.filter(|_| !line.contains('\n')) else {
        return ModelCommand::Pass;
    };
    let Some(settings) = settings else {
        return ModelCommand::Wait;
    };
    let Some(setting) = ours.setting(settings) else {
        return if applying {
            ModelCommand::Wait
        } else {
            ModelCommand::Pass
        };
    };
    let row = (!setting.model).then(|| setting.id.clone());
    let value = value.trim();
    if value.is_empty() {
        return ModelCommand::Open {
            row,
            unmatched: None,
        };
    }
    let same = |other: &str| other.to_lowercase() == value.to_lowercase();
    let mut choices = setting.choices.iter();
    // An id before a name, should one choice be named as another is identified.
    let found = choices
        .clone()
        .find(|(id, _)| same(id))
        .or_else(|| choices.find(|(_, name)| same(name)));
    match found {
        Some((value, _)) => ModelCommand::Apply {
            id: setting.id.clone(),
            value: value.clone(),
        },
        None => ModelCommand::Open {
            row,
            unmatched: Some((setting.title(), value.to_owned())),
        },
    }
}

/// What `/` completes to: the commands of ahi for the settings that are offered, then those of the
/// Agent that they do not replace.
pub fn completions(agent: &[Command], settings: &[Setting]) -> Vec<Command> {
    let ours: Vec<Command> = OURS
        .iter()
        .filter(|our| our.setting(settings).is_some())
        .map(|our| Command {
            name: our.name.to_owned(),
            description: tr(our.description.0, our.description.1).to_owned(),
        })
        .collect();
    let others = agent
        .iter()
        .filter(|command| !ours.iter().any(|our| our.name == command.name))
        .cloned();
    ours.iter().cloned().chain(others).collect()
}
