# ahi

Human AI Interface: a desktop app that runs AI coding agents and draws each conversation with them
visually. It is in early development. You open as many conversations as you like in your project
directories, each with an Agent of its own, running at once. The sidebar lists the directories that
have an open conversation or terminal, and below them the open conversations of all of them. A
conversation stays open until you close it, which ends its Agent and those it started, and keeps its
record.

## Terminals

On macOS and Linux, Add Space opens a new Space with your shell in your home directory, without
asking for a folder: `cd` to where you work. Running `ahi-app` in a directory opens the Space of
that directory. The `+` of a Space opens another terminal. The terminals and conversations of a
Space are tabs. A new tab, also one of an Agent from the `+` menu, starts where the tab that you last
had in front in that Space now is. A shell goes on while the window is closed, until it exits, which
closes its tab, or the Server stops. Windows has no terminals yet.

A Space is named after the directory that its first tab is in, and `~` at home: `cd` there and the
name follows. Running `ahi-app` in a directory goes to the oldest open Space that is now in it, and adds
one when there is none.

When the Server starts again, the tabs are as you left them, also after it was killed: in their
order and with their names, each terminal with a new shell in the directory that the last one was
in, and each conversation in its place, idle until you prompt it. What ran in a shell is not started
again. Where a directory is gone, a shell starts in your home directory.

Type `claude`, `codex` or `kiro-cli` in a terminal, and a conversation with that Agent takes the
place of the terminal, working in the directory of the shell. `/exit` or closing it returns to the
same shell. A prompt, `--model`, `--resume` and `--continue` go with `claude`; a prompt, `-m`,
`resume` and `resume --last` with `codex`. `kiro-cli` and `kiro-cli chat` take `--resume`,
`--resume-picker` and `--resume-id`; a prompt and `--model` go only with `kiro-cli chat`. With any
other argument, or in a pipe, your own program runs as you typed it. The same happens when
`config.toml` lists no Agent named `Claude Code`, `Codex` or `Kiro`. zsh, bash and POSIX `sh` keep
finding the three after your shell files change `PATH`; in another shell, in a shell started inside
a Terminal, or with a prompt hook that puts its own directory first again, your own program can win.
An alias to the path of a program always runs it.

## Keys

These work wherever the focus is, in a terminal or in a conversation. The chords are held with Cmd on
macOS and with Ctrl+Shift elsewhere. The others follow `Ctrl+A`, as in tmux. Press `Ctrl+A` twice to
give it to the shell or the prompt.

| Chord | After `Ctrl+A` | What it does |
| --- | --- | --- |
| `N` | | Adds a Space: a shell in your home directory (on Windows, of a folder you pick) |
| `T` | `c` | Opens a terminal in the Space (on Windows, a conversation) |
| `W` | `x` | Closes the tab, with its shell and conversation, or the Child Session shown |
| | `&` | Closes the Space: all its terminals and conversations |
| `1` to `9` | `1` to `9` | Goes to that tab |
| `[` and `]` with Shift | `p` and `n` | Goes to the previous or next tab |
| | `w` | Lists the tabs to pick from |
| | `s` | Lists the Spaces to pick from |
| | `,` | Renames the tab |
| | `d` | Closes the window; shells and Agents go on |
| `=` or `+` | | Makes the text of the window bigger |
| `-` | | Makes the text smaller |
| `0` | | Brings the text back to its first size |

In a list, pick with the arrows or `j` and `k` and Enter, or by number. Esc closes it.

While Child Sessions show in Panes on the right, `Ctrl` (on macOS too) with `H` goes to the
conversation on the left and with `L` back to the Pane last in use. `J` and `K` go to the Pane below
and above. The prompt and the shell do not get these four then.

In a conversation, `Ctrl+C` (Ctrl on macOS too) does the first of these that applies:

1. On Linux and Windows, copies the selected text.
2. Clears what is typed in the prompt.
3. Cancels the turn of the Agent, as Esc does.
4. Closes the conversation, as `/exit` does, when pressed twice within two seconds.

In a terminal it goes to the shell.

Closing asks first only when it would stop something: an Agent at work, of the conversation or of one
that it started, or a program in a shell, also one behind the prompt or stopped. The last tab of a
Space takes the Space off the list. Closing only a conversation that `claude`, `codex` or `kiro-cli`
opened, by `/exit` or its close button, returns to its shell; closing its tab ends both.

## Agent

ahi talks to an Agent over the [Agent Client Protocol](https://agentclientprotocol.com). With nothing
configured, the menu beside the `+` of a Space offers three (on Windows the menu is the `+` itself,
and a newly added Space starts with Claude Code):

- Claude Code, through [`claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp).
  It needs Node.js 22 or later and a signed-in Claude Code.
- Codex, through [`codex-acp`](https://github.com/agentclientprotocol/codex-acp). It needs Node.js 20
  or later and a signed-in Codex.
- Kiro, through `kiro-cli acp` with its V3 engine. It needs the [Kiro CLI](https://kiro.dev/docs/getting-started/installation/)
  and `kiro-cli login`. On macOS and Linux it is also found in `~/.local/bin`.

The first start of Claude Code and of Codex downloads the adapter and takes a while.

To run other Agents, list them in `config.toml`, under `~/.ahi` on macOS and Linux and
`%APPDATA%\ahi` on Windows. The list replaces the three above, and the menu offers those. `icon` is what
the rows of an Agent's conversations show: `"claude"`, `"codex"` or `"bot"`, which it is when left out.
On Windows, with one Agent, `+` opens a conversation with it at once, and a newly added Space starts
with the
first:

```toml
[[agents]]
name = "Gemini CLI"
command = "gemini"
args = ["--experimental-acp"]
icon = "bot"
```

ahi gives each conversation an MCP server of its own, `ahi-cli mcp`, whose instructions have the Agent
explain with diagrams, charts and tables. It adds nothing to the files of your project.

Kiro gets no MCP server, as a company can turn MCP off in it. ahi instead writes the custom agent
`ahi` to `~/.kiro/agents/ahi.md`, with the same instructions, and runs each Kiro conversation with it,
also one that you began outside ahi. Kiro names an agent by the `name:` line in its file, not by the
file name. ahi does not change an `ahi.md` that it did not write, and a conversation does not start,
and says why, when there is such a file or another agent of yours or of the workspace is also named
`ahi`. `/ahi` is not among the commands, and `--role` does not apply to Kiro.

An Agent that ahi runs can also use these commands in its shell. They are not available on Windows,
so an Agent there cannot ask you Questions with `ahi-cli ask`.

- `ahi-cli ask`: asks you a question, which the conversation shows as a form, and waits for the answer.
- `ahi-cli start`: hands a task to another Agent, in a Session under its own, with the model, effort and Role
  that it chooses.
- `ahi-cli send`: says something to another Session.
- `ahi-cli wait`: waits for the Sessions it started, and says whether each one's turn failed or was
  cancelled.

A sandbox of Kiro that does not let commands use the network also keeps them from the Server of ahi.
`ahi-cli` then says so at once. The conversation and what it draws go on. Let the sandbox use the
network, or turn it off, to have Questions and Child Sessions.

A Session that an Agent started closes by itself once its turn is over, also when it failed or was
cancelled, and `/resume` opens its conversation again. It stays open while a message waits for it,
while its Claude Code or Codex has work in the background such as a shell, while a Session that it
started is open, or while a window shows it. Once none of these holds, it closes. One that you sent a
prompt to stays open until you close it; answering its question or permission request does not
count. `ahi-cli send` opens a closed one again.

When an Agent does not start or wants you to sign in, ahi says what to do. An entry can say it in the
Agent's own words, in Markdown, with `setup` and `login`, each one text or `{ en = "…", ko = "…" }`:

```toml
[[agents]]
name = "Gemini CLI"
command = "gemini"
args = ["--experimental-acp"]
setup = "Install it with `npm install -g @google/gemini-cli`, then send your message again."
login = "Run `gemini` in a terminal and sign in, then send your message again."
```

Type a prompt and press Enter to send it. Shift+Enter starts a new line. `/resume` opens a past
conversation in place of this one, and `/exit` closes it. `/clear` and `/new` both close it and
start a new one in its place, with the same Agent, directory, model and effort, and `/resume` brings
the old one back. A conversation that another one started cannot be cleared.

When the Agent asks for permission, choose on the card. To use the keys (y: allow once, a: always
allow, n: reject), click the card or press Tab in an empty prompt. A key answers only a card
that you can see, from its top when it does not fit. Otherwise it first scrolls to the card.

## Other machines

On macOS and Linux, the sidebar lists this computer, the hosts of `~/.ssh/config` and the machines
of `config.toml`, under a Machines heading that opens and closes the list. A click on a machine
attaches the window to its Server over `ssh` and closes the list, and ahi comes back to that machine
the next time it starts.

```toml
[[machine]]
host = "user@build"       # an alias of `~/.ssh/config`, or user@address
name = "build server"     # `host` if left out
ahi = "~/bin/ahi-cli"     # where `ahi-cli` is there, if it is not found by itself
```

Sign in with a key, as the window asks for no password. ahi must be installed there: it is looked
for on the `PATH` of a command that `ssh` runs, in `~/.local/bin` and in `/Applications`. The Agents
are those of the `config.toml` on that computer, and Add Space opens a Space in the home directory
there. Leaving a machine, or closing the window, leaves its Agents running. `ahi-app --connect <host>`
starts attached to a host that the list may not have.

## Install

The releases are for Macs with Apple silicon, and for Linux and Windows on x86_64.

On macOS and Linux, this installs into `/Applications` on a Mac and into `~/.local` on Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.sh | bash
```

It installs two programs: `ahi-app`, which shows the window, and `ahi-cli`, which is everything else.

- On a Mac both are in `/Applications/ahi.app/Contents/MacOS`, and the script links
  `~/.local/bin/ahi-cli` to the one there. The dmg alone makes no link.
- On Linux both are in `~/.local/bin`, and the application menu starts `ahi-app`. The script removes
  the `ahi` of 0.5.0 and older there.

To type `ahi-cli` in a terminal, have `~/.local/bin` on your `PATH`.

On Windows, run this in PowerShell. It installs for your user, without administrator rights:

```powershell
curl.exe -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.ps1 | Out-String | iex
```

Each release also has a `.dmg` for macOS and a setup program for Windows. Neither is signed by a
registered developer, so a downloaded one is warned about:

- macOS Gatekeeper blocks the first start. Allow it under System Settings, Privacy & Security, with
  Open Anyway.
- Windows SmartScreen shows "Windows protected your PC". Choose More info, then Run anyway.

## Update

When there is a newer release, an update button appears at the top right. It installs the release,
both programs together, and then restarts the app into it. Beside the button that restarts, it says
how many conversations and shells that ends. Their tabs come back, as after any restart of the
Server. To update without the button, run the install command again.

From 0.5.0 or older, the command `ahi` is now `ahi-cli`: change the permission rules and aliases that
name `ahi`, and the `ahi` path of a `[[machine]]`, and update the other machines too. On Linux and
Windows the button's restart looks for `ahi`, which is gone, so open the app yourself that one time.

## Language

The app is in English or Korean. It starts in Korean when the language of your system is Korean, and
in English otherwise. The language button at the top left switches, and the app remembers your
choice in `config.toml`:

```toml
language = "ko" # or "en"
```

The same file keeps how much of the Thoughts of an Agent you see, which you choose in the status
line:

```toml
thoughts = "line" # or "hidden" or "full"
```

And the width of the sidebar, which you change by dragging the border beside it:

```toml
sidebar_width = 240 # pixels, 180 to 480
```

And the size of the text, which you change with [the keys](#keys):

```toml
font_size = 16 # pixels, 10 to 28
```

## Build from source

Install [Rust](https://rustup.rs), which then fetches the version that
[`rust-toolchain.toml`](rust-toolchain.toml) names, and the tools to link programs: the Xcode Command
Line Tools on macOS, the Visual Studio C++ build tools on Windows. On Ubuntu, install these packages:

```sh
sudo apt install build-essential libfontconfig-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev
```

Then build the two programs, `ahi-app`, which shows the window, and `ahi-cli`, which is everything
else and which the app looks for beside itself, and start the app:

```sh
cargo build --release --locked
target/release/ahi-app
```

`cargo test --release --locked` runs the tests.
