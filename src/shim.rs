//! `claude`, `codex` and `kiro-cli` as a Terminal of ahi has them: a program of each name, ahead
//! of that of the user on `PATH`, that has the Server open a Session in place of the Terminal.
//! Independent of GPUI.

use std::ffi::OsString;

use serde::{Deserialize, Serialize};

/// A command that opens a Session.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Program {
    Claude,
    Codex,
    Kiro,
}

impl Program {
    const ALL: [Program; 3] = [Program::Claude, Program::Codex, Program::Kiro];

    /// As the user types it.
    fn name(self) -> &'static str {
        match self {
            Program::Claude => "claude",
            Program::Codex => "codex",
            Program::Kiro => "kiro-cli",
        }
    }

    /// The name in `config.toml` of the Agent that it opens.
    pub(crate) fn agent(self) -> &'static str {
        match self {
            Program::Claude => "Claude Code",
            Program::Codex => "Codex",
            Program::Kiro => "Kiro",
        }
    }

    /// Those that run something else than a conversation.
    fn subcommands(self) -> &'static str {
        match self {
            Program::Claude => {
                "accept-program agents api-key attach auth auto-mode config daemon doctor gateway \
                 import install kill logs mcp migrate-installer plugin plugins purge \
                 remote-control respawn rm setup-token stop ultrareview update upgrade"
            }
            Program::Codex => {
                "a app app-server apply archive cloud completion debug delete doctor e exec \
                 exec-server features fork help login logout mcp mcp-server plugin \
                 remote-control review sandbox unarchive update"
            }
            // None to tell from a prompt, which `kiro-cli` takes only after `chat`.
            Program::Kiro => "",
        }
    }
}

/// The conversation that a command asks for.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Past {
    #[default]
    New,
    /// One that the user picks.
    Pick,
    /// The last one of the directory.
    Continue,
    /// The one that the Agent knows by this id.
    Resume(String),
}

/// What a command asks of the Session that it opens.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Start {
    pub past: Past,
    pub model: Option<String>,
    pub prompt: Option<String>,
}

/// `None` when `args` ask for anything else than a Session has: the program of the user is then to
/// run with them.
fn parse(program: Program, args: &[OsString]) -> Option<Start> {
    let args: Option<Vec<&str>> = args.iter().map(|arg| arg.to_str()).collect();
    let mut args = args?.into_iter().peekable();
    let mut start = Start::default();
    let mut resuming = false;
    let chat = matches!(program, Program::Kiro) && args.next_if_eq(&"chat").is_some();
    while let Some(arg) = args.next() {
        let (option, mut value) = match arg.split_once('=') {
            Some((option, value)) if option.starts_with("--") => (option, Some(value)),
            _ => (arg, None),
        };
        let past = match (program, option) {
            // Only `kiro-cli chat` takes a model.
            (Program::Kiro, "--model") if !chat => return None,
            (Program::Claude | Program::Kiro, "--model") | (Program::Codex, "--model" | "-m") => {
                let model = value.or_else(|| args.next())?;
                if model.starts_with('-') || start.model.replace(model.to_owned()).is_some() {
                    return None;
                }
                continue;
            }
            (Program::Claude, "-r" | "--resume") => {
                value = value.or_else(|| args.next_if(|next| !next.starts_with('-')));
                value.map_or(Past::Pick, |id| Past::Resume(id.to_owned()))
            }
            (Program::Claude, "-c" | "--continue") if value.is_none() => Past::Continue,
            (Program::Codex, "--last") if resuming && value.is_none() => Past::Continue,
            (Program::Kiro, "-r" | "--resume") if value.is_none() => Past::Continue,
            (Program::Kiro, "--resume-picker") if value.is_none() => Past::Pick,
            // Its other name, which `chat` does not take.
            (Program::Kiro, "--list") if !chat && value.is_none() => Past::Pick,
            (Program::Kiro, "--resume-id") => {
                let id = value.or_else(|| args.next())?;
                if id.starts_with('-') {
                    return None;
                }
                Past::Resume(id.to_owned())
            }
            _ if arg.starts_with('-') || arg.trim().is_empty() => return None,
            (Program::Kiro, _) if !chat => return None,
            (Program::Codex, "resume") if !resuming && start.prompt.is_none() => {
                resuming = true;
                continue;
            }
            // The first word after `resume` is the id, unless `--last` says which.
            (Program::Codex, _) if resuming && matches!(start.past, Past::New) => {
                Past::Resume(arg.to_owned())
            }
            _ if !resuming && program.subcommands().split_whitespace().any(|c| c == arg) => {
                return None;
            }
            _ => {
                if start.prompt.replace(arg.to_owned()).is_some() {
                    return None;
                }
                continue;
            }
        };
        if !matches!(start.past, Past::New) {
            return None;
        }
        start.past = past;
    }
    if resuming && matches!(start.past, Past::New) {
        start.past = Past::Pick;
    }
    Some(start)
}

#[cfg(unix)]
pub use unix::run;
#[cfg(unix)]
pub(crate) use unix::shell;

#[cfg(unix)]
mod unix {
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::io::{self, IsTerminal as _, Read as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};

    use portable_pty::CommandBuilder;

    use super::{Program, parse};
    use crate::language::tr;
    use crate::protocol::{Message, Request};

    /// Names the Terminal that a command is typed in.
    const TERMINAL: &str = "AHI_TERMINAL";
    /// The directory of the programs, for the files of the shell.
    const SHIM: &str = "AHI_SHIM";
    /// The second line of each program, which tells it from those of the user.
    const MARK: &str = "# The command of a Terminal of ahi.";

    /// `ahi-cli shim <program> [<argument>...]`, which the program of that name in a Terminal runs.
    pub fn run(mut args: impl Iterator<Item = OsString>) -> ExitCode {
        let name = args.next();
        let named = Program::ALL
            .into_iter()
            .find(|p| name.as_deref() == Some(OsStr::new(p.name())));
        let Some(program) = named else {
            return ExitCode::FAILURE;
        };
        let args: Vec<OsString> = args.collect();
        match open(program, &args) {
            Some(code) => code,
            None => original(program, &args),
        }
    }

    /// Has the Server open a Session, and waits until it is closed. `None` when that is not what
    /// is to happen.
    fn open(program: Program, args: &[OsString]) -> Option<ExitCode> {
        let terminal = std::env::var(TERMINAL).ok()?;
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return None;
        }
        let start = parse(program, args)?;
        let ahi = crate::config::directory()?;
        // No Server that could have this Terminal.
        UnixStream::connect(ahi.join(crate::client::SOCKET)).ok()?;
        // As the shell names it, where that is through a link.
        let real = std::env::current_dir().ok()?;
        let directory = std::env::var_os("PWD")
            .map(PathBuf::from)
            .filter(|named| named.canonicalize().is_ok_and(|named| named == real))
            .unwrap_or(real);
        let request = Request::Run {
            terminal,
            program,
            directory,
            start,
        };
        match crate::client::ask(&ahi, request) {
            Ok(Message::Declined) => None,
            Ok(_) => Some(ExitCode::SUCCESS),
            Err(error) => {
                eprintln!("{error}");
                Some(ExitCode::FAILURE)
            }
        }
    }

    /// Becomes the program of the user, with the same arguments.
    fn original(program: Program, args: &[OsString]) -> ExitCode {
        let name = program.name();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = std::env::split_paths(&path)
            .map(|directory| directory.join(name))
            .find(|file| runs(file) && !is_ours(file));
        let Some(found) = found else {
            eprintln!(
                "{}",
                tr(
                    format!("{name}: command not found"),
                    format!("{name}: 명령을 찾을 수 없습니다")
                )
            );
            return ExitCode::from(127);
        };
        let error = Command::new(found).arg0(name).args(args).exec();
        eprintln!("{name}: {error}");
        ExitCode::from(126)
    }

    fn runs(file: &Path) -> bool {
        let found = fs::metadata(file);
        found.is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    }

    /// Of this or of another ahi, which would only come back here.
    fn is_ours(file: &Path) -> bool {
        let mut start = Vec::new();
        let read = fs::File::open(file).and_then(|f| f.take(128).read_to_end(&mut start));
        read.is_ok()
            && start
                .split(|&byte| byte == b'\n')
                .nth(1)
                .is_some_and(|line| line == MARK.as_bytes())
    }

    /// The shell of the user for the Terminal that the Server of `ahi` knows as `terminal`, in
    /// which the commands are ahead of the programs of the user, whatever the files of the shell
    /// do to `PATH`: zsh and bash put them back before each prompt, and a POSIX shell once its
    /// files are read. Any other shell starts with them first, and its files may put others ahead.
    pub(crate) fn shell(ahi: &Path, terminal: &str) -> CommandBuilder {
        with_commands(ahi, terminal).unwrap_or_else(|error| {
            eprintln!("could not set up the commands of a Terminal: {error}");
            CommandBuilder::new_default_prog()
        })
    }

    fn with_commands(ahi: &Path, terminal: &str) -> io::Result<CommandBuilder> {
        let shim = ahi.join("shim");
        let exe = quoted(&crate::cli::program()?);
        for program in Program::ALL {
            let name = program.name();
            let script = format!("#!/bin/sh\n{MARK}\nexec {exe} shim {name} \"$@\"\n");
            write(&shim.join(name), &script, 0o755)?;
        }

        let files = ahi.join("shell");
        // A login shell.
        let mut command = CommandBuilder::new_default_prog();
        let shell = command.get_shell();
        match Path::new(&shell).file_name().and_then(OsStr::to_str) {
            Some("zsh") => {
                let directory = files.join("zsh");
                write(&directory.join(".zshenv"), ZSHENV, 0o644)?;
                if let Some(theirs) = command.get_env("ZDOTDIR").map(OsStr::to_owned) {
                    command.env("AHI_ZDOTDIR", theirs);
                }
                command.env("ZDOTDIR", directory);
            }
            // Neither reads a file of ours as a login shell, so each is told to read one that
            // stands for those of a login.
            Some("bash") => {
                let file = files.join("bashrc");
                write(&file, BASHRC, 0o644)?;
                command = CommandBuilder::new(&shell);
                command.args([OsStr::new("--rcfile"), file.as_os_str()]);
            }
            Some("sh" | "dash" | "ksh") => {
                let file = files.join("shrc");
                write(&file, SHRC, 0o644)?;
                command = CommandBuilder::new(&shell);
                command.arg("-i");
                if let Some(theirs) = command.get_env("ENV").map(OsStr::to_owned) {
                    command.env("AHI_ENV", theirs);
                }
                command.env("ENV", file);
            }
            _ => {}
        }
        command.env("SHELL", &shell);
        command.env(SHIM, &shim);
        command.env(TERMINAL, terminal);
        let theirs = command.get_env("PATH").unwrap_or_default();
        let paths = [shim].into_iter().chain(std::env::split_paths(theirs));
        let path = std::env::join_paths(paths).map_err(io::Error::other)?;
        command.env("PATH", path);
        Ok(command)
    }

    /// Whole at once, as a shell may be reading it.
    fn write(file: &Path, text: &str, mode: u32) -> io::Result<()> {
        if fs::read_to_string(file).is_ok_and(|old| old == text) {
            return Ok(());
        }
        let directory = file.parent().expect("below the directory of ahi");
        fs::create_dir_all(directory)?;
        let new = file.with_extension("new");
        fs::write(&new, text)?;
        fs::set_permissions(&new, fs::Permissions::from_mode(mode))?;
        fs::rename(new, file)
    }

    fn quoted(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
    }

    const ZSHENV: &str = r#"# Written by ahi, which reads the files of the user from here.
if [[ -n ${AHI_ZDOTDIR+x} ]]; then
  ZDOTDIR=$AHI_ZDOTDIR
  unset AHI_ZDOTDIR
else
  unset ZDOTDIR
fi
[[ -f ${ZDOTDIR:-$HOME}/.zshenv ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
if [[ -o interactive && -n $AHI_SHIM ]]; then
  _ahi_path() { [[ $path[1] == $AHI_SHIM ]] || path=("$AHI_SHIM" ${path:#$AHI_SHIM}) }
  typeset -ag precmd_functions
  precmd_functions+=(_ahi_path)
fi
"#;

    const BASHRC: &str = r#"# Written by ahi, which reads the files of a login shell from here.
[ -r /etc/profile ] && . /etc/profile
for _ahi_file in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
  if [ -r "$_ahi_file" ]; then . "$_ahi_file"; break; fi
done
unset _ahi_file
_ahi_path() {
  local status=$?
  case $PATH in "$AHI_SHIM":*) ;; *) PATH=$AHI_SHIM:$PATH ;; esac
  return $status
}
_ahi_path
PROMPT_COMMAND="_ahi_path${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
"#;

    const SHRC: &str = r#"# Written by ahi, which reads the files of a login shell from here.
if [ -n "${AHI_ENV+x}" ]; then ENV=$AHI_ENV; unset AHI_ENV; else unset ENV; fi
[ -r /etc/profile ] && . /etc/profile
[ -r "$HOME/.profile" ] && . "$HOME/.profile"
[ -n "$ENV" ] && [ -r "$ENV" ] && . "$ENV"
case $PATH in "$AHI_SHIM":*) ;; *) PATH=$AHI_SHIM:$PATH; export PATH ;; esac
"#;
}
