//! Runs the script that installs the app, with a directory as the release and as the user's, so
//! that this computer stays as it is. Only the test of the setup program changes it.
#![cfg(windows)]

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::thread;

use ahi::client::{self, Client};
use ahi::update::{Repository, Version, powershell};
use tempfile::TempDir;

const SCRIPT: &str = include_str!("../install.ps1");
const RELEASES: &str = "https://github.com/Jaeyong-Cho/ahi/releases/latest/download";
const APP: &str = "ahi-app.exe";
const CLI: &str = "ahi-cli.exe";
/// The one program of 0.5.0 and older.
const OLD: &str = "ahi.exe";

/// A release and a user, both in directories of their own.
struct Computer {
    release: TempDir,
    user: TempDir,
}

impl Computer {
    fn new() -> Self {
        Self {
            release: tempfile::tempdir().unwrap(),
            user: tempfile::tempdir().unwrap(),
        }
    }

    /// Where the app is installed.
    fn directory(&self) -> PathBuf {
        self.user.path().join(r"Programs\ahi")
    }

    fn release(&self, program: &str, content: &[u8]) {
        let asset = program.replace(".exe", "-windows-x64.exe");
        fs::write(self.release.path().join(asset), content).unwrap();
    }

    fn install(&self) -> Output {
        assert!(SCRIPT.contains(RELEASES));
        let url = format!("file:///{}", self.release.path().display()).replace('\\', "/");
        powershell(&SCRIPT.replace(RELEASES, &url))
            .env("LOCALAPPDATA", self.user.path())
            .env("APPDATA", self.user.path())
            .output()
            .unwrap()
    }

    fn assert_installs(&self, app: &[u8], cli: &[u8]) {
        self.release(APP, app);
        self.release(CLI, cli);
        let output = self.install();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(self.read(APP), app);
        assert_eq!(self.read(CLI), cli);
    }

    fn assert_fails(&self) {
        let output = self.install();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(said.trim().lines().count(), 1, "{said}");
    }

    fn read(&self, program: &str) -> Vec<u8> {
        fs::read(self.directory().join(program)).unwrap()
    }

    /// The names of the files in the directory of the app.
    fn files(&self) -> Vec<String> {
        names(&self.directory())
    }
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A real program that runs for a minute, to be installed and run.
fn ping() -> Vec<u8> {
    let root = std::env::var("SystemRoot").unwrap();
    fs::read(Path::new(&root).join(r"System32\PING.EXE")).unwrap()
}

fn start(program: &Path) -> Child {
    Command::new(program)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// Ends the programs, which all must still run.
fn assert_ran(programs: &mut [Child]) {
    for program in programs {
        let ended = program.try_wait().unwrap();
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(ended, None, "the program must run while it is replaced");
    }
}

fn assert_opens_the_app(link: &Path, directory: &Path) {
    let script = format!(
        "[Console]::Out.Write((New-Object -ComObject WScript.Shell).CreateShortcut('{}').TargetPath)",
        link.display()
    );
    let output = powershell(&script).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let target = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        fs::canonicalize(target).unwrap(),
        fs::canonicalize(directory.join(APP)).unwrap()
    );
}

/// The address of a server that gives `answer` to one request.
fn server(answer: String) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        let mut request = [0; 4096];
        let _ = client.read(&mut request).unwrap();
        client.write_all(answer.as_bytes()).unwrap();
    });
    address
}

/// Runs `work` as the app of the user of `computer`, one test at a time: the variable is that of
/// the whole process.
fn as_user<T>(computer: &Computer, work: impl FnOnce() -> T) -> T {
    static ENVIRONMENT: Mutex<()> = Mutex::new(());
    let _held = ENVIRONMENT.lock().unwrap_or_else(|held| held.into_inner());
    // SAFETY: Windows lets threads read and write the environment at once.
    unsafe { std::env::set_var("LOCALAPPDATA", computer.user.path()) };
    work()
}

fn check_for_an_update(computer: &Computer) {
    let pages = server(
        "HTTP/1.1 302 Found\r\nLocation: /releases/tag/v0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .into(),
    );
    let repository = Repository {
        pages,
        files: String::new(),
    };
    as_user(computer, || repository.check()).unwrap();
}

#[test]
fn installs_the_release_and_replaces_it() {
    let computer = Computer::new();

    computer.assert_installs(b"app", b"cli");
    let link = r"Microsoft\Windows\Start Menu\Programs\ahi.lnk";
    assert_opens_the_app(&computer.user.path().join(link), &computer.directory());

    computer.assert_installs(b"newer app", b"newer cli");
}

#[test]
fn replaces_programs_that_run_and_a_check_removes_what_was_set_aside() {
    let computer = Computer::new();
    let ping = ping();
    let directory = computer.directory();
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join(OLD), &ping).unwrap();
    let mut running = vec![start(&directory.join(OLD))];

    // Twice, so that a program is set aside while one of its name from before still runs.
    for _ in 0..2 {
        computer.assert_installs(&ping, &ping);
        running.push(start(&directory.join(APP)));
        running.push(start(&directory.join(CLI)));
    }
    computer.assert_installs(b"app", b"cli");
    assert!(!directory.join(OLD).exists());

    assert_ran(&mut running);
    check_for_an_update(&computer);
    assert_eq!(computer.files(), [APP, CLI]);
}

#[test]
fn a_check_leaves_the_files_beside_a_program_that_is_run_from_elsewhere() {
    let computer = Computer::new();
    // Of the name that this program, which is not installed, would have once set aside.
    let theirs = std::env::current_exe().unwrap().with_extension("old");
    fs::write(&theirs, "theirs").unwrap();

    check_for_an_update(&computer);

    assert_eq!(fs::read(&theirs).unwrap(), b"theirs");
    fs::remove_file(theirs).unwrap();
}

#[test]
fn a_failed_download_leaves_the_app_as_it_was() {
    let computer = Computer::new();
    computer.assert_installs(b"app", b"cli");
    fs::write(computer.directory().join(OLD), "old").unwrap();
    computer.release(APP, b"newer app");
    fs::remove_file(computer.release.path().join("ahi-cli-windows-x64.exe")).unwrap();

    computer.assert_fails();

    assert_eq!(computer.files(), [APP, CLI, OLD]);
    assert_eq!(computer.read(APP), b"app");
}

#[test]
fn a_failure_halfway_puts_back_what_was_set_aside() {
    let computer = Computer::new();
    computer.assert_installs(b"app", b"cli");
    fs::write(computer.directory().join(OLD), "old").unwrap();
    computer.release(APP, b"newer app");
    computer.release(CLI, b"newer cli");
    // Held without sharing, the last program cannot be renamed, after the others were.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(computer.directory().join(CLI))
        .unwrap();

    computer.assert_fails();
    drop(held);

    assert_eq!(computer.files(), [APP, CLI, OLD]);
    assert_eq!(computer.read(APP), b"app");
    assert_eq!(computer.read(CLI), b"cli");
    assert_eq!(computer.read(OLD), b"old");
}

#[test]
fn an_update_restarts_the_app() {
    let computer = Computer::new();
    let script = "$null";
    let repository = Repository {
        pages: String::new(),
        files: server(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}",
            script.len()
        )),
    };

    let restart = as_user(&computer, || repository.install(Version::current())).unwrap();

    assert_eq!(restart, computer.directory().join(APP));
}

/// Attaches to the Server of the ahi directory of `appdata`, which the `ahi-cli` of `directory`
/// starts unless one answers.
fn attach(appdata: &Path, directory: &Path) -> std::io::Result<Client> {
    let mut server = Command::new(directory.join(CLI));
    server.arg("server").env("APPDATA", appdata);
    client::connect(&appdata.join("ahi"), &mut server).map(|(client, _)| client)
}

/// Whether a Server of the ahi directory of `appdata` answers, without starting one.
fn answers(appdata: &Path) -> bool {
    let mut none = Command::new("no-such-server");
    client::connect(&appdata.join("ahi"), &mut none).is_ok()
}

/// CI runs it once it has built the setup program. That makes a Start menu shortcut and an
/// uninstall entry for the user who runs it, so it is not for a computer in use.
#[test]
#[ignore]
fn the_setup_program_installs_updates_and_uninstalls_with_programs_that_run() {
    let setup =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(r"target\release\ahi-windows-x64-setup.exe");
    let installed = tempfile::tempdir().unwrap();
    let directory = installed.path();
    fs::write(directory.join(OLD), ping()).unwrap();
    let mut running = [start(&directory.join(OLD))];

    let quietly = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"];
    let install = || {
        let status = Command::new(&setup)
            .args(quietly)
            .arg(format!("/DIR={}", directory.display()))
            .status()
            .unwrap();
        assert!(status.success(), "{status:?}");
    };

    install();

    assert!(directory.join(APP).is_file());
    assert!(directory.join(CLI).is_file());
    assert!(!directory.join(OLD).exists());
    assert_ran(&mut running);
    let link = Path::new(&std::env::var_os("APPDATA").unwrap())
        .join(r"Microsoft\Windows\Start Menu\Programs\ahi.lnk");
    assert_opens_the_app(&link, directory);
    // An update while the Server runs, which goes on as the version that it was.
    let appdata = tempfile::tempdir().unwrap();
    attach(appdata.path(), directory).unwrap().close();
    install();
    assert!(answers(appdata.path()), "the update ended the Server");

    // The uninstaller ends it, and leaves nothing.
    let status = Command::new(directory.join("unins000.exe"))
        .args(quietly)
        .env("APPDATA", appdata.path())
        .status()
        .unwrap();
    assert!(status.success(), "{status:?}");
    // It goes on in a copy of itself.
    let gone = (0..300).any(|_| {
        thread::sleep(std::time::Duration::from_millis(100));
        !directory.join(CLI).exists() && !directory.join("unins000.exe").exists()
    });
    let left = directory.is_dir().then(|| names(directory));
    assert!(gone, "{left:?}");
    assert!(!answers(appdata.path()), "the Server still runs");
    assert!(left.is_none_or(|left| left.is_empty()));
}
