//! Runs the script that installs the app on macOS and Linux, with a directory as the release and as
//! the user's, so that this computer stays as it is. Stand-ins say which computer it is.
#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

const SCRIPT: &str = include_str!("../install.sh");
const RELEASES: &str = "https://github.com/Jaeyong-Cho/ahi/releases/latest/download";
const LINUX: &str = r#"[ "$1" = -m ] && echo x86_64 || echo Linux"#;

struct Computer(TempDir);

impl Computer {
    /// One whose `uname` runs `uname`.
    fn new(uname: &str) -> Self {
        let computer = Self(tempfile::tempdir().unwrap());
        for directory in ["bin", "home", "release", "Applications"] {
            fs::create_dir(computer.path(directory)).unwrap();
        }
        computer.stand_in("uname", uname);
        computer
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Written by another process: Linux runs no file that a thread of this one has open to write.
    fn stand_in(&self, program: &str, body: &str) {
        let mut child = Command::new("sh")
            .args(["-c", r#"cat >"$0" && chmod +x "$0""#])
            .arg(self.path("bin").join(program))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let script = format!("#!/bin/sh\n{body}\n");
        let mut input = child.stdin.take().unwrap();
        input.write_all(script.as_bytes()).unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
    }

    fn install(&self) -> Output {
        assert!(SCRIPT.contains(RELEASES) && SCRIPT.contains("=/Applications/"));
        let release = format!("file://{}", self.path("release").display());
        let applications = format!("='{}'/", self.path("Applications").display());
        let script = SCRIPT
            .replace(RELEASES, &release)
            .replace("=/Applications/", &applications);
        let mut path = OsString::from(self.path("bin"));
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        let mut child = Command::new("bash")
            .env("PATH", path)
            .env("HOME", self.path("home"))
            .env_remove("XDG_DATA_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // As `curl | bash` does.
        let mut input = child.stdin.take().unwrap();
        input.write_all(script.as_bytes()).unwrap();
        drop(input);
        child.wait_with_output().unwrap()
    }

    fn assert_installs(&self) {
        let output = self.install();
        assert!(output.status.success(), "{output:?}");
    }

    fn assert_refuses(&self, reason: &str) {
        let output = self.install();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(reason), "{said}");
    }

    /// Releases for Linux two programs that hold `content`, packed as CI does.
    fn release_for_linux(&self, content: &str) {
        self.pack_for_linux(content, &["ahi-app", "ahi-cli"]);
    }

    fn pack_for_linux(&self, content: &str, programs: &[&str]) {
        for program in programs {
            fs::write(self.path(program), format!("{program} {content}")).unwrap();
        }
        run(Command::new("tar")
            .arg("-czf")
            .arg(self.path("release/ahi-linux-x64.tar.gz"))
            .arg("-C")
            .arg(self.0.path())
            .args(programs)
            .arg("-C")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets"))
            .args(["ahi.desktop", "icon.svg"]));
    }

    /// The names of the files in `~/.local/bin`, in order.
    fn installed(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.path("home/.local/bin"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }
}

fn run(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn installs_the_release_on_linux_and_replaces_it() {
    let computer = Computer::new(LINUX);
    computer.release_for_linux("first");
    computer.assert_installs();

    assert_eq!(computer.read("home/.local/bin/ahi-app"), "ahi-app first");
    assert_eq!(computer.read("home/.local/bin/ahi-cli"), "ahi-cli first");
    let entry = computer.read("home/.local/share/applications/ahi.desktop");
    let app = computer.path("home/.local/bin/ahi-app");
    let exec = format!("Exec=\"{}\"", app.display());
    assert!(entry.lines().any(|line| line == exec), "{entry}");
    let icon = "home/.local/share/icons/hicolor/scalable/apps/ahi.svg";
    assert!(computer.path(icon).is_file());

    computer.release_for_linux("second");
    computer.assert_installs();
    computer.assert_installs();
    assert_eq!(computer.installed(), ["ahi-app", "ahi-cli"]);
    for program in computer.installed() {
        let path = computer.path("home/.local/bin").join(&program);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!("{program} second")
        );
        run(Command::new("test").arg("-x").arg(path));
    }
}

#[test]
fn removes_the_old_program_on_linux() {
    let computer = Computer::new(LINUX);
    fs::create_dir_all(computer.path("home/.local/bin")).unwrap();
    fs::write(computer.path("home/.local/bin/ahi"), "old").unwrap();
    computer.release_for_linux("first");

    computer.assert_installs();

    assert_eq!(computer.installed(), ["ahi-app", "ahi-cli"]);
}

#[test]
fn a_failed_download_leaves_the_app_on_linux_as_it_was() {
    let computer = Computer::new(LINUX);
    computer.release_for_linux("first");
    computer.assert_installs();
    fs::remove_file(computer.path("release/ahi-linux-x64.tar.gz")).unwrap();

    assert!(!computer.install().status.success());

    assert_eq!(computer.read("home/.local/bin/ahi-app"), "ahi-app first");
    assert_eq!(computer.read("home/.local/bin/ahi-cli"), "ahi-cli first");
}

/// Both are copied aside before either replaces anything.
#[test]
fn a_program_that_cannot_be_copied_leaves_the_old_pair_on_linux() {
    let computer = Computer::new(LINUX);
    computer.release_for_linux("first");
    computer.assert_installs();
    fs::write(computer.path("home/.local/bin/ahi"), "old").unwrap();
    fs::remove_file(computer.path("ahi-cli")).unwrap();
    computer.pack_for_linux("second", &["ahi-app"]);

    assert!(!computer.install().status.success());

    assert_eq!(computer.read("home/.local/bin/ahi-app"), "ahi-app first");
    assert_eq!(computer.read("home/.local/bin/ahi-cli"), "ahi-cli first");
    assert_eq!(computer.read("home/.local/bin/ahi"), "old");
}

#[test]
fn refuses_a_computer_that_no_release_is_for() {
    let arm = Computer::new(r#"[ "$1" = -m ] && echo aarch64 || echo Linux"#);
    arm.assert_refuses("needs an x86_64 computer");

    let intel = Computer::new("echo Darwin");
    intel.stand_in("sysctl", "echo 0");
    intel.assert_refuses("needs a Mac with Apple silicon");

    Computer::new("echo FreeBSD").assert_refuses("macOS and Linux only");
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    const CONTENTS: &str = "Applications/ahi.app/Contents";
    const LINK: &str = "home/.local/bin/ahi-cli";

    fn mac() -> Computer {
        let computer = Computer::new("echo Darwin");
        computer.stand_in("sysctl", "echo 1");
        computer
    }

    /// Releases an app whose two programs hold `content`, bundled as CI does.
    fn release(computer: &Computer, content: &str) {
        fs::create_dir_all(computer.path("target/release")).unwrap();
        for program in ["ahi-app", "ahi-cli"] {
            let path = computer.path("target/release").join(program);
            fs::write(path, format!("{program} {content}")).unwrap();
        }
        bundle(computer);
    }

    /// What the installed app and the link to its command hold.
    fn installed(computer: &Computer) -> [String; 2] {
        [
            computer.read(&format!("{CONTENTS}/MacOS/ahi-app")),
            computer.read(LINK),
        ]
    }

    fn assert_links_into_the_app(computer: &Computer) {
        let cli = computer.path(CONTENTS).join("MacOS/ahi-cli");
        assert_eq!(fs::read_link(computer.path(LINK)).unwrap(), cli);
    }

    fn bundle(computer: &Computer) {
        run(Command::new("scripts/bundle-macos.sh")
            .arg(computer.path("release"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("CARGO_TARGET_DIR", computer.path("target")));
    }

    #[test]
    fn installs_the_release_and_replaces_it() {
        let computer = mac();
        release(&computer, "first");
        computer.assert_installs();
        assert_eq!(installed(&computer), ["ahi-app first", "ahi-cli first"]);
        assert_links_into_the_app(&computer);
        let plist = computer.read(&format!("{CONTENTS}/Info.plist"));
        let executable = "<key>CFBundleExecutable</key><string>ahi-app</string>";
        assert!(plist.contains(executable), "{plist}");

        release(&computer, "second");
        computer.assert_installs();
        computer.assert_installs();
        assert_eq!(installed(&computer), ["ahi-app second", "ahi-cli second"]);
        assert_links_into_the_app(&computer);
        let left = fs::read_dir(computer.path("Applications")).unwrap().count();
        assert_eq!(left, 1, "only the app may be left");
    }

    #[test]
    fn makes_the_link_anew_over_what_is_there() {
        let computer = mac();
        fs::create_dir_all(computer.path("home/.local/bin")).unwrap();
        std::os::unix::fs::symlink("/nowhere", computer.path(LINK)).unwrap();
        release(&computer, "first");

        computer.assert_installs();

        assert_links_into_the_app(&computer);
    }

    /// The app is installed by then, and the update button would report a failure.
    #[test]
    fn a_link_that_cannot_be_made_is_only_warned_about() {
        let computer = mac();
        fs::write(computer.path("home/.local"), "in the way").unwrap();
        release(&computer, "first");

        let output = computer.install();

        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("ahi-cli was not linked"), "{said}");
        let program = format!("{CONTENTS}/MacOS/ahi-app");
        assert_eq!(computer.read(&program), "ahi-app first");
    }

    /// However the user copies it, the Finder included.
    #[test]
    fn the_image_holds_the_app_as_it_was_signed_and_a_link_to_the_folder_for_it() {
        let computer = mac();
        // Real programs, whose signatures are in their files.
        let program = std::env::current_exe().unwrap();
        fs::create_dir_all(computer.path("target/release")).unwrap();
        for name in ["ahi-app", "ahi-cli"] {
            fs::copy(&program, computer.path("target/release").join(name)).unwrap();
        }
        bundle(&computer);
        let volume = computer.path("volume");
        run(Command::new("hdiutil")
            .args(["attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint"])
            .arg(&volume)
            .arg(computer.path("release/ahi-macos-arm64.dmg")));

        let folder = fs::read_link(volume.join("Applications"));
        let verified = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(volume.join("ahi.app"))
            .output();

        let programs = volume.join("ahi.app/Contents/MacOS");
        let both = programs.join("ahi-app").is_file() && programs.join("ahi-cli").is_file();

        run(Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(&volume));
        assert_eq!(folder.unwrap(), Path::new("/Applications"));
        let verified = verified.unwrap();
        assert!(verified.status.success(), "{verified:?}");
        assert!(both, "the app holds both programs");
    }

    #[test]
    fn a_failed_download_leaves_the_app_as_it_was() {
        let computer = mac();
        release(&computer, "first");
        computer.assert_installs();
        fs::remove_file(computer.path("release/ahi-macos-arm64.dmg")).unwrap();

        assert!(!computer.install().status.success());

        assert_eq!(installed(&computer), ["ahi-app first", "ahi-cli first"]);
    }
}
