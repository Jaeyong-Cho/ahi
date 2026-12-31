# ahi

Human AI Interface: a desktop app that runs AI coding agents and draws each conversation with them
visually. It is in early development: for now it holds one conversation with one Agent, in the
directory it is started in.

## Agent

ahi talks to an Agent over the [Agent Client Protocol](https://agentclientprotocol.com). With nothing
configured it runs Claude Code through
[`claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp), which needs Node.js 22
or later and a signed-in Claude Code. The first start downloads it and takes a while.

To run another Agent, list it in `config.toml`, under `~/.ahi` on macOS and Linux and
`%APPDATA%\ahi` on Windows. ahi starts the first one:

```toml
[[agents]]
name = "Gemini CLI"
command = "gemini"
args = ["--experimental-acp"]
```

ahi gives each conversation an MCP server of its own, `ahi mcp`, whose instructions have the Agent
explain with diagrams, charts and tables. It adds nothing to the files of your project.

When an Agent does not start or wants you to sign in, ahi says what to do. An entry can say it in the
Agent's own words, in Markdown, with `setup` and `login`, each one text or `{ en = "…", ko = "…" }`:

```toml
[[agents]]
name = "Gemini CLI"
command = "gemini"
args = ["--experimental-acp"]
setup = "Install it with `npm install -g @google/gemini-cli`, then restart ahi."
login = "Run `gemini` in a terminal and sign in, then send your message again."
```

Type a prompt and press Enter to send it. Shift+Enter starts a new line.

When the Agent asks for permission, choose on the card. To use the keys (y: allow once, a: always
allow, n: reject), click the card or press Tab in an empty prompt. A key answers only a card
that you can see, from its top when it does not fit. Otherwise it first scrolls to the card.

## Another machine

A window can show the Sessions of the ahi on another computer, with macOS or Linux on both:

```sh
ahi --connect <host>
```

`<host>` is what you give `ssh`. Sign in with a key, as the window asks for no password. There,
`ssh <host> ahi connect` must find `ahi`: on the `PATH` of a command that `ssh` runs, which on a Mac
is not where the app is installed. The Agents are those of the `config.toml` on that computer, and a
Space is added by typing its path there. Closing the window leaves them running.

## Install

The releases are for Macs with Apple silicon, and for Linux and Windows on x86_64.

On macOS and Linux, this installs into `/Applications` on a Mac and into `~/.local` on Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.sh | bash
```

On Windows, run this in PowerShell. It installs for your user, without administrator rights:

```powershell
curl.exe -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.ps1 | Out-String | iex
```

Each release also has a `.dmg` for macOS and a setup program for Windows.

## Update

When there is a newer release, an update button appears at the top right. It installs the release,
and then restarts the app into it.

## Language

The app is in English or Korean. It starts in Korean when the language of your system is Korean, and
in English otherwise. The language button at the top left switches, and the app remembers your
choice in `config.toml`:

```toml
language = "ko" # or "en"
```

## Build from source

Install [Rust](https://rustup.rs), which then fetches the version that
[`rust-toolchain.toml`](rust-toolchain.toml) names, and the tools to link programs: the Xcode Command
Line Tools on macOS, the Visual Studio C++ build tools on Windows. On Ubuntu, install these packages:

```sh
sudo apt install build-essential libfontconfig-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev
```

Then build and start the app:

```sh
cargo build --release --locked
target/release/ahi
```

`cargo test --release --locked` runs the tests.
