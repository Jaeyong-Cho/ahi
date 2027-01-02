//! The MCP server of ahi: `ahi-cli mcp`, which an Agent runs over stdio. Its instructions tell the
//! Agent how to write Blocks, so that the files of the user's project need not (ADR 0002). Kiro
//! gets the same instructions from its custom agent instead (ADR 0011).

use std::error::Error;

use rmcp::model::ServerConfig;
use rmcp::transport::stdio;
use rmcp::{ServerHandler, ServiceExt};

/// The command of `ahi-cli` that is this server.
pub const COMMAND: &str = "mcp";

/// Names the Session that a server, or the Agent itself, is of, in its environment.
pub const SESSION: &str = "AHI_SESSION";

/// How to write Blocks. With [`COMMANDS`], Claude Code keeps 4096 characters of it, and before
/// 2.1.296 only 2048.
const BLOCKS: &str = "\
The user reads your replies in ahi, a desktop app that draws Markdown. To explain structure, flow, \
interaction, comparison or numbers, draw unasked, in the reply, not a file, with few sentences. \
Choose by what the user wants to understand, in a ```mermaid block:

- Components and how they talk: a flowchart, edges labelled.
- Messages between parts, in order: a sequenceDiagram.
- States and what changes them: stateDiagram-v2. Data and its relations: erDiagram. `:::focus` \
works in both.
- Steps and exceptions of a use case, or calls between functions: a flowchart.
- Shares of a whole: pie chart. Numbers or a trend: xychart-beta (bar or line).
- Items compared by several properties: a Markdown table.

For the layers of a system, write a ```layers block, not a flowchart: run `ahi-cli diagram layers` \
first for its syntax.

One diagram answers one question: about 12 boxes at most, short labels. In a flowchart, put \
`:::focus` on the box the reply is about; a store is `[(name)]`, an external system or user \
`([name])`. No other mermaid type is drawn. Short facts need none.

To show a screen you propose, such as a dialog, never draw ASCII: write a ```mockup block of one \
JSON object, which ahi draws itself; only trees fold. \
Each node has a `type`:
- `row`, `col`, `box` (bordered) hold `children`, with an optional `width` in px. `separator`.
- `window` {title, width, children}. `tabs`: its `children` are tabs {\"label\", \"active\": true, \
\"children\"}; only the active one, else the first, shows.
- `input` {label, value, placeholder}, `select` {label, value}, `checkbox`, `radio`, `switch` \
{label, checked}.
- `tree`: its `children` are items {\"label\", \"icon\", \"status\", \"tone\", \"open\": false, \
\"actions\": [{\"icon\", \"label\"}], \"children\": [items]}.
- `button` {label, icon, tone}, `text` {text, tone}, `badge` {label, tone}, `icon` {name, tone}.
`tone` is success|warning|danger|info|muted. Icons are Lucide names, such as `folder`.
";

/// What an Agent can ask of the Server in its shell.
const COMMANDS: &str = "
To ask the user, run `ahi-cli ask` with JSON on stdin (a heredoc) and the longest shell timeout you \
can. It prints {\"answers\": [...]} in order; wait for them before dependent work.
{\"body\": \"<markdown>\", \"questions\": [{\"prompt\": \"..\", \"kind\": \"single|multi|text|confirm\", \
\"options\": [\"..\"], \"allow_other\": true}]}
Options: single, multi only.

To hand work to another agent, run `ahi-cli start \"<task>\"`. It starts a Child Session, which the \
user sees and can type into, and prints {\"session\": \"<id>\"}. It knows only the task, so make it \
complete. Options: `--title <text>` to name it, `--directory <dir>` for where it works, such as its \
own worktree, and `--agent <name>` of ahi's config.toml. Both default to yours. \
`--model <value>`, `--effort <value>` and `--role <name>` (a custom agent of Claude Code) are for \
that Child alone. A value not offered is refused, listing those that are. A Child Session closes by \
itself once its turn is over, so a task whose result you need must finish within the turn.

In Claude Code, the built-in `Agent` and `Workflow` tools are off. When a skill asks for a \
subagent or workflow, `ahi-cli start` each part instead, then `ahi-cli wait`.

To talk to another Session, run `ahi-cli send <id> \"<text>\"`. It arrives once its turn \
ends, as <ahi from=\"<id> <title>\">text</ahi>; a prompt in that form is another agent, not the \
user. It also opens a closed Child Session again, if its Parent is open. For a \
child to report, give it your $AHI_SESSION in the task.

To wait, run `ahi-cli wait [<id>...]`, without ids for all children. It prints each status and last \
reply once one stops working or needs the user (`--all`: once none is working), when text is sent \
to you, or after `--timeout <s>`, 180 by default: give the shell command a longer timeout, or pass \
a shorter one. After `done` or `timeout`, wait again for those still working. `outcome` says if \
the turn completed, failed (with `error`) or was cancelled. Without ids, a closed child is told once.
";

/// As [`COMMANDS`], for the other shell that an Agent has on Windows. Windows PowerShell pipes
/// text as ASCII unless it is told otherwise.
const POWERSHELL: &str = if cfg!(windows) {
    "
PowerShell has no heredoc. There, give `ahi-cli ask` its JSON like this:
$OutputEncoding = [Text.UTF8Encoding]::new()
@'
<JSON>
'@ | ahi-cli ask
"
} else {
    ""
};

/// How the user's reply is drawn and what ahi lets an Agent run, as the server says it.
pub fn instructions() -> String {
    format!("{BLOCKS}{COMMANDS}{POWERSHELL}")
}

struct Server;

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::default().with_instructions(instructions())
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
