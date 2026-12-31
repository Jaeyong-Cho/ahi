## Layout

- `src/lib.rs` holds what does not depend on GPUI. `tests/` tests it.
- `src/main.rs` and the modules it declares are the UI.
- The words to use are in [GLOSSARY.md](GLOSSARY.md), the decisions in [docs/adr](docs/adr).
- Every text the user reads goes through `tr(english, korean)` of `src/language.rs`.
- GPUI is pinned: `gpui-kit =1.1.0`, with `gpui-base`, `gpui-component`, `gpui-component-macros`
  and `gpui-kit-assets` held at 1.1.0 by `Cargo.lock`. A plain `cargo update` moves them to a later
  version. Build and test with `--locked`.

## Release

Raise the version in `Cargo.toml` on `develop`, then `git push origin develop:release`. CI builds the
assets and publishes them as `v<version>`. The update button runs the install script of that tag.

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
- On macOS and Linux `HOME` keeps the run away from your own `~/.hai`. On macOS, the arguments
  `-AppleLanguages '(ko-KR)'` set the system language.
- Never publish a build with this feature: any program of the user could control it. CI builds
  without it.
