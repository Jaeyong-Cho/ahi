pub mod block;
pub mod cli;
pub mod client;
pub mod completion;
pub mod config;
pub mod connection;
pub mod conversation;
pub mod diff;
pub mod font_size;
pub mod guidance;
pub mod keys;
mod kiro;
pub mod language;
pub mod machines;
pub mod mcp;
pub mod model_command;
pub mod panes;
pub mod picks;
pub mod prompt;
pub mod protocol;
pub mod question;
pub mod queue;
pub mod registry;
pub mod screen;
pub mod search_path;
pub mod server;
pub mod shim;
pub mod shortcuts;
pub mod socket;
pub mod store;
mod terminal;
pub mod tool_group;
pub mod update;
pub mod usage;

/// For a program that is run on Windows: no console flashes up.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Has `command` run with [`CREATE_NO_WINDOW`], as the window has no console.
#[cfg(windows)]
fn without_window(command: &mut std::process::Command) {
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
}
