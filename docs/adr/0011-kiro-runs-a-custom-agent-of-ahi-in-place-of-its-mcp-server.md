# Kiro runs a custom agent of ahi in place of its MCP server

An Agent learns what ahi draws and which commands it has from the instructions of the MCP server of ahi (ADR 0002). A company can turn MCP off in Kiro, and the instructions are then gone. So Kiro gets no MCP server. ahi writes the custom agent `ahi` to `~/.kiro/agents/ahi.md` (the folder of `KIRO_HOME`, where Kiro takes that), with the same instructions as its system prompt, and starts each session with it: `_meta.kiro.modeId` for a new one, the setting `mode` for one that is loaded.

Kiro is known by `agentCapabilities._meta.kiro` in its answer to `initialize`, not by its name in `config.toml`, so a wrapper of `kiro-cli acp` is Kiro too.

## Considered Options

- **The MCP server, as for the other Agents**: nothing to write, but it is what a company blocks.
- **A file in the project, or a steering file**: it changes the project of the user, or also what Kiro does outside ahi.
- **An adapter trait with an implementation per Agent**: three Agents that differ in a few places do not earn it. What is Kiro's alone is in `src/kiro.rs`, as `claude_code_meta` is for Claude Code.

## Consequences

- ahi writes a file in the home directory of the user. It carries a line that says so. A file of that name without the line is the user's, is never changed, and keeps the session from starting.
- Kiro accepts a mode that it does not have and says nothing. So ahi sends no prompt unless Kiro offers `ahi` from the user's folder and has it current. An agent `ahi` of a workspace takes the place of ahi's, and is refused too.
- Kiro names an agent by its `name:` line, not its file name, and of two such files in the user's folder the later one wins. The option it offers has no path, so ahi knows its own by the `description` it wrote, and refuses another. A copy of ahi's own file under another name has that description and passes.
- The agent lists its tools: read, write, shell, web and MCP. `*` without `invoke_sub_agent` leaves other tools that start subagents, which the user would not see. Tools of Kiro that are not listed are not there.
- Kiro takes the prompt of a custom agent as its whole system prompt. Steering files and `AGENTS.md` it still reads by itself.
- The shell of Kiro stops waiting for a command after 120 seconds unless it is given a timeout, so the instructions have Kiro give `ahi-cli ask` and `ahi-cli wait` a long one.
- A sandbox of Kiro that blocks the network also blocks the socket of the Server (macOS). The commands then say so, while the conversation and what it draws go on.
