#!/bin/bash
# Installs the latest ahi release, or updates it, into /Applications on a Mac and into
# ~/.local on Linux:
# curl -fsSL https://raw.githubusercontent.com/Jaeyong-Cho/ahi/release/install.sh | bash
set -euo pipefail

releases=https://github.com/Jaeyong-Cho/ahi/releases/latest/download

fail() {
  echo "$1" >&2
  exit 1
}

download() { # download <asset>: into the work directory
  work=$(mktemp -d)
  trap 'hdiutil detach -quiet "$work/mnt" 2>/dev/null || true; rm -rf "$work"' EXIT
  echo 'Downloading ahi...'
  # Gives up on a download that has stalled for a minute.
  curl -fL --progress-bar --speed-limit 1 --speed-time 60 "$releases/$1" -o "$work/$1"
}

put() { # put <mode> <file> <destination>
  mkdir -p "$(dirname "$3")"
  # Copied aside first, so that a failed copy leaves the old file.
  install -m "$1" "$2" "$3.new"
  mv -f "$3.new" "$3"
}

install_macos() {
  local asset=ahi-macos-arm64.dmg
  local app=/Applications/ahi.app
  local link=$HOME/.local/bin/ahi-cli

  [[ $(sysctl -in hw.optional.arm64 2>/dev/null) == 1 ]] || fail 'ahi needs a Mac with Apple silicon.'
  download "$asset"
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$work/mnt" "$work/$asset"
  # Copied aside first, so that a failed copy leaves the old app.
  rm -rf "$app.new"
  cp -R "$work/mnt/ahi.app" "$app.new"
  rm -rf "$app"
  mv "$app.new" "$app"
  echo "Installed $app"
  # For a terminal. A failure only warns: the app is installed, and the update button would say not.
  if mkdir -p "${link%/*}" && ln -sfn "$app/Contents/MacOS/ahi-cli" "$link"; then
    echo "Linked $link"
  else
    echo "ahi-cli was not linked to $link. It is in $app/Contents/MacOS." >&2
  fi
}

install_linux() {
  local asset=ahi-linux-x64.tar.gz
  local bin=$HOME/.local/bin
  local share=${XDG_DATA_HOME:-$HOME/.local/share}

  [[ $(uname -m) == x86_64 ]] || fail 'ahi for Linux needs an x86_64 computer.'
  download "$asset"
  tar -xzf "$work/$asset" -C "$work"
  mkdir -p "$bin"
  # Both are copied aside before either replaces anything, so that a failed copy leaves the old pair.
  install -m 755 "$work/ahi-app" "$bin/ahi-app.new"
  install -m 755 "$work/ahi-cli" "$bin/ahi-cli.new"
  mv -f "$bin/ahi-app.new" "$bin/ahi-app"
  mv -f "$bin/ahi-cli.new" "$bin/ahi-cli"
  # The program of 0.5.0 and older, which would open a window of that version.
  rm -f "$bin/ahi"
  put 644 "$work/icon.svg" "$share/icons/hicolor/scalable/apps/ahi.svg"
  # ~/.local/bin may be off the PATH of the desktop, so the entry names the binary in full.
  sed "s|^Exec=.*|Exec=\"$bin/ahi-app\"|" "$work/ahi.desktop" >"$work/entry"
  put 644 "$work/entry" "$share/applications/ahi.desktop"
  echo "Installed $bin/ahi-app and $bin/ahi-cli"
}

main() { # called on the last line, so a download that is cut off runs nothing
  case $(uname -s) in
  Darwin) install_macos ;;
  Linux) install_linux ;;
  *) fail 'This script installs on macOS and Linux only.' ;;
  esac
}

main
