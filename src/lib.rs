pub mod block;
pub mod completion;
pub mod config;
pub mod connection;
pub mod conversation;
pub mod diff;
pub mod guidance;
pub mod language;
pub mod mcp;
pub mod registry;
pub mod search_path;
pub mod store;
pub mod update;

/// For a program that is run on Windows: no console flashes up.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
