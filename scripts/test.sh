#!/bin/bash
# The check before a merge into `develop`: the format and `cargo test`, unless the branch changed only
# files that neither the build nor a test reads. Arguments go to `cargo test`.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# Without renames, so that a source file moved into `docs` still counts.
changed=$(
  git diff --name-only --no-renames "$(git merge-base develop HEAD)"
  git ls-files --others --exclude-standard
)
if [[ -n $changed ]] && ! grep -qvE '^(docs|\.github|\.githooks)/|^[^/]+\.md$|^\.gitignore$' <<<"$changed"; then
  echo 'Nothing that the build or a test reads has changed: no tests to run.'
  exit 0
fi
cargo fmt --check
# ahi alone is built unoptimised and incrementally, so that an edit rebuilds its tests in seconds.
# The release build and CI stay optimised, and the dependencies are used as they are.
exec cargo test --release --locked \
  --config profile.release.incremental=true \
  --config profile.release.package.ahi.opt-level=0 "$@"
