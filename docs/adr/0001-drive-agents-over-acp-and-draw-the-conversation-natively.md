# Drive agents over ACP and draw the conversation natively

Reading an agent's long text answers in a terminal is tiring, and showing visuals in a pane beside the agent's TUI would repeat what the TUI already shows. So the app is an Agent Client Protocol (ACP) client: it starts each agent itself and draws the whole conversation in GPUI, with prose, tool calls, diffs and visual blocks in one stream. The cost is the TUI-only parts of each agent, such as some built-in slash commands (`/compact`, `/effort` in Claude Code), pickers and the status line.

## Considered Options

- **A window beside the terminal** that agents send visuals to over MCP: no change to how agents run, but the same answer would appear twice, once in the TUI and once in the window.
- **A terminal emulator that inserts visuals into the TUI's output**: the TUI redraws its screen, so inserted visuals break.
- **The Claude Agent SDK directly**: the most control over Claude Code, but it works only for Claude and needs a TypeScript or Python sidecar. ACP covers Claude Code, Codex, Gemini CLI, OpenCode and others.
- **Plain terminal panes as in herdr-desktop**: left out of the first version. Shell work stays in the user's terminal. Replaced by [ADR 0006](0006-a-command-in-a-terminal-opens-a-session.md).

## Consequences

- Each agent session is owned by the app process. Closing the window ends the agents, and reopening it resumes their sessions through ACP. Replaced by [ADR 0003](0003-a-server-owns-the-sessions.md).
- Claude Code is the first agent built and tested, but nothing outside the code that starts a given agent may assume which agent it is: Codex, Gemini CLI and others must work by configuration alone.
