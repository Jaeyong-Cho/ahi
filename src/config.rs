//! `config.toml` in the directory of hai. The user edits it too. Independent of GPUI.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, value};

use crate::language::Language;

/// `~/.hai`, or `%APPDATA%\hai` on Windows. `None` when the OS has no such place.
pub fn directory() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(dirs::config_dir()?.join("hai"))
    } else {
        Some(dirs::home_dir()?.join(".hai"))
    }
}

/// An Agent the user can start.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Agent {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    /// `None` until the user has chosen one: the app then speaks that of the system.
    pub language: Option<Language>,
}

impl Config {
    /// The default when `file` is missing, unreadable or malformed.
    pub fn load(file: &Path) -> Config {
        fs::read_to_string(file)
            .ok()
            .and_then(|text| toml_edit::de::from_str(&text).ok())
            .unwrap_or_default()
    }
}

/// Sets the language in `file` and keeps everything else in it, comments included. A file that is
/// not TOML is left as it is.
pub fn save_language(file: &Path, language: Language) -> io::Result<()> {
    let text = match fs::read_to_string(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        read => read?,
    };
    let mut document: DocumentMut = text.parse().map_err(io::Error::other)?;
    let mut new = value(language.code());
    if let Some(old) = document.get("language").and_then(Item::as_value) {
        // The comment beside the old value.
        *new.as_value_mut().expect("a value").decor_mut() = old.decor().clone();
    }
    document["language"] = new;
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    fs::write(file, document.to_string())
}
