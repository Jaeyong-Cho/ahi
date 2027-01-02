//! Where programs are looked for. Independent of GPUI.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// `path` with where Homebrew and the Node installer put `npx` after it. An app opened from Finder
/// does not get the shell's `PATH`.
pub fn with_homebrew(mut path: OsString) -> OsString {
    path.push(":/opt/homebrew/bin:/usr/local/bin");
    path
}

/// `path` with where the installer of Kiro puts `kiro-cli` under `home` after it.
pub fn with_local_bin(mut path: OsString, home: &Path) -> OsString {
    path.push(":");
    path.push(home.join(".local/bin"));
    path
}

/// `path` with what the `PATH` of the registry has beyond it after it: what was installed since
/// this process started, which a Server that outlives its window would else not find.
#[cfg(windows)]
pub fn with_installed(path: OsString) -> OsString {
    // Which takes that of the registry over that of this process.
    let registry = portable_pty::CommandBuilder::new_default_prog();
    let mut paths: Vec<PathBuf> = std::env::split_paths(&path).collect();
    for installed in std::env::split_paths(registry.get_env("PATH").unwrap_or_default()) {
        if !paths.contains(&installed) {
            paths.push(installed);
        }
    }
    std::env::join_paths(paths).unwrap_or(path)
}

/// Whether a process given `path` as its `PATH` finds `program` to run.
pub fn finds(program: &str, path: &OsStr) -> bool {
    let mut program = PathBuf::from(program);
    // As `Command` does on Windows.
    if cfg!(windows) && program.extension().is_none() {
        program.set_extension("exe");
    }
    // One with a directory in it is not looked for.
    if program.components().count() > 1 {
        return runs(&program);
    }
    std::env::split_paths(path).any(|directory| runs(&directory.join(&program)))
}

#[cfg(unix)]
fn runs(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let found = file.metadata();
    found.is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(file: &Path) -> bool {
    file.is_file()
}

/// Has this process, and what it starts, search [`with_local_bin`] too, on macOS after
/// [`with_homebrew`].
///
/// # Safety
///
/// No other thread may have started.
pub unsafe fn add_install_dirs() {
    if cfg!(windows) {
        return;
    }
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    if cfg!(target_os = "macos") {
        path = with_homebrew(path);
    }
    if let Some(home) = dirs::home_dir() {
        path = with_local_bin(path, &home);
    }
    // SAFETY: the caller's.
    unsafe { std::env::set_var("PATH", path) };
}
