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
mod update_button;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use ahi::cli;
use ahi::config::{self, Config};
use ahi::language::{Language, tr};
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

fn help() -> String {
    let window = cli::usage("ahi [--connect <host>]");
    let commands = cli::list();
    tr(
        format!(
            "{window}
       ahi <command> [<argument>...]

With no command, ahi opens its window, with --connect that of the Server of another machine.

Commands, of which `ahi <command> --help` says more:
{commands}

Options:
  -h, --help  Print this help
  --version   Print the version"
        ),
        format!(
            "{window}
        ahi <command> [<argument>...]

명령이 없으면 창을 엽니다. --connect를 쓰면 다른 Machine의 Server를 보는 창을 엽니다.

명령 (`ahi <command> --help`로 자세히 봅니다):
{commands}

옵션:
  -h, --help  이 도움말을 출력합니다
  --version   버전을 출력합니다"
        ),
    )
}

/// The host that the window is to attach to, if any, or what to exit with for arguments that
/// open no window.
fn window_arguments(args: Vec<OsString>) -> Result<Option<String>, ExitCode> {
    let args: Vec<Option<&str>> = args.iter().map(|arg| arg.to_str()).collect();
    match args.as_slice() {
        [] => Ok(None),
        [Some("--connect"), Some(host)] if !host.starts_with('-') => Ok(Some((*host).to_owned())),
        [Some("--connect"), ..] => {
            eprintln!("{}", cli::usage("ahi --connect <host>"));
            Err(ExitCode::FAILURE)
        }
        [Some("--help" | "-h"), ..] => {
            println!("{}", help());
            Err(ExitCode::SUCCESS)
        }
        [Some("--version")] => {
            println!("ahi {}", env!("CARGO_PKG_VERSION"));
            Err(ExitCode::SUCCESS)
        }
        _ => {
            eprintln!("{}", help());
            Err(ExitCode::FAILURE)
        }
    }
}

/// Without the pairs that macOS reads for itself, such as `-AppleLanguages '(ko-KR)'`.
fn without_system_settings(mut args: Vec<OsString>) -> Vec<OsString> {
    let mut at = 0;
    while cfg!(target_os = "macos") && at + 1 < args.len() {
        if args[at].to_str().is_some_and(|a| a.starts_with("-Apple")) {
            args.drain(at..at + 2);
        } else {
            at += 1;
        }
    }
    args
}

fn main() -> ExitCode {
    select_printed_language();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = args.first().and_then(|name| cli::command(name));
    // Not for `shim`: the program of the user that it may become gets the `PATH` that it was run
    // with.
    if cfg!(target_os = "macos") && args.first().is_none_or(|name| name != "shim") {
        let path = std::env::var_os("PATH").unwrap_or_default();
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("PATH", ahi::search_path::with_homebrew(path)) };
    }
    // Run by an Agent or by a program, not to open a window.
    if let Some(command) = command {
        let mut args = args.into_iter();
        args.next();
        return command.run(args);
    }
    // `ahi --connect <host>`: the window is that of the Server of another machine.
    let host = match window_arguments(without_system_settings(args)) {
        Ok(host) => host,
        Err(code) => return code,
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
