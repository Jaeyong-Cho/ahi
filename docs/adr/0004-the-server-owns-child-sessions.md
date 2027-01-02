# The Server owns Child Sessions

An Agent should be able to hand part of its work to another Agent, with the user able to watch that conversation and type into it. `ahi start` therefore opens a Child Session that the Server owns over ACP as it does any Session, in the Space of its Parent. The commands take their meaning from the `run`, `send` and `wait` of herdr-core (hc): the Agent runs them in its shell, they speak to the socket of the Server and print JSON.

So that the user sees all of that work, ahi turns off the subagent tools of Claude Code, `Agent` and `Workflow`, in every Session that it opens or resumes, and has no setting to turn them back on. What those tools could choose for each task, `ahi start` takes as options: the model, the effort and the Role. They hold for that Child alone and leave the Agent Model Defaults (ADR 0005) as they are. When the Agent does not offer a value, the command refuses with those that it does, and the task does not run: a Child that went on with the defaults would cost something else than its Parent asked for, without the Parent knowing.

The auto mode of Claude Code blocks that command without more: its classifier reads it as undermining oversight. ahi therefore passes those Sessions an `autoMode.allow` exception for `ahi start`, beside the built-in rules (`$defaults`). The classifier goes on checking, and no settings file of the user changes.

A Child whose work is over only filled the sidebar until the user closed it. The Server therefore closes a Child once its turn ends, also when it failed or was cancelled. It stays open while any of these holds, and closes when none does:

- A message waits for it, which starts its next turn.
- It has Queued Prompts, held or not.
- Its Agent has work in the background, such as a shell, for as long as that runs. The Child counts as working until then, for `ahi wait` too, but still takes prompts.
- A Session below it is open, as closing it would close that one too.
- It has the focus of a window, active or not. Being visible is not enough: the window shows every open Child of a Session in a Pane beside it, so none of them would close.
- The user has prompted it. Answering a Question or a permission request does not count.

Closing must not cost the Parent anything, so `ahi send` to a closed Child opens it again under its Parent, as long as that is open, even when the user closed it. `ahi wait` without ids includes, once, a closed Child whose result it has not told yet, and says of each Child whether its turn failed or was cancelled.

## Considered Options

- **hc itself**: it runs Agents in terminals and draws their TUIs, so there is no conversation for ahi to draw (ADR 0003).
- **The subagents of the Agent**: only some Agents have them, and the user cannot type into one. ACP can now report them as sessions of their own, so ahi could draw them, but that is a second kind of conversation to receive, store and show beside the Child Session.
- **Only advising `ahi start` in the instructions**: Claude Code mostly used its own subagents all the same, and the user did not see them.
- **An allow rule for `ahi start`**: a rule has the command run without the classifier, and it did not help, as Claude chains `ahi wait` to it and every part of a command needs a rule.
- **MCP tools**: a command in the shell works the same for every Agent, so the MCP server only gives instructions that name it. `ahi ask` is a command for the same reason (ADR 0002).
- **Closing a Child when the turn of its Parent ends**: the Parent could still send it more without opening it again, but finished Children would stay for as long as that turn, which can be hours.
- **A command `ahi close` for the Parent**: the most exact, but a Child stays when the Agent forgets it.
- **A time limit on work in the background**: it would also end a long build.
- **Keeping a Child open while its Pane is visible**: the user could read its end in peace, but finished Children would fill the Panes as they once filled the sidebar.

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
- ahi knows of work in the background only from the adapters of Claude Code and Codex. Claude Code is asked, by `emitRawSDKMessages`, to pass on the messages of its SDK that list its live tasks, tell that one ended and that it is idle again, which covers the Reply that follows a task. A command of Codex that is still in progress when its turn ends is taken for one. Both lean on what an adapter happens to send. The `asyncTasks` extension of ACP would say it outright, but an adapter that is asked for it takes the client for JetBrains AIR and changes other things too, such as leaving out what Claude Code read. A Child of any other Agent closes when its turn ends, which can end such work.
- A Child that leaves a server running stays open and working until the user closes it, and an `ahi wait` for it runs into its timeout.
- A closed Child that the user resumes has no Parent any more, as any resumed Session.
