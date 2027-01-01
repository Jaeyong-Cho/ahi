# The Server owns Child Sessions

An Agent should be able to hand part of its work to another Agent, with the user able to watch that conversation and type into it. `ahi start` therefore opens a Child Session that the Server owns over ACP as it does any Session, in the Space of its Parent. The commands take their meaning from the `run`, `send` and `wait` of herdr-core (hc): the Agent runs them in its shell, they speak to the socket of the Server and print JSON.

## Considered Options

- **hc itself**: it runs Agents in terminals and draws their TUIs, so there is no conversation for ahi to draw (ADR 0003).
- **The subagents of the Agent**: only some Agents have them, and the user can neither follow one as it goes nor answer it.
- **MCP tools**: a command in the shell works the same for every Agent, so the MCP server only gives instructions that name it. `ahi ask` is a command for the same reason (ADR 0002).

## Consequences

- `ahi` names a Session by the name of its stored record, which holds across restarts of the Server, unlike the id that a window has.
- A Server puts `AHI_SESSION` and, last on the `PATH`, the directory of its own program into the environment of each Agent.
- Cancelling a turn of the Parent does not reach its Children.
- Without a Unix socket (Windows), an Agent cannot start a Session.
