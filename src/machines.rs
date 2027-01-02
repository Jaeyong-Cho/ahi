//! The machines that the window can attach to, over `ssh`. Independent of GPUI.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use crate::config::Config;
use crate::language::tr;

/// As deep as `ssh` follows `Include`, which also ends a cycle.
const MAX_DEPTH: usize = 16;

/// Another computer, whose Server the window can attach to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Machine {
    /// What the list calls it. `host` if `config.toml` gives none.
    #[serde(default)]
    pub name: String,
    /// What `ssh` is given: an alias of `~/.ssh/config`, or `user@address`.
    pub host: String,
    /// Where `ahi-cli` is there, for one that is not found by itself.
    pub ahi: Option<String>,
}

impl Machine {
    /// One that only its host is known of.
    pub fn of(host: String) -> Machine {
        Machine {
            name: host.clone(),
            host,
            ahi: None,
        }
    }

    /// The `ssh` that runs `ahi-cli connect` there.
    pub fn ssh(&self) -> Command {
        let mut ssh = Command::new("ssh");
        // No password is asked for, as there is nowhere to type it.
        ssh.args(["-T", "-o", "BatchMode=yes"]);
        // Else a link that drops is noticed late or never: `ssh` ends after three unanswered.
        ssh.args(["-o", "ServerAliveInterval=15", "-o", "ConnectTimeout=15"]);
        // `--`, so that no name of a host reads as an option of `ssh`.
        ssh.args(["--", &self.host]);
        ssh.arg(match &self.ahi {
            // Unquoted by the shell that reads it, so that `~` is the home there.
            Some(ahi) => format!("{ahi} connect"),
            None => find(),
        });
        ssh
    }
}

/// Runs `ahi-cli connect` from the `PATH`, or else from where `install.sh` puts it: a command that
/// `ssh` runs often has neither on its `PATH`. In `sh`, whatever the login shell is.
fn find() -> String {
    let missing = tr(
        "ahi is not installed on this machine. Run there:",
        "이 머신에 ahi가 설치되어 있지 않습니다. 그 머신에서 실행하세요:",
    );
    format!(
        "exec sh -c 'for cli in ahi-cli \"$HOME/.local/bin/ahi-cli\" /Applications/ahi.app/Contents/MacOS/ahi-cli; do \
         command -v \"$cli\" >/dev/null && exec \"$cli\" connect; done; \
         echo \"{missing} curl -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.sh | bash\" >&2; \
         exit 127'"
    )
}

/// Those of `config.toml`, then the hosts that `~/.ssh/config` of `home` names and it does not.
pub fn list(home: &Path, config: &Config) -> Vec<Machine> {
    let mut machines = config.machines.clone();
    for host in ssh_hosts(home) {
        if !machines.iter().any(|machine| machine.host == host) {
            machines.push(Machine::of(host));
        }
    }
    machines
}

/// The aliases in `~/.ssh/config` and the files it includes, in order. Leaves out patterns, and
/// hosts whose user is `git`, which only serve repositories.
fn ssh_hosts(home: &Path) -> Vec<String> {
    let mut found = Vec::new();
    read(&home.join(".ssh/config"), home, 0, &mut found);
    let mut hosts: Vec<String> = Vec::new();
    for (alias, git) in found {
        if !git && !hosts.contains(&alias) {
            hosts.push(alias);
        }
    }
    hosts
}

/// Adds each alias of `file` and whether its user is `git`. Skips a file that cannot be read:
/// `ssh` itself says so when it matters.
fn read(file: &Path, home: &Path, depth: usize, found: &mut Vec<(String, bool)>) {
    let Ok(text) = fs::read_to_string(file) else {
        return;
    };
    // PowerShell 5 writes a byte order mark, which the OpenSSH of macOS does not read past.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    // Where those that the current `Host` line names start and end.
    let mut block = 0..0;
    for line in text.lines() {
        let separator = |c: char| c.is_whitespace() || c == '=';
        let Some((keyword, rest)) = line.trim().split_once(separator) else {
            continue;
        };
        let arguments = arguments(rest.trim_start_matches(separator));
        match keyword.to_ascii_lowercase().as_str() {
            "host" => {
                let start = found.len();
                let aliases = arguments.iter().filter(|a| !a.contains(['*', '?', '!']));
                found.extend(aliases.map(|alias| (alias.to_string(), false)));
                block = start..found.len();
            }
            "match" => block = 0..0,
            "user" if arguments == ["git"] => {
                for (_, git) in &mut found[block.clone()] {
                    *git = true;
                }
            }
            "include" if depth < MAX_DEPTH => {
                for pattern in arguments {
                    let of_home = pattern
                        .strip_prefix('~')
                        .and_then(|rest| rest.strip_prefix(std::path::is_separator));
                    let path = match of_home {
                        Some(rest) => home.join(rest),
                        None => home.join(".ssh").join(pattern),
                    };
                    let files = glob::glob(&path.to_string_lossy()).into_iter().flatten();
                    for file in files.flatten() {
                        read(&file, home, depth + 1, found);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The words of a line up to a comment. Quotes hold a word with spaces together.
fn arguments(text: &str) -> Vec<&str> {
    text.split('"')
        .enumerate()
        .flat_map(|(index, part)| match index % 2 {
            0 => part.split_whitespace().collect(),
            _ => vec![part],
        })
        .take_while(|word| !word.starts_with('#'))
        .collect()
}
