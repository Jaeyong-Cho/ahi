// Release builds on Windows open no console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_icon;
mod composer;
mod diagram_view;
mod mockup_view;
mod model_picker;
mod permission_view;
mod question_view;
mod session_view;
mod spaces_view;
mod terminal_view;
mod theme;
mod tool_call_view;
mod tool_group_view;
mod update_button;

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::ExitCode;

use ahi::config::{self, Config};
use ahi::language::{Language, tr};
use ahi::mcp;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use spaces_view::SpacesView;
use update_button::UpdateButton;

actions!(ahi, [Quit]);

struct Ahi {
    spaces: Entity<SpacesView>,
    update: Entity<UpdateButton>,
}

impl Render for Ahi {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Names the machine of the Server, unless it is this one.
        let title = match self.spaces.read(cx).host() {
            Some(host) => format!("ahi — {host}").into(),
            None => SharedString::from("ahi"),
        };
        let title_bar = TitleBar::new().child(
            h_flex().gap_2().child(title).child(
                Button::new("language")
                    .occlude()
                    .ghost()
                    .small()
                    .icon(IconName::Languages)
                    // In the language a click switches to, for whoever cannot read this one.
                    .tooltip(tr("한국어로 전환", "Switch to English"))
                    .on_click(cx.listener(|_, _, _, cx| {
                        let language = Language::current().other();
                        select_language(language);
                        if let Some(file) = config_file()
                            && let Err(error) = config::save_language(&file, language)
                        {
                            eprintln!("could not save {}: {error}", file.display());
                        }
                        cx.notify();
                    })),
            ),
        );
        let title_bar = title_bar.child(self.update.clone());
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(title_bar)
            .child(self.spaces.clone())
    }
}

/// Has the app and its UI components speak `language`.
fn select_language(language: Language) {
    language.select();
    gpui_kit::component::set_locale(language.code());
}

fn config_file() -> Option<PathBuf> {
    Some(config::directory()?.join("config.toml"))
}

fn no_home() -> &'static str {
    tr("no home directory", "홈 디렉터리가 없습니다")
}

/// Has `tr` speak as `config.toml` says, for what is printed with no window.
fn select_printed_language() {
    // An empty path loads as a missing file does.
    let config = Config::load(&config_file().unwrap_or_default());
    config.language.unwrap_or_else(Language::system).select();
}

/// `ahi server`, which a window starts, and `ahi server stop`.
#[cfg(unix)]
fn server_command() -> ExitCode {
    let Some(directory) = config::directory() else {
        eprintln!("{}", no_home());
        return ExitCode::FAILURE;
    };
    let done = match std::env::args_os().nth(2) {
        None => ahi::server::run(directory),
        Some(arg) if arg == "stop" => ahi::client::stop(&directory),
        Some(_) => {
            eprintln!(
                "{}",
                tr("usage: ahi server [stop]", "사용법: ahi server [stop]")
            );
            return ExitCode::FAILURE;
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// `ahi connect`, which `ssh` runs for a window on another machine.
#[cfg(unix)]
fn connect_command() -> ExitCode {
    let done = config::directory()
        .ok_or_else(|| std::io::Error::other(no_home()))
        .and_then(|directory| {
            let mut server = std::process::Command::new(std::env::current_exe()?);
            ahi::client::pipe(&directory, server.arg("server"))
        });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn connect_command() -> ExitCode {
    eprintln!(
        "{}",
        tr(
            "ahi connect is not available on this system",
            "이 시스템에서는 ahi connect를 사용할 수 없습니다"
        )
    );
    ExitCode::FAILURE
}

#[cfg(not(unix))]
fn server_command() -> ExitCode {
    eprintln!(
        "{}",
        tr(
            "ahi server is not available on this system: the window owns the Sessions",
            "이 시스템에서는 ahi server를 사용할 수 없습니다. Session은 창이 가집니다"
        )
    );
    ExitCode::FAILURE
}

/// `ahi mcp`, which an Agent runs.
fn mcp_command() -> ExitCode {
    match mcp::serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    select_printed_language();
    // Before `PATH` changes: the program of the user that this may become gets the one it was
    // run with.
    #[cfg(unix)]
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "shim") {
        return ahi::shim::run(std::env::args_os().skip(2));
    }
    if cfg!(target_os = "macos") {
        let path = std::env::var_os("PATH").unwrap_or_default();
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("PATH", ahi::search_path::with_homebrew(path)) };
    }
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let host = match first.as_deref().and_then(OsStr::to_str) {
        // Run by an Agent, not by the user: no window.
        Some(mcp::COMMAND) => return mcp_command(),
        Some("server") => return server_command(),
        Some("connect") => return connect_command(),
        Some("start") => return ahi::cli::start(args),
        Some("send") => return ahi::cli::send(args),
        Some("wait") => return ahi::cli::wait(args),
        Some("ask") => return ahi::cli::ask(args),
        // `ahi --connect <host>`: the window is that of the Server of another machine.
        Some("--connect") => {
            let Some(host) = args.next().and_then(|host| host.into_string().ok()) else {
                eprintln!(
                    "{}",
                    tr(
                        "usage: ahi --connect <host>",
                        "사용법: ahi --connect <host>"
                    )
                );
                return ExitCode::FAILURE;
            };
            Some(host)
        }
        _ => None,
    };
    // Kept like a chosen one, which the restart after an update comes back to.
    if let (Some(host), Some(file)) = (&host, config_file())
        && let Err(error) = config::save_machine(&file, Some(host))
    {
        eprintln!("could not save {}: {error}", file.display());
    }
    gpui_kit::application()
        .with_assets(agent_icon::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            permission_view::init(cx);
            terminal_view::init(cx);
            model_picker::init(cx);
            let quit = if cfg!(target_os = "macos") {
                "cmd-q"
            } else {
                "ctrl-q"
            };
            cx.bind_keys([KeyBinding::new(quit, Quit, None)]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            // An empty path loads as a missing file does.
            let config = Config::load(&config_file().unwrap_or_default());
            select_language(config.language.unwrap_or_else(Language::system));
            let options = WindowOptions {
                // Ties the window to its desktop entry on Linux.
                app_id: Some("ahi".into()),
                ..TitleBar::window_options()
            };
            // Windows shows no system notification of an app without one.
            cx.set_app_identity("io.github.jaeyong-cho.ahi", "ahi");
            gpui_kit::open_window(options, cx, |window, cx| {
                let spaces = cx.new(|cx| SpacesView::new(config, host, window, cx));
                cx.new(|cx| Ahi {
                    update: cx.new(|cx| UpdateButton::new(spaces.clone(), window, cx)),
                    spaces,
                })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    ExitCode::SUCCESS
}
