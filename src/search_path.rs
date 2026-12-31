//! Where programs are looked for. Independent of GPUI.

use std::ffi::OsString;

/// `path` with where Homebrew and the Node installer put `npx` after it. An app opened from Finder
/// does not get the shell's `PATH`.
pub fn with_homebrew(mut path: OsString) -> OsString {
    path.push(":/opt/homebrew/bin:/usr/local/bin");
    path
}
