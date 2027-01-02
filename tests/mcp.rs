//! `ahi-cli mcp`, the MCP server that an Agent runs, asked by an MCP client.

use std::process::Stdio;

use rmcp::ServiceExt;
use rmcp::transport::TokioChildProcess;
use tokio::io::AsyncReadExt;

#[test]
fn the_instructions_name_the_blocks_that_ahi_draws() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (instructions, errors) = runtime.block_on(async {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ahi-cli"));
        command.arg("mcp");
        let (transport, stderr) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let client = ().serve(transport).await.unwrap();
        let instructions = client.peer_info().unwrap().instructions.clone();
        client.cancel().await.unwrap();
        let mut errors = String::new();
        stderr.unwrap().read_to_string(&mut errors).await.unwrap();
        (instructions.expect("instructions"), errors)
    });

    assert_eq!(errors, "", "the server failed");

    for kind in [
        "```mermaid",
        "flowchart",
        "sequenceDiagram",
        "erDiagram",
        "stateDiagram-v2",
        "pie",
        "xychart-beta",
        "table",
        // `ahi-cli` prints it on every system, with no Server.
        "```layers",
        "`ahi-cli diagram layers`",
        // What marks the part a diagram is about, a store and what is outside.
        "`:::focus`",
        "`[(name)]`",
        "`([name])`",
        "```mockup",
        "`row`",
        "`col`",
        "`box`",
        "`separator`",
        "`tree`",
        "`button`",
        "`text`",
        "`badge`",
        "`icon`",
        "`window`",
        "`tabs`",
        "`input`",
        "`select`",
        "`checkbox`",
        "`radio`",
        "`switch`",
        "success|warning|danger|info|muted",
    ] {
        assert!(instructions.contains(kind), "no {kind}: {instructions}");
    }
    if cfg!(unix) {
        // Else the shell ends `ahi-cli wait` before it returns.
        assert!(instructions.contains("longer timeout"), "{instructions}");
        assert!(instructions.contains("still working"), "{instructions}");
        // What to do instead of the tools that are off.
        assert!(
            instructions.contains("`Agent` and `Workflow` tools are off"),
            "{instructions}"
        );
        assert!(
            instructions.contains("asks for a subagent"),
            "{instructions}"
        );
        assert!(
            instructions.contains("opens a closed Child Session again"),
            "{instructions}"
        );
        // How to ask, as no tool says what `ahi-cli ask` takes.
        for part in [
            "ahi-cli ask",
            "ahi-cli start",
            "ahi-cli send",
            "ahi-cli wait",
            "--model <value>",
            "--effort <value>",
            "--role <name>",
            "stdin",
            "\"body\"",
            "\"questions\"",
            "\"prompt\"",
            "single|multi|text|confirm",
            "\"options\"",
            "allow_other",
            "\"answers\"",
            "longest shell timeout",
            // What `ahi-cli wait` says of each.
            "`outcome`",
            "`error`",
            "closed child is told once",
            // A Child knows nothing else.
            "so make it complete",
            // What is to be finished within the turn.
            "closes by itself once its turn is over",
            "must finish within the turn",
        ] {
            assert!(instructions.contains(part), "no {part}: {instructions}");
        }
    } else {
        // `ahi-cli` has no such commands on Windows.
        for part in [
            "ahi-cli ask",
            "ahi-cli start",
            "ahi-cli send",
            "ahi-cli wait",
        ] {
            assert!(!instructions.contains(part), "{part}: {instructions}");
        }
    }
    // No program has that name any more.
    for command in ["ask", "start", "send", "wait"] {
        let old = format!("`ahi {command}");
        assert!(!instructions.contains(&old), "{old}: {instructions}");
    }
    // Claude Code cuts off the rest.
    assert!(instructions.chars().count() <= 4096);
}
