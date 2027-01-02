//! `ahi-cli`: every command of ahi and the Server, with no window (ADR 0009).

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Not for `shim`: the program of the user that it may become gets the `PATH` that it was run
    // with.
    if args.first().is_none_or(|name| name != "shim") {
        // SAFETY: no other thread has started yet.
        unsafe { ahi::search_path::add_install_dirs() };
    }
    ahi::cli::run(args)
}
