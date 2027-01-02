// Release builds on Windows open no console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_icon;
mod composer;
mod diagram_view;
mod image_view;
mod mockup_view;
mod model_picker;
mod permission_view;
mod question_view;
mod queue_view;
mod session_view;
mod spaces_view;
mod terminal_view;
mod theme;
mod tool_call_view;
mod tool_group_view;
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
use session_view::ChosenThoughtLevel;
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

fn help() -> String {
    let window = cli::usage("ahi-app [--connect <host>]");
    let options = cli::options_help();
    tr(
        format!(
            "{window}

Opens the window, with --connect that of the Server of another machine.
The commands are those of `ahi-cli`: `ahi-cli --help` lists them.

{options}"
        ),
        format!(
            "{window}

창을 엽니다. --connect를 쓰면 다른 Machine의 Server를 보는 창을 엽니다.
명령은 `ahi-cli`에 있습니다. `ahi-cli --help`로 봅니다.

{options}"
        ),
    )
}

/// `ahi-app` is a program of the window subsystem in a release, which Windows gives no console: so
/// that what it is about to print is read where it was typed, it takes that of its parent. Not
/// where there is a stdout already, as when the output is redirected.
#[cfg(windows)]
fn attach_to_console() {
    use std::ffi::c_void;

    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        safe fn GetStdHandle(which: u32) -> *mut c_void;
        safe fn AttachConsole(process: u32) -> i32;
    }

    if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
        // Fails where the parent has none, and then there is no one to print to.
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// The host that the window is to attach to, if any, or what to exit with for arguments that
/// open no window.
fn window_arguments(args: Vec<OsString>) -> Result<Option<String>, ExitCode> {
    let host = match args.as_slice() {
        [] => return Ok(None),
        [first, host] if first == "--connect" => host.to_str().filter(|h| !h.starts_with('-')),
        _ => None,
    };
    if let Some(host) = host {
        return Ok(Some(host.to_owned()));
    }
    #[cfg(windows)]
    attach_to_console();
    Err(if args[0] == "--connect" {
        eprintln!("{}", cli::usage("ahi-app --connect <host>"));
        ExitCode::FAILURE
    } else {
        cli::answer_help_or_version("ahi-app", &help(), &args)
    })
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
    cli::select_printed_language();
    // SAFETY: no other thread has started yet.
    unsafe { ahi::search_path::add_homebrew() };
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // `ahi-app --connect <host>`: the window is that of the Server of another machine.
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
            cx.set_global(ChosenThoughtLevel(config.thoughts));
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
