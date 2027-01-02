//! The commands of `ahi-cli`, in one table: what runs each, its usage and what the help says of it.
//! `ask`, `start`, `send` and `wait` are what an Agent runs in its shell: each says to the Server
//! what it is asked and prints what it answers as JSON. Independent of GPUI.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::block::layers;
use crate::config::{Config, no_home};
use crate::language::{Language, tr};
use crate::protocol::{Choices, Message, Request};
use crate::question::Question;
use crate::{config, mcp};

/// The arguments that follow the name of a command.
pub type Args = std::vec::IntoIter<OsString>;

struct Subcommand {
    name: &'static str,
    usage: &'static str,
    /// `None` for one that the user does not type, which no list names.
    about: Option<fn() -> &'static str>,
    run: fn(&Subcommand, Args) -> ExitCode,
}

const COMMANDS: &[Subcommand] = &[
    Subcommand {
        name: "ask",
        usage: "ahi-cli ask < question.json",
        about: Some(|| {
            tr(
                "Ask the user a Question and print the answers",
                "사용자에게 Question을 하고 답을 출력합니다",
            )
        }),
        run: |command, args| print(asked(command, args)),
    },
    Subcommand {
        name: "start",
        usage: "ahi-cli start <task> [--agent <name>] [--title <title>] [--directory <dir>] \
                [--model <value>] [--effort <value>] [--role <name>]",
        about: Some(|| {
            tr(
                "Start a Child Session with a task",
                "작업을 맡긴 Child Session을 시작합니다",
            )
        }),
        run: |command, args| print(started(command, args)),
    },
    Subcommand {
        name: "send",
        usage: "ahi-cli send <session> <text>",
        about: Some(|| tr("Send text to a Session", "Session에 글을 보냅니다")),
        run: |command, args| print(sent(command, args)),
    },
    Subcommand {
        name: "wait",
        usage: "ahi-cli wait [<session>...] [--any|--all] [--timeout <seconds>]",
        about: Some(|| tr("Wait for Sessions", "Session을 기다립니다")),
        run: |command, args| print(waited(command, args)),
    },
    Subcommand {
        name: "diagram",
        usage: "ahi-cli diagram layers",
        about: Some(|| {
            tr(
                "Print the syntax of a diagram",
                "다이어그램 문법을 출력합니다",
            )
        }),
        run: diagram,
    },
    Subcommand {
        name: mcp::COMMAND,
        usage: "ahi-cli mcp",
        about: Some(|| {
            tr(
                "Run the MCP server of an Agent",
                "Agent의 MCP server를 실행합니다",
            )
        }),
        run: serve_mcp,
    },
    Subcommand {
        name: "server",
        usage: "ahi-cli server [stop]",
        about: Some(|| tr("Run or stop the Server", "Server를 실행하거나 끝냅니다")),
        run: server,
    },
    Subcommand {
        name: "connect",
        usage: "ahi-cli connect",
        about: Some(|| {
            tr(
                "Pipe to the Server, as a window on another machine does over SSH",
                "다른 Machine의 창이 SSH로 쓰는 Server 연결을 엽니다",
            )
        }),
        run: connect,
    },
    #[cfg(unix)]
    Subcommand {
        name: "shim",
        usage: "ahi-cli shim <program> [<argument>...]",
        about: None,
        run: |_, args| crate::shim::run(args),
    },
];

/// Where `ahi-cli` is: beside the running program, which is `ahi-app` or `ahi-cli` itself.
pub fn program() -> std::io::Result<PathBuf> {
    let name = format!("ahi-cli{}", std::env::consts::EXE_SUFFIX);
    Ok(std::env::current_exe()?.with_file_name(name))
}

/// Has `tr` speak as `config.toml` says, for what is printed with no window.
pub fn select_printed_language() {
    let file = config::directory().map(|directory| directory.join("config.toml"));
    // An empty path loads as a missing file does.
    let config = Config::load(&file.unwrap_or_default());
    config.language.unwrap_or_else(Language::system).select();
}

/// `ahi-cli` with these arguments: the command that the first names, or else what
/// [`answer_help_or_version`] says.
pub fn run(args: Vec<OsString>) -> ExitCode {
    select_printed_language();
    let mut args = args.into_iter();
    let Some(first) = args.as_slice().first() else {
        println!("{}", help());
        return ExitCode::SUCCESS;
    };
    match COMMANDS.iter().find(|command| first == command.name) {
        Some(command) => {
            args.next();
            command.run(args)
        }
        None => answer_help_or_version("ahi-cli", &help(), args.as_slice()),
    }
}

/// Answers `--help`, `-h` and `--version` of `program`, and refuses any other arguments with
/// `help`.
pub fn answer_help_or_version(program: &str, help: &str, args: &[OsString]) -> ExitCode {
    match args.first().and_then(|arg| arg.to_str()) {
        Some("--help" | "-h") => println!("{help}"),
        Some("--version") if args.len() == 1 => {
            println!("{program} {}", env!("CARGO_PKG_VERSION"));
        }
        _ => {
            eprintln!("{help}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn help() -> String {
    let first = usage("ahi-cli <command> [<argument>...]");
    let line = |command: &Subcommand| Some(format!("  {:9}{}", command.name, command.about?()));
    let commands: Vec<String> = COMMANDS.iter().filter_map(line).collect();
    let commands = commands.join("\n");
    let options = options_help();
    tr(
        format!(
            "{first}

Commands, of which `ahi-cli <command> --help` says more:
{commands}

{options}"
        ),
        format!(
            "{first}

명령 (`ahi-cli <command> --help`로 자세히 봅니다):
{commands}

{options}"
        ),
    )
}

/// The options that [`answer_help_or_version`] takes, as a help text lists them.
pub fn options_help() -> &'static str {
    tr(
        "Options:
  -h, --help  Print this help
  --version   Print the version",
        "옵션:
  -h, --help  이 도움말을 출력합니다
  --version   버전을 출력합니다",
    )
}

pub fn usage(usage: &str) -> String {
    tr(format!("usage: {usage}"), format!("사용법: {usage}"))
}

impl Subcommand {
    /// Runs it, or only says how to, when `--help` or `-h` is its first argument.
    fn run(&self, args: Args) -> ExitCode {
        let first = args.as_slice().first();
        if first.is_some_and(|arg| arg == "--help" || arg == "-h") {
            println!("{}", usage(self.usage));
            if let Some(about) = self.about {
                println!("\n{}", about());
            }
            return ExitCode::SUCCESS;
        }
        (self.run)(self, args)
    }

    /// For arguments that it does not take.
    fn refuse(&self) -> ExitCode {
        eprintln!("{}", usage(self.usage));
        ExitCode::FAILURE
    }
}

fn exit<E: std::fmt::Display>(done: Result<(), E>) -> ExitCode {
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// `ahi-cli diagram`, which an Agent runs before it writes a Block of a kind of its own.
fn diagram(command: &Subcommand, args: Args) -> ExitCode {
    match args.as_slice() {
        [kind] if kind == "layers" => {
            println!("{}", layers::SYNTAX);
            ExitCode::SUCCESS
        }
        _ => command.refuse(),
    }
}

/// `ahi-cli mcp`, which an Agent runs.
fn serve_mcp(command: &Subcommand, args: Args) -> ExitCode {
    if !args.as_slice().is_empty() {
        return command.refuse();
    }
    exit(mcp::serve())
}

/// `ahi-cli server`, which a window starts, and `ahi-cli server stop`.
fn server(command: &Subcommand, args: Args) -> ExitCode {
    let stop = match args.as_slice() {
        [] => false,
        [arg] if arg == "stop" => true,
        _ => return command.refuse(),
    };
    #[cfg(unix)]
    {
        let Some(directory) = config::directory() else {
            eprintln!("{}", no_home());
            return ExitCode::FAILURE;
        };
        exit(if stop {
            crate::client::stop(&directory)
        } else {
            crate::server::run(directory)
        })
    }
    #[cfg(not(unix))]
    {
        let _ = stop;
        exit(Err(tr(
            "ahi-cli server is not available on this system: the window owns the Sessions",
            "이 시스템에서는 ahi-cli server를 사용할 수 없습니다. Session은 창이 가집니다",
        )))
    }
}

/// `ahi-cli connect`, which `ssh` runs for a window on another machine.
fn connect(command: &Subcommand, args: Args) -> ExitCode {
    if !args.as_slice().is_empty() {
        return command.refuse();
    }
    #[cfg(unix)]
    {
        exit(
            config::directory()
                .ok_or_else(|| std::io::Error::other(no_home()))
                .and_then(|directory| {
                    let mut server = std::process::Command::new(program()?);
                    crate::client::pipe(&directory, server.arg("server"))
                }),
        )
    }
    #[cfg(not(unix))]
    {
        exit(Err(tr(
            "ahi-cli connect is not available on this system",
            "이 시스템에서는 ahi-cli connect를 사용할 수 없습니다",
        )))
    }
}

fn print(answer: Result<Message, String>) -> ExitCode {
    let printed = answer.map(|answer| match answer {
        Message::Started { session } => serde_json::json!({ "session": session }),
        Message::Sent { queued } => serde_json::json!({ "queued": queued }),
        Message::Waited(waited) => serde_json::json!(waited),
        Message::Answered(answers) => serde_json::json!({ "answers": answers }),
        answer => unreachable!("no answer to a command: {answer:?}"),
    });
    match printed {
        Ok(printed) => {
            println!("{printed}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// The Session of the Agent that runs this.
fn caller() -> Result<String, String> {
    std::env::var(mcp::SESSION).map_err(|_| {
        tr(
            "only an Agent that ahi runs can do this",
            "ahi가 실행한 Agent만 할 수 있습니다",
        )
        .to_owned()
    })
}

fn started(command: &Subcommand, mut args: Args) -> Result<Message, String> {
    let usage = || usage(command.usage);
    let (mut task, mut agent, mut title, mut directory) = (None, None, None, None);
    let mut choices = Choices::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(usage);
        let text = |value: OsString| value.into_string().map_err(|_| usage());
        match arg.to_str() {
            Some("--agent") => agent = Some(text(value()?)?),
            Some("--model") => choices.model = Some(text(value()?)?),
            Some("--effort") => choices.effort = Some(text(value()?)?),
            Some("--role") => choices.role = Some(text(value()?)?),
            Some("--title") => {
                let given = text(value()?)?;
                title = given
                    .trim()
                    .lines()
                    .next()
                    .map(|line| line.trim_end().to_owned());
            }
            // Of where the command is run, not of where the Server is.
            Some("--directory") => {
                let absolute = std::path::absolute(PathBuf::from(value()?));
                directory = Some(absolute.map_err(|error| error.to_string())?);
            }
            // With whitespace it is a task, such as a list, not a mistyped option.
            Some(option) if option.starts_with('-') && !option.contains(char::is_whitespace) => {
                return Err(usage());
            }
            _ if task.is_none() => task = Some(text(arg)?),
            _ => return Err(usage()),
        }
    }
    let task = task
        .filter(|task| !task.trim().is_empty())
        .ok_or_else(usage)?;
    ask_server(Request::Start {
        parent: caller()?,
        task,
        agent,
        title,
        directory,
        choices,
    })
}

fn sent(command: &Subcommand, args: Args) -> Result<Message, String> {
    let usage = || usage(command.usage);
    let args: Result<Vec<String>, _> = args.map(OsString::into_string).collect();
    let [to, text] = <[String; 2]>::try_from(args.map_err(|_| usage())?).map_err(|_| usage())?;
    if to.starts_with('-') || text.trim().is_empty() {
        return Err(usage());
    }
    let from = caller()?;
    ask_server(Request::Send { from, to, text })
}

fn waited(command: &Subcommand, mut args: Args) -> Result<Message, String> {
    let usage = || usage(command.usage);
    // Below the time that an Agent gives a command of its shell.
    let (mut sessions, mut all, mut timeout) = (Vec::new(), false, 180);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--any") => all = false,
            Some("--all") => all = true,
            Some("--timeout") => {
                let seconds = args.next().and_then(|value| value.to_str()?.parse().ok());
                timeout = seconds.ok_or_else(usage)?;
            }
            Some(session) if !session.starts_with('-') => sessions.push(session.to_owned()),
            _ => return Err(usage()),
        }
    }
    ask_server(Request::Wait {
        from: caller()?,
        sessions,
        all,
        timeout,
    })
}

fn asked(command: &Subcommand, mut args: Args) -> Result<Message, String> {
    let usage = || usage(command.usage);
    if args.next().is_some() {
        return Err(usage());
    }
    // First, so that no one waits at a terminal for input that goes nowhere.
    let from = caller()?;
    let mut written = String::new();
    std::io::stdin()
        .read_to_string(&mut written)
        .map_err(|error| error.to_string())?;
    let usage = |why: String| format!("{why}\n{}", usage());
    let question: Question =
        serde_json::from_str(&written).map_err(|error| usage(error.to_string()))?;
    question.drawable().map_err(usage)?;
    ask_server(Request::Ask { from, question })
}

#[cfg(unix)]
fn ask_server(request: Request) -> Result<Message, String> {
    let directory = config::directory().ok_or_else(no_home)?;
    crate::client::ask(&directory, request).map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn ask_server(_: Request) -> Result<Message, String> {
    Err(tr(
        "this command is not available on this system",
        "이 시스템에서는 이 명령을 사용할 수 없습니다",
    )
    .to_owned())
}
