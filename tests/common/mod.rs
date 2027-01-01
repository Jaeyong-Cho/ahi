//! What the tests with the fake Agent of `examples/fake_agent.rs` share.

use std::path::{Path, PathBuf};

use ahi::config::Agent;

/// The fake Agent that plays `scenario`.
pub fn fake(dir: &Path, scenario: &str) -> Agent {
    let file = dir.join("scenario.json");
    std::fs::write(&file, scenario).unwrap();
    // Cargo puts the examples in the profile's directory, at a depth above the test binary that
    // differs between its versions.
    let name = format!("examples/fake_agent{}", std::env::consts::EXE_SUFFIX);
    let program: PathBuf = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|directory| directory.join(&name))
        .find(|program| program.is_file())
        .expect("no fake Agent: `cargo test` builds it, and so does `cargo build --examples`");
    Agent {
        name: "Fake".into(),
        command: program.to_str().unwrap().into(),
        args: vec![file.to_str().unwrap().into()],
        setup: None,
        login: None,
        icon: Default::default(),
    }
}
