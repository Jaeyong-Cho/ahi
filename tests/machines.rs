//! The machines that the window can attach to, and how `ssh` runs `ahi-cli` on one.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use ahi::config::{Config, save_machine};
use ahi::machines::{self, Machine};

fn machine(name: &str, host: &str, ahi: Option<&str>) -> Machine {
    Machine {
        name: name.into(),
        host: host.into(),
        ahi: ahi.map(str::to_owned),
    }
}

fn write(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

#[test]
fn lists_the_hosts_of_ssh_and_those_of_config_toml() {
    let home = tempfile::tempdir().unwrap();
    write(
        &home.path().join(".ssh/config"),
        "Include more\nHost * !x\n  User me\nHost box \"other one\" # note\n\nHost github.com\n  User git\n",
    );
    write(&home.path().join(".ssh/more"), "Host=first\n");
    let file = home.path().join("config.toml");
    write(
        &file,
        "[[machine]]\nhost = \"user@build\"\nname = \"build server\"\nahi = \"~/bin/ahi\"\n\n[[machine]]\nhost = \"box\"\n",
    );

    let found = machines::list(home.path(), &Config::load(&file));

    assert_eq!(
        found,
        [
            // What config.toml says of a host comes in place of that of ssh.
            machine("build server", "user@build", Some("~/bin/ahi")),
            machine("box", "box", None),
            machine("first", "first", None),
            machine("other one", "other one", None),
        ]
    );
}

/// As PowerShell 5 writes a file.
#[test]
fn lists_the_first_host_of_a_file_with_a_byte_order_mark() {
    let home = tempfile::tempdir().unwrap();
    write(&home.path().join(".ssh/config"), "\u{feff}Host first\n");

    let found = machines::list(home.path(), &Config::load(&home.path().join("config.toml")));

    assert_eq!(found, [machine("first", "first", None)]);
}

/// A backslash separates only on Windows, and is part of a name elsewhere.
#[test]
fn includes_a_file_of_the_home_by_the_separators_of_this_system() {
    let home = tempfile::tempdir().unwrap();
    write(&home.path().join(".ssh/config"), "Include ~\\.ssh\\more\n");
    write(&home.path().join(".ssh/more"), "Host far\n");

    let found = machines::list(home.path(), &Config::load(&home.path().join("config.toml")));

    let far = [machine("far", "far", None)];
    assert_eq!(found, far[..usize::from(cfg!(windows))]);
}

#[test]
fn ssh_notices_a_link_that_dropped_or_never_comes_up() {
    let ssh = Machine::of("box".into()).ssh();

    let args: Vec<_> = ssh.get_args().filter_map(|arg| arg.to_str()).collect();

    for option in ["ServerAliveInterval=15", "ConnectTimeout=15"] {
        assert!(
            args.windows(2).any(|pair| pair == ["-o", option]),
            "{args:?}"
        );
    }
}

#[test]
fn remembers_the_chosen_machine_and_forgets_it_for_this_computer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    write(&file, "# mine\nlanguage = \"ko\"\n");

    save_machine(&file, Some("box")).unwrap();
    assert_eq!(Config::load(&file).machine.as_deref(), Some("box"));
    save_machine(&file, None).unwrap();

    assert_eq!(Config::load(&file).machine, None);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# mine\nlanguage = \"ko\"\n"
    );
}

/// Runs what `ssh` is given to run, as the shell of the other machine would. On Windows, by the
/// `sh` of Git.
fn run_there(machine: &Machine, home: &Path) -> Output {
    let ssh = machine.ssh();
    let script = ssh.get_args().last().unwrap();
    Command::new("sh")
        .arg("-c")
        .arg(script)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

fn install(file: &Path) {
    write(file, "#!/bin/sh\necho \"ran $1\"\n");
    // The `sh` of Git runs any file that starts with `#!`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn finds_a_cli_that_is_not_on_the_path_and_the_one_that_config_toml_names() {
    let home = tempfile::tempdir().unwrap();
    install(&home.path().join(".local/bin/ahi-cli"));
    install(&home.path().join("bin/my-ahi"));

    for ahi in [None, Some("~/bin/my-ahi")] {
        let output = run_there(&machine("m", "m", ahi), home.path());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ran connect\n");
    }
}

#[test]
fn says_how_to_install_ahi_where_there_is_no_cli() {
    // The app of this computer would be found.
    if Path::new("/Applications/ahi.app/Contents/MacOS/ahi-cli").exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    // The one program of 0.5.0 and older, which has another name.
    install(&home.path().join(".local/bin/ahi"));

    let output = run_there(&machine("m", "m", None), home.path());

    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("install.sh | bash"), "{said}");
}
