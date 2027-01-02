//! The arguments of `ahi`, and what it says of them. A time limit fails a run that opens a window,
//! starts the Server or waits for its standard input, which stays open.
#![cfg(unix)]

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Ran {
    success: bool,
    out: String,
    err: String,
}

/// Runs `ahi` outside an Agent, in a HOME of its own with `language` chosen.
fn ahi(language: &str, args: &[&str]) -> Ran {
    // Short, as macOS limits the path of a socket to 104 bytes.
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let directory = home.path().join(".ahi");
    std::fs::create_dir(&directory).unwrap();
    let config = format!("language = \"{language}\"\n");
    std::fs::write(directory.join("config.toml"), config).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ahi"))
        .args(args)
        .env("HOME", home.path())
        .env_remove("AHI_SESSION")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // `wait` would close it.
    let _stdin = child.stdin.take();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("ahi {args:?} did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.unwrap().read_to_string(&mut out).unwrap();
    child.stderr.unwrap().read_to_string(&mut err).unwrap();
    // No Server, and nothing else of one.
    let left: Vec<_> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["config.toml"], "ahi {args:?}");
    Ran {
        success: status.success(),
        out,
        err,
    }
}

#[test]
fn a_command_asked_for_help_prints_its_usage_and_does_nothing_else() {
    let usages = [
        ("ask", "ahi ask < question.json"),
        ("start", "ahi start <task> [--agent <name>]"),
        ("send", "ahi send <session> <text>"),
        ("wait", "ahi wait [<session>...]"),
        ("mcp", "ahi mcp"),
        ("server", "ahi server [stop]"),
        ("connect", "ahi connect"),
    ];
    for (language, prefix) in [("en", "usage: "), ("ko", "사용법: ")] {
        for (command, usage) in usages {
            for flag in ["--help", "-h"] {
                // What follows it changes nothing.
                for args in [vec![command, flag], vec![command, flag, "stop"]] {
                    let ran = ahi(language, &args);
                    assert!(ran.success, "{args:?}: {}", ran.err);
                    let wanted = format!("{prefix}{usage}");
                    assert!(ran.out.starts_with(&wanted), "{args:?}: {}", ran.out);
                    assert_eq!(ran.err, "", "{args:?}");
                }
            }
        }
    }
}

#[test]
fn help_lists_the_commands_that_a_user_types() {
    let said = [
        (
            "en",
            "usage: ahi [--connect <host>]",
            "Send text to a Session",
        ),
        (
            "ko",
            "사용법: ahi [--connect <host>]",
            "Session에 글을 보냅니다",
        ),
    ];
    for (language, usage, about) in said {
        for args in [&["--help"][..], &["-h"], &["--help", "ask"]] {
            let ran = ahi(language, args);
            assert!(ran.success, "{args:?}: {}", ran.err);
            assert!(ran.out.starts_with(usage), "{args:?}: {}", ran.out);
            assert!(ran.out.contains(about), "{args:?}: {}", ran.out);
            let listed: Vec<&str> = ran
                .out
                .lines()
                // Indented by two, as those of the options are, which start with a dash.
                .filter_map(|line| line.strip_prefix("  "))
                .filter(|line| !line.starts_with([' ', '-']))
                .filter_map(|line| line.split_whitespace().next())
                .collect();
            let commands = ["ask", "start", "send", "wait", "mcp", "server", "connect"];
            assert_eq!(listed, commands, "{args:?}");
            assert_eq!(ran.err, "", "{args:?}");
        }
    }
}

#[test]
fn the_version_is_that_of_the_build() {
    for language in ["en", "ko"] {
        let ran = ahi(language, &["--version"]);
        assert!(ran.success, "{}", ran.err);
        assert_eq!(ran.out, format!("ahi {}\n", env!("CARGO_PKG_VERSION")));
        assert_eq!(ran.err, "");
    }
}

#[test]
fn unknown_and_surplus_arguments_are_refused_with_the_usage() {
    let window = "ahi [--connect <host>]";
    let connect_to = "ahi --connect <host>\n";
    let refused: [(&[&str], &str); 17] = [
        (&["nonsense"], window),
        (&["--nonsense"], window),
        (&[""], window),
        (&["--version", "x"], window),
        (&["--connect"], connect_to),
        (&["--connect", "-host"], connect_to),
        (&["--connect", "--help"], connect_to),
        (&["--connect", "host", "x"], connect_to),
        (&["server", "x"], "ahi server [stop]"),
        (&["server", "stop", "x"], "ahi server [stop]"),
        (&["connect", "x"], "ahi connect"),
        (&["mcp", "x"], "ahi mcp"),
        (&["ask", "x"], "ahi ask < question.json"),
        (&["start", "--nonsense"], "ahi start <task>"),
        (&["send", "1"], "ahi send <session> <text>"),
        (&["wait", "--nonsense"], "ahi wait [<session>...]"),
        (&["wait", "-x"], "ahi wait [<session>...]"),
    ];
    for (language, prefix) in [("en", "usage: "), ("ko", "사용법: ")] {
        for (args, usage) in refused {
            let ran = ahi(language, args);
            assert!(!ran.success, "{args:?}: {}", ran.out);
            let wanted = format!("{prefix}{usage}");
            assert!(ran.err.starts_with(&wanted), "{args:?}: {}", ran.err);
            assert_eq!(ran.out, "", "{args:?}");
        }
    }
}

#[test]
fn a_help_flag_after_the_first_argument_of_a_command_is_one_of_its_arguments() {
    let ran = ahi("en", &["send", "1", "-h"]);

    // Taken as the text to send, which only an Agent can.
    assert!(!ran.success);
    assert_eq!(ran.err, "only an Agent that ahi runs can do this\n");
}

#[cfg(target_os = "macos")]
#[test]
fn the_settings_that_macos_reads_from_the_arguments_are_not_refused() {
    let ran = ahi("en", &["-AppleLanguages", "(ko-KR)", "--version"]);

    assert!(ran.success, "{}", ran.err);
}
