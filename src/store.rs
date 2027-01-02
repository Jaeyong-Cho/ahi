//! What outlives the app, in the directory of ahi. Independent of GPUI.
//!
//! - `spaces.json`: the Spaces, each as a [`SpaceEntry`].
//! - `layout.json`: the tabs of each Space, as a [`SpaceLayout`].
//! - `agent-model-defaults.json`: the confirmed settings for new Sessions, by Agent name.
//! - `sessions/<key>/session.json`: the [`Record`] of a Session, one file each, so that together
//!   they are the index and a damaged one costs only its Session.
//! - `sessions/<key>/transcript.jsonl`: its items, one on a line. A later line may say what an item
//!   before it became, as a [`Changed`].
//! - `sessions/<key>/images/<file>`: the images of its prompts, which its items and queue name.
//!
//! A file is written beside itself and then renamed over itself, so that it is whole whenever the
//! app dies. A transcript also has lines added to it, so that a save costs what changed and not the
//! length of the conversation. One that is cut off then is left out, which leaves what was there.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::conversation::{Item, Saved, Status, TurnEnd};
use crate::prompt::{Image, ImageKind};
use crate::queue::Queue;
use crate::registry::SpaceId;

const SPACES: &str = "spaces.json";
const LAYOUT: &str = "layout.json";
const AGENT_DEFAULTS: &str = "agent-model-defaults.json";
const RECORD: &str = "session.json";
const TRANSCRIPT: &str = "transcript.jsonl";
const IMAGES: &str = "images";

pub(crate) type ModelDefaults = Vec<(String, String)>;
pub(crate) type AgentDefaults = BTreeMap<String, ModelDefaults>;

/// The session that the Agent knows a Session by.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSession {
    pub id: String,
    /// Whether the Agent said that it can load it again.
    pub loads: bool,
    /// Whether ahi has yet to read its history, as of one made outside: loading it keeps what the
    /// Agent replays.
    #[serde(default)]
    pub unread: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Record {
    pub tokens: Option<crate::connection::Tokens>,
    /// That of the Space. `None` in a record of before there were ids.
    #[serde(default)]
    pub space: Option<SpaceId>,
    /// The directory of the Space.
    pub directory: PathBuf,
    /// Where the Agent works. `None`, as in a record of before there was one, is `directory`.
    pub working_directory: Option<PathBuf>,
    /// The name of the directory of the record of its Parent.
    pub parent: Option<String>,
    /// The title it was given, if it was.
    pub name: Option<String>,
    /// The name of the Agent in `config.toml`.
    pub agent: String,
    pub acp: Option<AcpSession>,
    /// The model settings its Agent is to hold when it is reopened, as ids and values.
    #[serde(default)]
    pub settings: Vec<(String, String)>,
    /// The Role it was started with, which it is given again when reopened.
    #[serde(default)]
    pub role: Option<String>,
    pub title: Option<String>,
    /// The last one. A restored Session has no turn open, whatever it says.
    pub status: Status,
    /// Whether the user has yet to close it. A record of before there was closing is of a closed one.
    #[serde(default)]
    pub open: bool,
    /// How the last turn ended.
    #[serde(default)]
    pub turn_end: Option<TurnEnd>,
    /// Whether no `ahi-cli wait` of its Parent has told of that.
    #[serde(default)]
    pub untold: bool,
    /// Whether the user ever prompted it, which keeps a Child open.
    #[serde(default)]
    pub prompted: bool,
    /// Whether its Agent said that it takes images, for while none runs.
    #[serde(default)]
    pub takes_images: Option<bool>,
    /// The Queued Prompts. Restored, they are held.
    #[serde(default)]
    pub queue: Queue,
    /// Milliseconds since the Unix epoch.
    pub created: u64,
    pub changed: u64,
}

/// A Space, in the order they were made.
#[derive(Debug, Serialize, Deserialize)]
#[serde(from = "Listed")]
pub struct SpaceEntry {
    /// `None` in what was stored before there were ids, when a directory was one Space.
    pub id: Option<SpaceId>,
    pub directory: PathBuf,
}

/// A [`SpaceEntry`] as it is read.
#[derive(Deserialize)]
#[serde(untagged)]
enum Listed {
    /// As stored before there were ids.
    Directory(PathBuf),
    Space {
        id: SpaceId,
        directory: PathBuf,
    },
}

impl From<Listed> for SpaceEntry {
    fn from(listed: Listed) -> Self {
        let (id, directory) = match listed {
            Listed::Directory(directory) => (None, directory),
            Listed::Space { id, directory } => (Some(id), directory),
        };
        Self { id, directory }
    }
}

/// The tabs of a Space, in their order.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceLayout {
    /// `None` in what was stored before there were ids.
    #[serde(default)]
    pub space: Option<SpaceId>,
    pub directory: PathBuf,
    pub tabs: Vec<SavedTab>,
}

/// A tab as it outlives the Server. A Session is named by the directory of its record.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedTab {
    /// With the last directory of its shell, and the open Session that takes its place.
    Terminal {
        directory: PathBuf,
        name: Option<String>,
        session: Option<String>,
    },
    /// A Session with a tab of its own.
    Session(String),
}

/// The line of a transcript that says what the item of this index, counting the lines of items from
/// 0, became.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Changed<T> {
    Changed(usize, T),
}

pub struct StoredSession {
    /// The name of its directory.
    pub key: String,
    pub record: Record,
    /// `None` for a closed one, whose items only [`Store::read_items`] reads.
    pub items: Option<Vec<Item>>,
}

#[derive(Default)]
pub struct Stored {
    pub spaces: Vec<SpaceEntry>,
    /// Empty in what was stored before there was one.
    pub layout: Vec<SpaceLayout>,
    pub(crate) agent_defaults: AgentDefaults,
    /// The oldest first.
    pub sessions: Vec<StoredSession>,
    /// What could not be read, for the user to know.
    pub problems: Vec<String>,
}

pub struct Store {
    directory: PathBuf,
}

impl Store {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// Everything that can be read. A file with anything unreadable in it is copied to `.bak`, as
    /// the next save rewrites it.
    pub fn load(&self) -> Stored {
        let mut stored = Stored::default();
        let spaces = self.directory.join(SPACES);
        if let Some(spaces) = read_json(&spaces, &mut stored.problems) {
            stored.spaces = spaces;
        }
        if let Some(layout) = read_json(&self.directory.join(LAYOUT), &mut stored.problems) {
            stored.layout = layout;
        }
        if let Some(defaults) =
            read_json(&self.directory.join(AGENT_DEFAULTS), &mut stored.problems)
        {
            stored.agent_defaults = defaults;
        }
        let sessions = self.directory.join("sessions");
        let entries = match fs::read_dir(&sessions) {
            Ok(entries) => entries,
            Err(error) => {
                report(&sessions, &error, &mut stored.problems);
                return stored;
            }
        };
        for entry in entries.flatten() {
            let directory = entry.path();
            let record = read_json::<Record>(&directory.join(RECORD), &mut stored.problems);
            let Some(record) = record else {
                continue;
            };
            let key = entry.file_name().to_string_lossy().into_owned();
            let items = record
                .open
                .then(|| self.read_items(&key, &mut stored.problems));
            let items = match items.transpose() {
                Ok(items) => items,
                Err(why) => {
                    stored.problems.push(why);
                    continue;
                }
            };
            stored.sessions.push(StoredSession { key, record, items });
        }
        stored
            .sessions
            .sort_by(|a, b| (a.record.created, &a.key).cmp(&(b.record.created, &b.key)));
        stored
    }

    /// The items of the Session, with what of them could not be read added to `problems`. Fails
    /// when the transcript is there and cannot be read: a Session shown without them would be
    /// saved over them.
    pub fn read_items(&self, key: &str, problems: &mut Vec<String>) -> Result<Vec<Item>, String> {
        let file = self.directory.join("sessions").join(key).join(TRANSCRIPT);
        read_transcript(&file, problems).map_err(|error| format!("{}: {error}", file.display()))
    }

    /// Whether the transcript of the Session has anything in it.
    pub fn has_items(&self, key: &str) -> bool {
        let file = self.directory.join("sessions").join(key).join(TRANSCRIPT);
        fs::metadata(file).is_ok_and(|file| file.len() > 0)
    }

    pub fn save_spaces(&self, spaces: &[SpaceEntry]) -> io::Result<()> {
        write(&self.directory.join(SPACES), &serde_json::to_vec(spaces)?)
    }

    pub fn save_layout(&self, layout: &[SpaceLayout]) -> io::Result<()> {
        write(&self.directory.join(LAYOUT), &serde_json::to_vec(layout)?)
    }

    pub(crate) fn save_agent_defaults(&self, defaults: &AgentDefaults) -> io::Result<()> {
        write(
            &self.directory.join(AGENT_DEFAULTS),
            &serde_json::to_vec(defaults)?,
        )
    }

    /// `saved` is what the transcript has of `items`, and then what it has come to have.
    pub fn save_session(
        &self,
        key: &str,
        record: &Record,
        items: &[Item],
        saved: &mut Saved,
    ) -> io::Result<()> {
        let directory = self.directory.join("sessions").join(key);
        // When it fails, it is as if nothing was saved, and the next save writes it whole.
        *saved = save_transcript(&directory.join(TRANSCRIPT), items, std::mem::take(saved))?;
        // The record last: a Session is there once it has one.
        self.save_record(key, record)
    }

    /// Saves the Session but for its items, which stay as the transcript has them.
    pub fn save_record(&self, key: &str, record: &Record) -> io::Result<()> {
        let directory = self.directory.join("sessions").join(key);
        write(&directory.join(RECORD), &serde_json::to_vec(record)?)
    }

    /// When the record of the Session was last saved.
    pub fn saved_at(&self, key: &str) -> io::Result<SystemTime> {
        let directory = self.directory.join("sessions").join(key);
        fs::metadata(directory.join(RECORD))?.modified()
    }

    /// Removes the directory of the Session. The record goes last, so that a removal cut off
    /// midway leaves a closed one for the next to remove, never files without a record.
    pub fn remove_session(&self, key: &str) -> io::Result<()> {
        let directory = self.directory.join("sessions").join(key);
        gone(fs::remove_dir_all(directory.join(IMAGES)))?;
        gone(fs::remove_file(directory.join(TRANSCRIPT)))?;
        gone(fs::remove_dir_all(directory))
    }

    /// Writes an image of a prompt of the Session, under a name of its own.
    pub fn save_image(&self, key: &str, mime: ImageKind, data: &[u8]) -> io::Result<Image> {
        static SAVED: AtomicU64 = AtomicU64::new(0);
        // The time tells the files of this process from those of the ones before it.
        let time = SystemTime::now().duration_since(UNIX_EPOCH);
        let time = time.unwrap_or_default().as_nanos();
        let number = SAVED.fetch_add(1, Ordering::Relaxed);
        let file = format!("{time:x}-{number}.{}", mime.extension());
        write(&self.image(key, &file)?, data)?;
        Ok(Image { file, mime })
    }

    pub fn read_image(&self, key: &str, file: &str) -> io::Result<Vec<u8>> {
        fs::read(self.image(key, file)?)
    }

    pub(crate) fn remove_images<'a>(&self, key: &str, images: impl IntoIterator<Item = &'a Image>) {
        for image in images {
            self.remove_image(key, &image.file);
        }
    }

    pub fn remove_image(&self, key: &str, file: &str) {
        if let Ok(path) = self.image(key, file) {
            // One that is left behind costs only its space.
            let _ = fs::remove_file(path);
        }
    }

    /// Where the image `file` of the Session is. `file` is what a window or a record says, so it
    /// is refused unless it is a bare name.
    fn image(&self, key: &str, file: &str) -> io::Result<PathBuf> {
        if Path::new(file).file_name() != Some(file.as_ref()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let session = self.directory.join("sessions").join(key);
        Ok(session.join(IMAGES).join(file))
    }
}

/// What was already gone is removed.
fn gone(removed: io::Result<()>) -> io::Result<()> {
    removed.or_else(|error| match error.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    })
}

/// Reports `error` unless it says that there is no such file.
fn report(file: &Path, error: &io::Error, problems: &mut Vec<String>) {
    if error.kind() != io::ErrorKind::NotFound {
        problems.push(format!("{}: {error}", file.display()));
    }
}

fn keep_aside(file: &Path, problem: impl std::fmt::Display, problems: &mut Vec<String>) {
    let mut aside = file.as_os_str().to_owned();
    aside.push(".bak");
    let _ = fs::copy(file, aside);
    problems.push(format!("{}: {problem}", file.display()));
}

fn read_json<T: DeserializeOwned>(file: &Path, problems: &mut Vec<String>) -> Option<T> {
    let bytes = fs::read(file)
        .map_err(|error| report(file, &error, problems))
        .ok()?;
    serde_json::from_slice(&bytes)
        .map_err(|error| keep_aside(file, error, problems))
        .ok()
}

/// Adds to the transcript what it lacks of `items`, or writes it whole when it has none of them or
/// has doubled since it last was, so that what was replaced does not pile up.
fn save_transcript(file: &Path, items: &[Item], saved: Saved) -> io::Result<Saved> {
    let mut lines = Vec::new();
    if saved.items > 0
        && let Ok(mut transcript) = fs::OpenOptions::new().append(true).open(file)
        && transcript.metadata()?.len() < saved.whole * 2
    {
        for index in saved.changed {
            add_line(&mut lines, &Changed::Changed(index, &items[index]))?;
        }
        for item in &items[saved.items..] {
            add_line(&mut lines, item)?;
        }
        transcript.write_all(&lines)?;
        return Ok(Saved {
            items: items.len(),
            whole: saved.whole,
            ..Saved::default()
        });
    }
    for item in items {
        add_line(&mut lines, item)?;
    }
    write(file, &lines)?;
    Ok(Saved {
        items: items.len(),
        whole: lines.len() as u64,
        ..Saved::default()
    })
}

fn add_line(lines: &mut Vec<u8>, line: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *lines, line)?;
    lines.push(b'\n');
    Ok(())
}

/// The items of the lines that can be read. There are none without a file.
fn read_transcript(file: &Path, problems: &mut Vec<String>) -> io::Result<Vec<Item>> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut unread = 0;
    // With a place for an item that cannot be read, which a change after it counts.
    let mut items: Vec<Option<Item>> = Vec::new();
    for line in bytes.split(|&byte| byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        if let Ok(item) = serde_json::from_slice(line) {
            items.push(Some(item));
        } else if let Ok(Changed::Changed(index, item)) = serde_json::from_slice(line) {
            match items.get_mut(index) {
                Some(place) => *place = Some(item),
                None => unread += 1,
            }
        } else {
            unread += 1;
            items.push(None);
        }
    }
    if unread > 0 {
        keep_aside(file, format!("{unread} unreadable line(s)"), problems);
    }
    Ok(items.into_iter().flatten().collect())
}

fn write(file: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    let mut beside = file.as_os_str().to_owned();
    beside.push(".tmp");
    fs::write(&beside, contents)?;
    fs::rename(beside, file)
}
