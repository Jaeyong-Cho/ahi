//! What is Kiro's alone: the custom agent `ahi`, whose system prompt stands in for the MCP server
//! of ahi (ADR 0011). [`crate::connection`] speaks ACP with it. Independent of GPUI.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::language::tr;
use crate::mcp;

/// The custom agent that ahi has Kiro run.
pub const AGENT: &str = "ahi";

/// The description in the file that ahi writes. Kiro names an agent by its `name:` line, not by its
/// file, and offers the description with it: this is how ahi knows that the `ahi` on offer is its own.
const DESCRIPTION: &str = "Kiro as it runs in ahi";

/// The line by which ahi knows a file that it wrote. One without it is the user's.
const MARKER: &str = "# ahi writes this file, and replaces what is in it.";

/// What Kiro needs to know beyond [`mcp::instructions`], which names Claude Code where it differs.
const OF_KIRO: &str = "
You run in Kiro. Leave no work running in the background: a Session may close as soon as its turn \
ends.
";

/// As [`OF_KIRO`], where there are the commands of `ahi-cli`.
const COMMANDS_OF_KIRO: &str = "
You have no tool for subagents: when a skill asks for a subagent, `ahi-cli start` each part \
instead, then `ahi-cli wait`. `--role` is not for Kiro.

`ahi-cli ask` and `ahi-cli wait` can take long. Give the shell command that runs one a `timeout` of \
1800000, and leave `run_in_background` false: a command in the background does not keep your turn \
open.

Where a heredoc fails, as it can in your sandbox, pipe the JSON with printf: \
`printf '%s' '<json>' | ahi-cli ask`.
";

/// The agent `ahi` that Kiro offers in a session.
pub struct Offer<'a> {
    /// Where Kiro has it from.
    pub origin: &'a str,
    pub description: &'a str,
}

/// Writes the agent where Kiro looks for it, and says where that is.
pub fn write_agent() -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or_else(|| crate::config::no_home().to_owned())?;
    let folder = folder(std::env::var_os("KIRO_HOME"), &home);
    let file = folder.join("agents").join(format!("{AGENT}.md"));
    write(&file)?;
    Ok(file)
}

/// The folder of Kiro: `named` by `KIRO_HOME`, which Kiro takes only if it is an absolute path
/// that is neither the root nor holds the home directory, or else `~/.kiro`.
fn folder(named: Option<OsString>, home: &Path) -> PathBuf {
    named
        .map(PathBuf::from)
        .filter(|named| named.is_absolute() && !home.starts_with(named))
        .unwrap_or_else(|| home.join(".kiro"))
}

fn definition() -> String {
    let commands = if cfg!(unix) { COMMANDS_OF_KIRO } else { "" };
    format!(
        "---\n{MARKER}\nname: {AGENT}\ndescription: {DESCRIPTION}\n\
         tools: [\"read\", \"write\", \"shell\", \"web\", \"@mcp\"]\n---\n{}{OF_KIRO}{commands}",
        mcp::instructions()
    )
}

/// Has `file` hold the agent, and leaves one of the user as it is. Written whole, as the Agents of
/// several Sessions start at once.
fn write(file: &Path) -> Result<(), String> {
    let text = definition();
    let failed = |error: std::io::Error| {
        let file = file.display();
        tr(
            format!("ahi could not write the Kiro agent file {file}: {error}"),
            format!("Kiro agent 파일 {file}을(를) 쓰지 못했습니다: {error}"),
        )
    };
    match std::fs::read(file) {
        Ok(held) if held == text.as_bytes() => return Ok(()),
        Ok(held) if !held.split(|b| *b == b'\n').any(|l| l == MARKER.as_bytes()) => {
            let file = file.display();
            return Err(tr(
                format!(
                    "{file} is not a file that ahi wrote, and ahi does not change it. Move it out \
                     of `agents`, then send your message again. To keep it there, change both its \
                     file name and its `name:` line."
                ),
                format!(
                    "{file}은(는) ahi가 쓴 파일이 아니어서 바꾸지 않습니다. `agents` 밖으로 옮긴 뒤 \
                     메시지를 다시 보내세요. 그 안에 두려면 파일 이름과 `name:` 줄을 모두 바꾸세요."
                ),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    static WRITES: AtomicUsize = AtomicUsize::new(0);
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    // Not `.md`, so that Kiro does not read it.
    let new = file.with_extension(format!("{}-{write}.tmp", std::process::id()));
    file.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&new, text))
        .and_then(|()| std::fs::rename(&new, file))
        .map_err(failed)
}

/// Why Kiro does not run the agent of `file` in a session of `directory`, if it does not.
/// `current` is the mode it says it has, and `offer` the agent `ahi` that it offers, if it does.
pub fn refusal(
    file: &Path,
    directory: &Path,
    current: &str,
    offer: Option<Offer>,
) -> Option<String> {
    // In the home directory the file of ahi is also that of the workspace.
    let own = directory.join(".kiro/agents");
    let is_ours = || {
        let theirs = own.join(format!("{AGENT}.md")).canonicalize();
        theirs.is_ok_and(|theirs| file.canonicalize().is_ok_and(|ours| ours == theirs))
    };
    let origin = offer.as_ref().map(|offer| match offer.origin {
        "workspace" if is_ours() => "user",
        origin => origin,
    });
    let folder = file.parent().unwrap_or(file).display();
    let file = file.display();
    match origin {
        // It accepts a mode that it does not have, and says nothing.
        None => Some(tr(
            format!("Kiro does not offer the agent `{AGENT}` of {file}. It has `{current}`."),
            format!(
                "Kiro가 {file}의 agent `{AGENT}`을(를) 제공하지 않습니다. 현재는 `{current}`입니다."
            ),
        )),
        Some("workspace") => {
            let own = own.display();
            Some(tr(
                format!(
                    "This workspace has an agent of its own named `{AGENT}`, which takes the \
                     place of that of ahi. In {own}, change its `name:` line, or move the file out \
                     of `agents`, then send your message again."
                ),
                format!(
                    "이 작업 폴더에 `{AGENT}`라는 agent가 있어 ahi의 agent를 대신합니다. \
                     {own}에서 그 파일의 `name:` 줄을 바꾸거나 파일을 `agents` 밖으로 옮긴 뒤 \
                     메시지를 다시 보내세요."
                ),
            ))
        }
        Some(_) if offer.is_some_and(|offer| offer.description != DESCRIPTION) => Some(tr(
            format!(
                "Another agent in {folder} is also named `{AGENT}`, and Kiro runs it in place of \
                 that of ahi. Find the other file with that `name:` line, change its `name:` line, \
                 or move the file out of `agents`, then send your message again."
            ),
            format!(
                "{folder}의 다른 agent도 이름이 `{AGENT}`여서 Kiro가 ahi의 agent 대신 그것을 \
                 실행합니다. 그 `name:` 줄이 있는 다른 파일을 찾아 `name:` 줄을 바꾸거나 파일을 \
                 `agents` 밖으로 옮긴 뒤 메시지를 다시 보내세요."
            ),
        )),
        Some(_) if current != AGENT => Some(tr(
            format!("Kiro did not apply the agent `{AGENT}` of {file}. It has `{current}`."),
            format!(
                "Kiro가 {file}의 agent `{AGENT}`을(를) 적용하지 않았습니다. 현재는 `{current}`입니다."
            ),
        )),
        Some(_) => None,
    }
}
