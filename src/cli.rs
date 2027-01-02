//! The commands of `ahi`, in one table: what runs each, its usage and what the help says of it.
//! `ask`, `start`, `send` and `wait` are what an Agent runs in its shell: each says to the Server
//! what it is asked and prints what it answers as JSON. Independent of GPUI.

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::language::tr;
use crate::protocol::{Choices, Message, Request};
use crate::{config, mcp};

/// The arguments that follow the name of a command.
pub type Args = std::vec::IntoIter<OsString>;

pub struct Command {
    name: &'static str,
    usage: &'static str,
    /// `None` for one that the user does not type, which no list names.
    about: Option<fn() -> &'static str>,
    run: fn(&Command, Args) -> ExitCode,
}

const COMMANDS: &[Command] = &[
    Command {
        name: "ask",
        usage: "ahi ask < question.json",
        about: Some(|| {
            tr(
                "Ask the user a Question and print the answers",
                "사용자에게 Question을 하고 답을 출력합니다",
            )
        }),
        run: |command, args| print(asked(command, args)),
    },
    Command {
        name: "start",
        usage: "ahi start <task> [--agent <name>] [--title <title>] [--directory <dir>] \
                [--model <value>] [--effort <value>] [--role <name>]",
        about: Some(|| {
            tr(
                "Start a Child Session with a task",
                "작업을 맡긴 Child Session을 시작합니다",
            )
        }),
        run: |command, args| print(started(command, args)),
    },
    Command {
        name: "send",
        usage: "ahi send <session> <text>",
        about: Some(|| tr("Send text to a Session", "Session에 글을 보냅니다")),
        run: |command, args| print(sent(command, args)),
    },
    Command {
        name: "wait",
        usage: "ahi wait [<session>...] [--any|--all] [--timeout <seconds>]",
        about: Some(|| tr("Wait for Sessions", "Session을 기다립니다")),
        run: |command, args| print(waited(command, args)),
    },
    Command {
        name: mcp::COMMAND,
        usage: "ahi mcp",
        about: Some(|| {
            tr(
                "Run the MCP server of an Agent",
                "Agent의 MCP server를 실행합니다",
            )
        }),
        run: serve_mcp,
    },
    Command {
        name: "server",
        usage: "ahi server [stop]",
        about: Some(|| tr("Run or stop the Server", "Server를 실행하거나 끝냅니다")),
        run: server,
    },
    Command {
        name: "connect",
        usage: "ahi connect",
        about: Some(|| {
            tr(
                "Pipe to the Server, as a window on another machine does over SSH",
                "다른 Machine의 창이 SSH로 쓰는 Server 연결을 엽니다",
            )
        }),
        run: connect,
    },
    #[cfg(unix)]
    Command {
        name: "shim",
        usage: "ahi shim <program> [<argument>...]",
        about: None,
        run: |_, args| crate::shim::run(args),
    },
];

/// The command of this name.
pub fn command(name: &OsStr) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| name == command.name)
}

/// A line for each command that the user can type.
pub fn list() -> String {
    let line = |command: &Command| Some(format!("  {:9}{}", command.name, command.about?()));
    let lines: Vec<String> = COMMANDS.iter().filter_map(line).collect();
    lines.join("\n")
}

pub fn usage(usage: &str) -> String {
    tr(format!("usage: {usage}"), format!("사용법: {usage}"))
}

impl Command {
    /// Runs it, or only says how to, when `--help` or `-h` is its first argument.
    pub fn run(&self, args: Args) -> ExitCode {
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

/// `ahi mcp`, which an Agent runs.
fn serve_mcp(command: &Command, args: Args) -> ExitCode {
    if !args.as_slice().is_empty() {
        return command.refuse();
    }
    exit(mcp::serve())
}

fn no_home() -> &'static str {
    tr("no home directory", "홈 디렉터리가 없습니다")
}

/// `ahi server`, which a window starts, and `ahi server stop`.
fn server(command: &Command, args: Args) -> ExitCode {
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
            "ahi server is not available on this system: the window owns the Sessions",
            "이 시스템에서는 ahi server를 사용할 수 없습니다. Session은 창이 가집니다",
        )))
    }
}

/// `ahi connect`, which `ssh` runs for a window on another machine.
fn connect(command: &Command, args: Args) -> ExitCode {
    if !args.as_slice().is_empty() {
        return command.refuse();
    }
    #[cfg(unix)]
    {
        exit(
            config::directory()
                .ok_or_else(|| std::io::Error::other(no_home()))
                .and_then(|directory| {
                    let mut server = std::process::Command::new(std::env::current_exe()?);
                    crate::client::pipe(&directory, server.arg("server"))
                }),
        )
    }
    #[cfg(not(unix))]
    {
        exit(Err(tr(
            "ahi connect is not available on this system",
            "이 시스템에서는 ahi connect를 사용할 수 없습니다",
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

fn started(command: &Command, mut args: Args) -> Result<Message, String> {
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

fn sent(command: &Command, args: Args) -> Result<Message, String> {
    let usage = || usage(command.usage);
    let args: Result<Vec<String>, _> = args.map(OsString::into_string).collect();
    let [to, text] = <[String; 2]>::try_from(args.map_err(|_| usage())?).map_err(|_| usage())?;
    if text.trim().is_empty() {
        return Err(usage());
    }
    let from = caller()?;
    ask_server(Request::Send { from, to, text })
}

fn waited(command: &Command, mut args: Args) -> Result<Message, String> {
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

fn asked(command: &Command, mut args: Args) -> Result<Message, String> {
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
    let question =
        serde_json::from_str(&written).map_err(|error| format!("{error}\n{}", usage()))?;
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
