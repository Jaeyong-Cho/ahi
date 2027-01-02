# A command in a Terminal opens a Session

The sidebar listed every stored Session, and an Agent started from a button, away from the shell where the work is. As in herdr, the window now shows only what is open, and the user works in Terminals that the Server owns. But typing `claude` or `codex` there opens no TUI: a Session over ACP takes the place of the Terminal, and closing it returns to the same shell. So the conversation is still drawn natively (ADR 0001), and it is started where the user already is.

## Considered Options

- **The TUI of the Agent in the Terminal, with only its Status in the sidebar**, as herdr does: nothing is lost of the TUI, but there is no conversation for ahi to draw.
- **A new Session beside the Terminal**: the command would return at once, and the user would end up with two places for one task.
- **Every interactive start as a Session, with the options that ahi does not know ignored**: an ignored option can change what the Agent may do. Only a prompt, `--resume`, `--continue` and `--model` open a Session. Anything else runs the original program, which the list of Agents leaves out.
- **Terminals that the window owns**: simpler, but closing the window would end the shells while the Sessions go on (ADR 0003).

## Consequences

- A closed Session leaves the window but not the Store, which keeps it for 7 days (ADR 0003). It comes back by `--resume` or `/resume`, which also list the conversations that the Agent had outside ahi.
- A Space is listed while it has a tab: closing the last one closes the Space.
- Closing a Parent closes its Children, which have no Terminal of their own.
- No shell survives a restart of the Server. The tabs come back with new shells in their last directories, and their Sessions as idle.
- An Agent of `config.toml` other than Claude Code, Codex and Kiro has no command yet, and starts from a menu beside the button for a new Terminal.
- The prefix `Ctrl+A` is taken from the shell and from the prompt. Pressed twice, it reaches them.
- On Windows the shell is PowerShell. The commands there are `ahi-cli` itself, as `claude.exe`, `codex.exe` and `kiro-cli.exe`: the default execution policy refuses a `.ps1`, a `.cmd` breaks the quotes and newlines of a prompt, and a function of PowerShell takes the `--`.
