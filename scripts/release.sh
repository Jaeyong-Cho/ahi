#!/bin/bash
# Releases the version in Cargo.toml, from `develop` on a Mac with Apple silicon. The dmg is built
# here into a draft release, which CI completes with the other assets and publishes.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

if [[ $(uname -s) != Darwin || $(uname -m) != arm64 ]]; then
  echo 'A release needs a Mac with Apple silicon.' >&2
  exit 1
fi
if [[ $(git branch --show-current) != develop || -n $(git status --porcelain) ]]; then
  echo 'Release from a clean checkout of `develop`.' >&2
  exit 1
fi

git push origin develop
version=$(scripts/release-check.sh)
sha=$(git rev-parse HEAD)

cargo test --release --locked
cargo build --release --locked
target=${CARGO_TARGET_DIR:-target}
scripts/bundle-macos.sh "$target"
dmg=$target/ahi-macos-arm64.dmg

# A draft is left over from a release that did not get published.
if gh release view "v$version" >/dev/null 2>&1; then
  gh release upload "v$version" "$dmg" --clobber
  gh release edit "v$version" --target "$sha"
else
  gh release create "v$version" "$dmg" --draft --target "$sha" --title "v$version" --generate-notes
fi
git push origin "$sha:refs/heads/release"
echo "CI now builds for Linux and Windows and publishes v$version."
