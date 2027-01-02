//! `config.toml` in the directory of ahi. The user edits it too. Independent of GPUI.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use toml_edit::{DocumentMut, Item};

use crate::conversation::ThoughtLevel;
use crate::font_size::FontSize;
use crate::language::{Language, tr};
use crate::machines::Machine;
use crate::panes::FIRST_SIDEBAR_WIDTH;

/// `~/.ahi`, or `%APPDATA%\ahi` on Windows. `None` when the OS has no such place.
pub fn directory() -> Option<PathBuf> {
    if cfg!(windows) {
        // The variable, which a program can be given another of, as `install.ps1` goes by it.
        let named = std::env::var_os("APPDATA").filter(|named| !named.is_empty());
        Some(
            named
                .map(PathBuf::from)
                .or_else(dirs::config_dir)?
                .join("ahi"),
        )
    } else {
        Some(dirs::home_dir()?.join(".ahi"))
    }
}

/// What to say when [`directory`] finds none.
pub fn no_home() -> &'static str {
    tr("no home directory", "홈 디렉터리가 없습니다")
}

/// An Agent the user can start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// What to tell the user when the Agent does not start.
    #[serde(default)]
    pub setup: Option<Hint>,
    /// What to tell the user when the Agent wants them to sign in.
    #[serde(default)]
    pub login: Option<Hint>,
    /// What the rows of its Sessions show.
    #[serde(default)]
    pub icon: AgentIcon,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentIcon {
    Claude,
    Codex,
    #[default]
    Bot,
}

/// How the window is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// As the system is.
    System,
    #[default]
    Light,
    Dark,
}

impl ThemeChoice {
    /// As `config.toml` writes it.
    pub fn code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// A Markdown text of `config.toml`: one for both languages, or `{ en = "…", ko = "…" }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Hint {
    Same(String),
    Each { en: String, ko: String },
}

impl Hint {
    /// In the current language.
    pub fn text(&self) -> &str {
        match self {
            Hint::Same(text) => text,
            Hint::Each { en, ko } => tr(en, ko),
        }
    }
}

/// Windows finds no `npx` without the extension.
const NPX: &str = if cfg!(windows) { "npx.cmd" } else { "npx" };

impl Agent {
    fn claude_code() -> Agent {
        Agent {
            name: "Claude Code".into(),
            command: NPX.into(),
            args: vec!["-y".into(), "@agentclientprotocol/claude-agent-acp".into()],
            setup: Some(Hint::Each {
                en: "Claude Code needs Node.js 22 or later. Install it from \
                     <https://nodejs.org>, then restart ahi."
                    .into(),
                ko: "Claude Code를 실행하려면 Node.js 22 이상이 필요합니다. \
                     <https://nodejs.org>에서 설치한 뒤 ahi를 다시 시작하세요."
                    .into(),
            }),
            login: Some(Hint::Each {
                en: "Sign in to Claude Code, then send your message again. In a terminal, run:\n\n\
                     ```sh\nnpx @agentclientprotocol/claude-agent-acp --cli auth login\n```"
                    .into(),
                ko: "Claude Code에 로그인한 뒤 메시지를 다시 보내세요. 터미널에서 다음을 실행하세요.\n\n\
                     ```sh\nnpx @agentclientprotocol/claude-agent-acp --cli auth login\n```"
                    .into(),
            }),
            icon: AgentIcon::Claude,
        }
    }

    fn codex() -> Agent {
        Agent {
            name: "Codex".into(),
            command: NPX.into(),
            args: vec!["-y".into(), "@agentclientprotocol/codex-acp".into()],
            setup: Some(Hint::Each {
                en: "Codex needs Node.js 20 or later. Install it from <https://nodejs.org>, then \
                     restart ahi."
                    .into(),
                ko: "Codex를 실행하려면 Node.js 20 이상이 필요합니다. <https://nodejs.org>에서 \
                     설치한 뒤 ahi를 다시 시작하세요."
                    .into(),
            }),
            login: Some(Hint::Each {
                en: "Sign in to Codex, then send your message again. In a terminal, run:\n\n\
                     ```sh\nnpx @agentclientprotocol/codex-acp cli login\n```"
                    .into(),
                ko: "Codex에 로그인한 뒤 메시지를 다시 보내세요. 터미널에서 다음을 실행하세요.\n\n\
                     ```sh\nnpx @agentclientprotocol/codex-acp cli login\n```"
                    .into(),
            }),
            icon: AgentIcon::Codex,
        }
    }

    fn kiro() -> Agent {
        Agent {
            name: "Kiro".into(),
            command: "kiro-cli".into(),
            args: ["acp", "--agent-engine", "v3"].map(String::from).into(),
            setup: Some(Hint::Each {
                en: "Kiro needs the Kiro CLI. Install it, or update it with `kiro-cli update`, \
                     then restart ahi. On macOS and Linux:\n\n\
                     ```sh\ncurl -fsSL https://cli.kiro.dev/install | bash\n```\n\n\
                     Other ways are at <https://kiro.dev/docs/getting-started/installation/>."
                    .into(),
                ko: "Kiro를 실행하려면 Kiro CLI가 필요합니다. 설치하거나 `kiro-cli update`로 \
                     업데이트한 뒤 ahi를 다시 시작하세요. macOS와 Linux에서는 다음과 같이 \
                     설치합니다.\n\n\
                     ```sh\ncurl -fsSL https://cli.kiro.dev/install | bash\n```\n\n\
                     다른 방법은 <https://kiro.dev/docs/getting-started/installation/>에 있습니다."
                    .into(),
            }),
            login: Some(Hint::Each {
                en: "Sign in to Kiro, then send your message again. In a terminal, run:\n\n\
                     ```sh\nkiro-cli login\n```"
                    .into(),
                ko: "Kiro에 로그인한 뒤 메시지를 다시 보내세요. 터미널에서 다음을 실행하세요.\n\n\
                     ```sh\nkiro-cli login\n```"
                    .into(),
            }),
            icon: AgentIcon::Bot,
        }
    }
}

#[derive(Debug)]
pub struct Config {
    /// `None` until the user has chosen one: the app then speaks that of the system.
    pub language: Option<Language>,
    pub thoughts: ThoughtLevel,
    pub theme: ThemeChoice,
    /// The `name` of the machine that the window was last attached to. `None` is this computer.
    pub machine: Option<String>,
    /// Whether the window lists the machines under their heading.
    pub machines_open: bool,
    /// As chosen: the window may show it narrower.
    pub sidebar_width: f32,
    pub font_size: FontSize,
    /// Those of `[[machine]]`.
    pub machines: Vec<Machine>,
    /// Claude Code, Codex and Kiro when the file lists none. Empty only when it is there and cannot
    /// be read, or lists none that can be.
    pub agents: Vec<Agent>,
    /// What in the file could not be read, for the user to fix.
    pub problems: Vec<String>,
}

impl Config {
    /// `problems` as the user is told of them.
    pub fn shown_problems(&self) -> impl Iterator<Item = String> {
        let problems = self.problems.iter();
        problems.map(|problem| format!("config.toml: {problem}"))
    }

    /// Each value of `file` is read on its own, so that a bad one costs only itself.
    pub fn load(file: &Path) -> Config {
        let mut config = Config {
            language: None,
            thoughts: ThoughtLevel::default(),
            theme: ThemeChoice::default(),
            machine: None,
            machines_open: false,
            sidebar_width: FIRST_SIDEBAR_WIDTH,
            font_size: FontSize::default(),
            machines: Vec::new(),
            agents: Vec::new(),
            problems: Vec::new(),
        };
        let values: Value = match fs::read_to_string(file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Null,
            read => match read
                .map_err(|error| error.to_string())
                .and_then(|text| toml_edit::de::from_str(&text).map_err(|e| e.to_string()))
            {
                Ok(values) => values,
                Err(problem) => {
                    config.problems.push(problem);
                    return config;
                }
            },
        };
        if let Some(language) = values.get("language") {
            match Language::deserialize(language) {
                Ok(language) => config.language = Some(language),
                Err(error) => config.problems.push(format!("language: {error}")),
            }
        }
        if let Some(level) = values.get("thoughts") {
            match ThoughtLevel::deserialize(level) {
                Ok(level) => config.thoughts = level,
                Err(error) => config.problems.push(format!("thoughts: {error}")),
            }
        }
        if let Some(theme) = values.get("theme") {
            match ThemeChoice::deserialize(theme) {
                Ok(theme) => config.theme = theme,
                Err(error) => config.problems.push(format!("theme: {error}")),
            }
        }
        if let Some(machine) = values.get("machine").and_then(Value::as_array) {
            for entry in machine {
                match Machine::deserialize(entry) {
                    Ok(mut machine) => {
                        if machine.name.is_empty() {
                            machine.name.clone_from(&machine.host);
                        }
                        config.machines.push(machine);
                    }
                    Err(error) => config.problems.push(format!("machine: {error}")),
                }
            }
        }
        if let Some(chosen) = values.get("attached") {
            match String::deserialize(chosen) {
                Ok(name) => config.machine = Some(name),
                Err(error) => config.problems.push(format!("attached: {error}")),
            }
        }
        if let Some(open) = values.get("machines_open") {
            match bool::deserialize(open) {
                Ok(open) => config.machines_open = open,
                Err(error) => config.problems.push(format!("machines_open: {error}")),
            }
        }
        if let Some(width) = values.get("sidebar_width") {
            // `nan` and `inf` are no number here either.
            match width.as_f64() {
                Some(width) => config.sidebar_width = width as f32,
                None => config.problems.push("sidebar_width: not a number".into()),
            }
        }
        if let Some(size) = values.get("font_size") {
            match size.as_f64() {
                Some(size) => config.font_size = FontSize::new(size as f32),
                None => config.problems.push("font_size: not a number".into()),
            }
        }
        match values.get("agents").map(Vec::<Value>::deserialize) {
            Some(Ok(entries)) if !entries.is_empty() => {
                for mut entry in entries {
                    // On its own, so that a bad one does not cost the Agent.
                    let icon = entry.as_object_mut().and_then(|entry| entry.remove("icon"));
                    match Agent::deserialize(entry) {
                        Ok(mut agent) => {
                            match icon.map(AgentIcon::deserialize) {
                                Some(Ok(icon)) => agent.icon = icon,
                                Some(Err(error)) => {
                                    let name = &agent.name;
                                    config
                                        .problems
                                        .push(format!("agents: {name}: icon: {error}"));
                                }
                                None => {}
                            }
                            config.agents.push(agent);
                        }
                        Err(error) => config.problems.push(format!("agents: {error}")),
                    }
                }
            }
            Some(Err(error)) => config.problems.push(format!("agents: {error}")),
            _ => config.agents = vec![Agent::claude_code(), Agent::codex(), Agent::kiro()],
        }
        config
    }
}

pub fn save_language(file: &Path, language: Language) -> io::Result<()> {
    save(file, "language", Some(language.code().into()))
}

pub fn save_thoughts(file: &Path, level: ThoughtLevel) -> io::Result<()> {
    save(file, "thoughts", Some(level.code().into()))
}

pub fn save_theme(file: &Path, theme: ThemeChoice) -> io::Result<()> {
    save(file, "theme", Some(theme.code().into()))
}

/// Keeps the name of the machine that the window is attached to, `None` for this computer.
pub fn save_machine(file: &Path, name: Option<&str>) -> io::Result<()> {
    save(file, "attached", name.map(toml_edit::Value::from))
}

/// Keeps whether the list of machines in the window is open.
pub fn save_machines_open(file: &Path, open: bool) -> io::Result<()> {
    save(file, "machines_open", Some(open.into()))
}

/// Keeps the width of the sidebar, in whole pixels.
pub fn save_sidebar_width(file: &Path, width: f32) -> io::Result<()> {
    save(file, "sidebar_width", Some((width.round() as i64).into()))
}

/// Keeps how big the text is.
pub fn save_font_size(file: &Path, size: FontSize) -> io::Result<()> {
    save(file, "font_size", Some((size.pixels() as i64).into()))
}

/// Sets `key` in `file`, or removes it, and keeps everything else in it, comments included. A file
/// that is not TOML is left as it is.
fn save(file: &Path, key: &str, chosen: Option<toml_edit::Value>) -> io::Result<()> {
    let text = match fs::read_to_string(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        read => read?,
    };
    let mut document: DocumentMut = text.parse().map_err(io::Error::other)?;
    let Some(mut new) = chosen else {
        document.remove(key);
        return write(file, &document);
    };
    if let Some(old) = document.get(key).and_then(Item::as_value) {
        // The comment beside the old value.
        *new.decor_mut() = old.decor().clone();
    }
    document[key] = Item::Value(new);
    write(file, &document)
}

fn write(file: &Path, document: &DocumentMut) -> io::Result<()> {
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    fs::write(file, document.to_string())
}
