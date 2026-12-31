// Release builds on Windows open no console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod composer;
mod diagram_view;
mod permission_view;
mod session_view;
mod spaces_view;
mod theme;
mod tool_call_view;
mod update_button;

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
        let title_bar = TitleBar::new().child(
            h_flex().gap_2().child("ahi").child(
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

/// `ahi server`, which a window starts, and `ahi server stop`.
#[cfg(unix)]
fn server_command() -> ExitCode {
    let Some(directory) = config::directory() else {
        eprintln!("no home directory");
        return ExitCode::FAILURE;
    };
    let done = match std::env::args_os().nth(2) {
        None => ahi::server::run(directory),
        Some(arg) if arg == "stop" => ahi::client::stop(&directory),
        Some(_) => {
            eprintln!("usage: ahi server [stop]");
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

#[cfg(not(unix))]
fn server_command() -> ExitCode {
    eprintln!("ahi server is not available on this system: the window owns the Sessions");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    // Run by an Agent, not by the user: no window.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == mcp::COMMAND)
    {
        return match mcp::serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if cfg!(target_os = "macos") {
        let path = std::env::var_os("PATH").unwrap_or_default();
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("PATH", ahi::search_path::with_homebrew(path)) };
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "server")
    {
        return server_command();
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            permission_view::init(cx);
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
                let spaces = cx.new(|cx| SpacesView::new(config, window, cx));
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
