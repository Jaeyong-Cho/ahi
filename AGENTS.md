## Layout

- `src/lib.rs` holds what does not depend on GPUI. `tests/` tests it.
- `src/main.rs` and the modules it declares are the UI, the program `ahi-app`. `src/bin/ahi-cli.rs`
  is the program `ahi-cli`, which links no GPUI and opens no window (ADR 0009).
- `src/block.rs` turns a Reply into Blocks, `src/block/diagram.rs` a mermaid diagram into a Scene,
  `src/block/mockup.rs` the JSON of a Mockup into its nodes, and `src/block/layers.rs` that of
  Layers, whose syntax it also holds. `src/diagram_view.rs` only paints Scenes,
  `src/mockup_view.rs` only draws those nodes, and `src/layers_view.rs` the Layers.
- `src/terminal.rs` runs the shell of a Terminal and emulates it, for the Server alone. The window
  holds what `src/screen.rs` says it shows and the selection, `src/terminal_view.rs` paints that,
  and `src/keys.rs` turns its keys, mouse, pastes and input method composition into bytes.
- `src/prompt.rs` holds what a prompt is, its text and images, and the limits of those images.
  `src/queue.rs` holds the Queued Prompts of a Session and which of them the next turn takes.
- Only `src/connection.rs` speaks ACP. The UI draws what `Conversation` and `Queue` hold.
- `src/font_size.rs` holds how big the text is, which the window keeps in its theme alone.
- `src/panes.rs` says what the main column shows and which part of it has the focus, which the
  window only draws.
- `src/server.rs` alone owns the Connections and the Store, as `ahi-cli server`. The window is its
  client (`src/client.rs`) and holds a copy of the `Registry`: it changes a Session only by a
  `Request` of `src/protocol.rs`, over the socket of `src/socket.rs`.
- `src/cli.rs` holds the table of the commands, which dispatch, help and usage come from; `main.rs`
  reads only the arguments of the window. `cli::program()` alone says where `ahi-cli` is: beside
  the running program. `ahi-cli start` and the others that an Agent runs in its
  shell ask the Server over its socket; the Agent's `AHI_SESSION` names its Session.
- `src/shim.rs` is `claude`, `codex` and `kiro-cli` as typed in a Terminal: the programs of those
  names that the Server writes for its shells, and which arguments open a Session. On Windows they
  are `ahi-cli` under those names, and an Agent runs through `ahi-cli job`, which ends what it
  started.
- `src/mcp.rs` is the MCP server that an Agent runs, as `ahi-cli mcp`. Its instructions name the
  Blocks that ahi draws and the commands of `src/cli.rs`: keep them in step with those. Codex does
  not read them there, so `src/connection.rs` also sends them as its system prompt.
- `src/kiro.rs` is what is Kiro's alone: the custom agent that it runs in place of that MCP server,
  whose system prompt has the same instructions (ADR 0011).
- `src/store.rs` keeps Spaces and Sessions in the directory of ahi. An `Item` of a new kind is
  stored as soon as it derives serde.
- `examples/fake_agent.rs` is an Agent that plays a scenario file, for `tests/conversation.rs` and
  for checking the screen. `cargo test` builds it, `cargo test --test conversation` alone does not.
- The words to use are in [GLOSSARY.md](GLOSSARY.md), the decisions in [docs/adr](docs/adr).
- Every text the user reads goes through `tr(english, korean)` of `src/language.rs`.
- GPUI is pinned: `gpui-kit =1.1.0`, with `gpui-base`, `gpui-component`, `gpui-component-macros`
  and `gpui-kit-assets` held at 1.1.0 by `Cargo.lock`. A plain `cargo update` moves them to a later
  version. Build and test with `--locked`.

## Checking the screen

The feature `driver` lets a script click, type and take screenshots in the real window, in the
background:

```sh
cargo build --release --locked --features driver
HOME=<scratch dir> GPUI_KIT_DRIVER=stdin target/release/ahi-app <<'END'
resize 900 600
wait 500
click "label:한국어로 전환"
screenshot <dir>/screen.png
quit
END
```

- The window starts a Server that outlives it, and that a later build would attach to. End it with
  `HOME=<scratch dir> target/release/ahi-cli server stop`.
- Each command prints a line of JSON. `find role:button` lists what can be clicked, by the labels of
  the current language. All commands are in the documentation of `gpui_kit::driver`.
- To give the window an Agent without calling a real one, build with `--bins --example fake_agent`
  and list `target/release/examples/fake_agent` in `<scratch dir>/.ahi/config.toml`, with the
  scenario file as its argument.
- `HOME` keeps the run away from your own `~/.ahi`, and `APPDATA` on Windows. On macOS, the arguments
  `-AppleLanguages '(ko-KR)'` set the system language.
- Never publish a build with this feature: any program of the user could control it. CI builds
  without it.

## From design to implementation

| Rule | Enforced by |
| --- | --- |
| Once the design and its documents are complete, invoke `to-issues` as the next step after `grill-with-docs`. | `to-issues` drafts the spec and tickets and waits for approval to publish them. |
| After `to-issues` publishes the approved spec and tickets, summarize the agreed scope and ask “May I start implementation now?” in a separate round. | The agent waits for explicit approval via `ahi-cli ask` in ahi or a separate user reply elsewhere. Leave implementation, tests and delegation of implementation on hold until then. |

The original feature request, answers to design questions and approval to publish the spec
and tickets do not authorize implementation. If the user revises the design, summarize the revision and ask again.

## Branches and releases

`develop` is the default branch, where work is integrated. Run `git config core.hooksPath .githooks`
once in a clone to turn the hooks on. Tickets follow the global ticket gate.

| Rule | Enforced by |
| --- | --- |
| Work in a worktree of your own: `git worktree add .claude/worktrees/<name> -b feat/<name> develop` (or `fix/`, `refactor/`, `perf/`, `test/`, `docs/`, `chore/`, `ci/`). The main checkout stays on `develop` and only merges. | `.githooks/commit-msg` refuses commits there and on other branches. |
| Every commit names its started ticket in a `Ticket: <uuid>` trailer. | `.githooks/commit-msg`. CI runs `scripts/ticket-gate.sh history`. |
| Build in the worktree's own `target`, with `--release`. It starts with the compiled dependencies of the main checkout. Never share a target directory between checkouts: they get the binary of each other. | `.githooks/post-checkout` copies them. |
| Merge the work branch into `develop` from the main checkout, after `scripts/test.sh` passes in its worktree. Do not run `cargo test` for the merge yourself. While developing, run only the related tests, `scripts/test.sh --test <file> [name]`, and the whole suite once before the merge. | `scripts/test.sh` skips the build and the tests when the branch changed only files that they do not read, such as documents. |
| Its worktree and branch go once merged. | `.githooks/post-merge` removes those of the branch just merged, when clean. It leaves every other worktree. If the branch's `Cargo.lock` is develop's and the worktree compiled dependencies that the main checkout lacks, its whole set first replaces the one there. |

### Release

Raise the version in `Cargo.toml`, merge that into `develop`, then run `scripts/release.sh` in the main
checkout on a Mac with Apple silicon. It tests, builds the dmg into a draft release and pushes
`release`. CI builds the Linux and Windows assets and publishes `v<version>`. The update button runs
the install script of that tag.
