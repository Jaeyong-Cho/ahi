# The Server owns Child Sessions

An Agent should be able to hand part of its work to another Agent, with the user able to watch that conversation and type into it. `ahi start` therefore opens a Child Session that the Server owns over ACP as it does any Session, in the Space of its Parent. The commands take their meaning from the `run`, `send` and `wait` of herdr-core (hc): the Agent runs them in its shell, they speak to the socket of the Server and print JSON.

So that the user sees all of that work, ahi turns off the subagent tools of Claude Code, `Agent` and `Workflow`, in every Session that it opens or resumes, and has no setting to turn them back on. What those tools could choose for each task, `ahi start` takes as options: the model, the effort and the Role. They hold for that Child alone and leave the Agent Model Defaults (ADR 0005) as they are. When the Agent does not offer a value, the command refuses with those that it does, and the task does not run: a Child that went on with the defaults would cost something else than its Parent asked for, without the Parent knowing.

The auto mode of Claude Code blocks that command without more: its classifier reads it as undermining oversight. ahi therefore passes those Sessions an `autoMode.allow` exception for `ahi start`, beside the built-in rules (`$defaults`). The classifier goes on checking, and no settings file of the user changes.

## Considered Options

- **hc itself**: it runs Agents in terminals and draws their TUIs, so there is no conversation for ahi to draw (ADR 0003).
- **The subagents of the Agent**: only some Agents have them, and the user cannot type into one. ACP can now report them as sessions of their own, so ahi could draw them, but that is a second kind of conversation to receive, store and show beside the Child Session.
- **Only advising `ahi start` in the instructions**: Claude Code mostly used its own subagents all the same, and the user did not see them.
- **An allow rule for `ahi start`**: a rule has the command run without the classifier, and it did not help, as Claude chains `ahi wait` to it and every part of a command needs a rule.
- **MCP tools**: a command in the shell works the same for every Agent, so the MCP server only gives instructions that name it. `ahi ask` is a command for the same reason (ADR 0002).

## Consequences

- `ahi` names a Session by the name of its stored record, which holds across restarts of the Server, unlike the id that a window has.
- A Server puts `AHI_SESSION` and, last on the `PATH`, the directory of its own program into the environment of each Agent.
- Cancelling a turn of the Parent does not reach its Children.
- Without a Unix socket (Windows), an Agent cannot start a Session, so Claude Code keeps its own subagents there.
- With one of those options, `ahi start` answers only once the Child is connected and holds the values.
- A skill that Claude Code itself runs in a subagent, without those tools, can still go unseen.
- The exception is prose for a classifier, so a later Claude Code may judge it differently.
- `$defaults` brings the built-in rules back for a user who replaced them in `autoMode.allow`, in the Sessions of ahi alone.
- Codex keeps its own subagents. `agents.enabled=false` in `CODEX_CONFIG` turns them off (`features.multi_agent=false` alone does not), but its default sandbox blocks the socket that `ahi start` speaks to, so it would be left unable to hand out work. A permission profile that opens that socket alone, passed per session, is refused by `codex-acp` 2.18.0, which does not list such a profile as a mode. Opening more than that was rejected. `ahi ask`, `send` and `wait` use the same socket and are likely blocked for Codex too, which is untested.
