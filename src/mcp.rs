//! The MCP server of ahi: `ahi mcp`, which an Agent runs over stdio. Its instructions tell the
//! Agent how to write Blocks, so that the files of the user's project need not (ADR 0002).

use std::error::Error;

use rmcp::model::ServerConfig;
use rmcp::transport::stdio;
use rmcp::{ServerHandler, ServiceExt};

/// What makes the ahi binary this server.
pub const COMMAND: &str = "mcp";

/// Names the Session that a server, or the Agent itself, is of, in its environment.
pub const SESSION: &str = "AHI_SESSION";

/// Claude Code keeps 4096 characters of it, and before 2.1.296 only 2048.
const INSTRUCTIONS: &str = "\
The user reads your replies in ahi, a desktop app that draws Markdown visually. Explain with short \
text plus visuals: when you describe a structure, a flow, an interaction, a comparison or numbers, \
draw it without being asked, and keep the prose around it to a few sentences.

Write the visuals in the reply itself, not in a file:

- Structure, dependencies or a process: a ```mermaid fenced block with a flowchart, such as \
`flowchart TD`.
- Calls or messages between parts over time: a ```mermaid fenced block with a sequenceDiagram.
- Shares of a whole: a ```mermaid fenced block with a pie chart.
- Numbers to compare, or a trend: a ```mermaid fenced block with an xychart-beta (bar or line).
- Items compared by several properties: a Markdown table.

Other mermaid diagram types are not drawn. Keep labels short and diagrams small; split a large one \
into several. A short factual answer needs no visual.

To hand part of your work to another agent, run `ahi start \"<task>\"` in the shell. It starts a \
Child Session, which the user sees under yours and can type into, and prints \
{\"session\": \"<id>\"}. The child knows only the task, so make it complete. Options: \
`--title <text>` to name it for the user, `--directory <dir>` for where it works, such as a \
worktree of its own, and `--agent <name>` of ahi's config.toml. Both default to yours.

To talk to another Session, such as your child or parent, run `ahi send <id> \"<text>\"`. It \
reaches its agent once its turn ends, as <ahi from=\"<id> <title>\">text</ahi>; a prompt in that \
form is another agent, not the user. For a child to report, give it your $AHI_SESSION in the task.

To wait, run `ahi wait [<id>...]`, without ids for all your children. It prints each status and \
last reply once one is done or needs the user (`--all`: once none is working), as soon as text is \
sent to you, or after `--timeout <s>`, 180 by default: give the shell command a longer timeout, or \
a shorter `--timeout`. After `done` or `timeout`, wait again, naming only those still working.
";

struct Server;

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::default().with_instructions(INSTRUCTIONS)
    }
}

/// Serves on stdin and stdout until the Agent closes them.
pub fn serve() -> Result<(), Box<dyn Error>> {
    tokio::runtime::Builder::new_current_thread()
        // For the wait on closing the transport.
        .enable_time()
        .build()?
        .block_on(async {
            Server.serve(stdio()).await?.waiting().await?;
            Ok(())
        })
}
