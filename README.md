# hai

Human AI Interface: a desktop app that runs AI coding agents and draws each conversation with them
visually. It is in early development: for now it opens an empty window.

## Language

The app is in English or Korean. It starts in Korean when the language of your system is Korean, and
in English otherwise. The language button at the top left switches, and the app remembers your
choice in `config.toml`, under `~/.hai` on macOS and Linux and `%APPDATA%\hai` on Windows:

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
target/release/hai
```

`cargo test --release --locked` runs the tests.
