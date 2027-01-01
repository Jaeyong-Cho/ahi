//! The commands that an Agent runs in its shell, which say to the Server what they are asked and
//! print what it answers as JSON. Independent of GPUI.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::language::tr;
use crate::mcp;
use crate::protocol::{Choices, Message, Request};

/// `ahi start <task> [--agent <name>] [--title <title>] [--directory <dir>] [--model <value>]
/// [--effort <value>] [--role <name>]`.
pub fn start(args: impl Iterator<Item = OsString>) -> ExitCode {
    print(started(args))
}

/// `ahi send <session> <text>`.
pub fn send(args: impl Iterator<Item = OsString>) -> ExitCode {
    print(sent(args))
}

/// `ahi wait [<session>...] [--any|--all] [--timeout <seconds>]`.
pub fn wait(args: impl Iterator<Item = OsString>) -> ExitCode {
    print(waited(args))
}

/// `ahi ask`, with a Question as JSON on its standard input.
pub fn ask(args: impl Iterator<Item = OsString>) -> ExitCode {
    print(asked(args))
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

fn usage(usage: &str) -> String {
    tr(format!("usage: {usage}"), format!("사용법: {usage}"))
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

fn started(mut args: impl Iterator<Item = OsString>) -> Result<Message, String> {
    let usage = || {
        usage(
            "ahi start <task> [--agent <name>] [--title <title>] [--directory <dir>] \
             [--model <value>] [--effort <value>] [--role <name>]",
        )
    };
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

fn sent(args: impl Iterator<Item = OsString>) -> Result<Message, String> {
    let usage = || usage("ahi send <session> <text>");
    let args: Result<Vec<String>, _> = args.map(OsString::into_string).collect();
    let [to, text] = <[String; 2]>::try_from(args.map_err(|_| usage())?).map_err(|_| usage())?;
    if text.trim().is_empty() {
        return Err(usage());
    }
    let from = caller()?;
    ask_server(Request::Send { from, to, text })
}

fn waited(mut args: impl Iterator<Item = OsString>) -> Result<Message, String> {
    let usage = || usage("ahi wait [<session>...] [--any|--all] [--timeout <seconds>]");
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
            Some(session) if !session.starts_with("--") => sessions.push(session.to_owned()),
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

fn asked(mut args: impl Iterator<Item = OsString>) -> Result<Message, String> {
    let usage = || usage("ahi ask < question.json");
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
    let directory = crate::config::directory()
        .ok_or_else(|| tr("no home directory", "홈 디렉터리가 없습니다"))?;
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
