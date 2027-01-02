//! The arguments of `ahi-app` and `ahi-cli`, and what they say of them. A time limit fails a run
//! that opens a window, starts the Server or waits for its standard input, which stays open.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Ran {
    success: bool,
    out: String,
    err: String,
}

const APP: &str = env!("CARGO_BIN_EXE_ahi-app");
const CLI: &str = env!("CARGO_BIN_EXE_ahi-cli");

/// Each language that a run can be given, with how its usage starts. Windows takes its directory
/// from no variable that a test could set, so there a run speaks the language of the system,
/// which is English on CI.
const LANGUAGES: &[(&str, &str)] = if cfg!(windows) {
    &[("en", "usage: ")]
} else {
    &[("en", "usage: "), ("ko", "사용법: ")]
};

fn app(language: &str, args: &[&str]) -> Ran {
    run(APP, language, args)
}

fn cli(language: &str, args: &[&str]) -> Ran {
    run(CLI, language, args)
}

/// Runs `program` outside an Agent, in a HOME of its own with `language` chosen.
fn run(program: &str, language: &str, args: &[&str]) -> Ran {
    // Short, as macOS limits the path of a socket to 104 bytes.
    let home = if cfg!(unix) {
        tempfile::tempdir_in("/tmp").unwrap()
    } else {
        tempfile::tempdir().unwrap()
    };
    let directory = home.path().join(".ahi");
    std::fs::create_dir(&directory).unwrap();
    let config = format!("language = \"{language}\"\n");
    std::fs::write(directory.join("config.toml"), config).unwrap();
    let mut child = Command::new(program)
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
            panic!("{program} {args:?} did not exit");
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
    assert_eq!(left, ["config.toml"], "{program} {args:?}");
    Ran {
        success: status.success(),
        out,
        err,
    }
}

#[test]
fn a_command_asked_for_help_prints_its_usage_and_does_nothing_else() {
    let usages = [
        ("ask", "ahi-cli ask < question.json"),
        ("start", "ahi-cli start <task> [--agent <name>]"),
        ("send", "ahi-cli send <session> <text>"),
        ("wait", "ahi-cli wait [<session>...]"),
        ("diagram", "ahi-cli diagram layers"),
        ("mcp", "ahi-cli mcp"),
        ("server", "ahi-cli server [stop]"),
        ("connect", "ahi-cli connect"),
    ];
    for &(language, prefix) in LANGUAGES {
        for (command, usage) in usages {
            for flag in ["--help", "-h"] {
                // What follows it changes nothing.
                for args in [vec![command, flag], vec![command, flag, "stop"]] {
                    let ran = cli(language, &args);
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
fn the_cli_lists_the_commands_that_a_user_types_also_without_an_argument() {
    for &(language, prefix) in LANGUAGES {
        let about = match language {
            "ko" => "Session에 글을 보냅니다",
            _ => "Send text to a Session",
        };
        for args in [&[][..], &["--help"], &["-h"], &["--help", "ask"]] {
            let ran = cli(language, args);
            assert!(ran.success, "{args:?}: {}", ran.err);
            let usage = format!("{prefix}ahi-cli <command>");
            assert!(ran.out.starts_with(&usage), "{args:?}: {}", ran.out);
            assert!(ran.out.contains(about), "{args:?}: {}", ran.out);
            let listed: Vec<&str> = ran
                .out
                .lines()
                // Indented by two, as those of the options are, which start with a dash.
                .filter_map(|line| line.strip_prefix("  "))
                .filter(|line| !line.starts_with([' ', '-']))
                .filter_map(|line| line.split_whitespace().next())
                .collect();
            let commands = [
                "ask", "start", "send", "wait", "diagram", "mcp", "server", "connect",
            ];
            assert_eq!(listed, commands, "{args:?}");
            assert_eq!(ran.err, "", "{args:?}");
        }
    }
}

#[test]
fn the_app_says_how_to_open_its_window() {
    for &(language, prefix) in LANGUAGES {
        for args in [&["--help"][..], &["-h"]] {
            let ran = app(language, args);
            assert!(ran.success, "{args:?}: {}", ran.err);
            let usage = format!("{prefix}ahi-app [--connect <host>]\n");
            assert!(ran.out.starts_with(&usage), "{args:?}: {}", ran.out);
            assert_eq!(ran.err, "", "{args:?}");
        }
    }
}

#[test]
fn the_version_is_that_of_the_build() {
    for &(language, _) in LANGUAGES {
        for (program, name) in [(APP, "ahi-app"), (CLI, "ahi-cli")] {
            let ran = run(program, language, &["--version"]);
            assert!(ran.success, "{}", ran.err);
            assert_eq!(ran.out, format!("{name} {}\n", env!("CARGO_PKG_VERSION")));
            assert_eq!(ran.err, "");
        }
    }
}

fn assert_refused(program: &str, refused: &[(&[&str], &str)]) {
    for &(language, prefix) in LANGUAGES {
        for &(args, usage) in refused {
            let ran = run(program, language, args);
            assert!(!ran.success, "{args:?}: {}", ran.out);
            let wanted = format!("{prefix}{usage}");
            assert!(ran.err.starts_with(&wanted), "{args:?}: {}", ran.err);
            assert_eq!(ran.out, "", "{args:?}");
        }
    }
}

#[test]
fn the_cli_refuses_unknown_and_surplus_arguments_with_the_usage() {
    let all = "ahi-cli <command>";
    assert_refused(
        CLI,
        &[
            (&["nonsense"], all),
            (&["--nonsense"], all),
            (&[""], all),
            (&["--version", "x"], all),
            // It opens no window.
            (&["--connect", "host"], all),
            (&["server", "x"], "ahi-cli server [stop]"),
            (&["server", "stop", "x"], "ahi-cli server [stop]"),
            (&["connect", "x"], "ahi-cli connect"),
            (&["mcp", "x"], "ahi-cli mcp"),
            (&["ask", "x"], "ahi-cli ask < question.json"),
            (&["start", "--nonsense"], "ahi-cli start <task>"),
            (&["send", "1"], "ahi-cli send <session> <text>"),
            (&["send", "--bogus", "x"], "ahi-cli send <session> <text>"),
            (&["wait", "--nonsense"], "ahi-cli wait [<session>...]"),
            (&["wait", "-x"], "ahi-cli wait [<session>...]"),
            (&["diagram"], "ahi-cli diagram layers"),
            (&["diagram", "nonsense"], "ahi-cli diagram layers"),
            (&["diagram", "layers", "x"], "ahi-cli diagram layers"),
        ],
    );
}

#[test]
fn the_app_refuses_every_argument_but_its_own_with_the_usage() {
    let window = "ahi-app [--connect <host>]\n";
    let connect_to = "ahi-app --connect <host>\n";
    assert_refused(
        APP,
        &[
            (&["nonsense"], window),
            (&["--nonsense"], window),
            (&[""], window),
            (&["--version", "x"], window),
            // The commands are those of `ahi-cli`.
            (&["ask"], window),
            (&["mcp"], window),
            (&["server"], window),
            (&["connect"], window),
            (&["--connect"], connect_to),
            (&["--connect", "-host"], connect_to),
            (&["--connect", "--help"], connect_to),
            (&["--connect", "host", "x"], connect_to),
        ],
    );
}

#[test]
fn the_syntax_of_layers_is_printed_with_no_server() {
    for &(language, _) in LANGUAGES {
        // `run` checks that no Server was started.
        let ran = cli(language, &["diagram", "layers"]);

        assert!(ran.success, "{}", ran.err);
        assert_eq!(ran.out, format!("{}\n", ahi::block::layers::SYNTAX));
        assert_eq!(ran.err, "");
    }
}

#[test]
fn a_help_flag_after_the_first_argument_of_a_command_is_one_of_its_arguments() {
    let ran = cli("en", &["send", "1", "-h"]);

    // Taken as the text to send, which only an Agent can.
    assert!(!ran.success);
    assert_eq!(ran.err, "only an Agent that ahi runs can do this\n");
}

#[cfg(target_os = "macos")]
#[test]
fn the_settings_that_macos_reads_from_the_arguments_are_not_refused() {
    let ran = app("en", &["-AppleLanguages", "(ko-KR)", "--version"]);

    assert!(ran.success, "{}", ran.err);
}

/// What the system says that `program` loads when it starts.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn libraries(program: &str) -> String {
    let (tool, args): (_, &[&str]) = if cfg!(target_os = "macos") {
        ("otool", &["-L"])
    } else {
        ("ldd", &[])
    };
    let output = Command::new(tool).args(args).arg(program).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_cli_links_no_window_code() {
    let window: &[&str] = if cfg!(target_os = "macos") {
        &["AppKit.framework", "Metal.framework"]
    } else {
        &["libxcb", "libxkbcommon"]
    };
    let (app, cli) = (libraries(APP), libraries(CLI));

    for library in window {
        // Else the probe passes by seeing nothing.
        assert!(app.contains(library), "no {library} in the app: {app}");
        assert!(!cli.contains(library), "{library} in the CLI: {cli}");
    }
}
