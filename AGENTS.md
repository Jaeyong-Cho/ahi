## Layout

- `src/lib.rs` holds what does not depend on GPUI. `tests/` tests it.
- `src/main.rs` and the modules it declares are the UI.
- Only `src/connection.rs` speaks ACP. The UI draws what `Conversation` holds.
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
HOME=<scratch dir> GPUI_KIT_DRIVER=stdin target/release/hai <<'END'
resize 900 600
wait 500
click "label:한국어로 전환"
screenshot <dir>/screen.png
quit
END
```

- Each command prints a line of JSON. `find role:button` lists what can be clicked, by the labels of
  the current language. All commands are in the documentation of `gpui_kit::driver`.
- To give the window an Agent without calling a real one, build with `--bin hai --example fake_agent`
  and list `target/release/examples/fake_agent` in `<scratch dir>/.hai/config.toml`, with the
  scenario file as its argument.
- On macOS and Linux `HOME` keeps the run away from your own `~/.hai`. On macOS, the arguments
  `-AppleLanguages '(ko-KR)'` set the system language.
- Never publish a build with this feature: any program of the user could control it. CI builds
  without it.
