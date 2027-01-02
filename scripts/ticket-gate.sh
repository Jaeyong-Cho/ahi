#!/bin/bash
# The repo's side of the branch policy in AGENTS.md. Called by .githooks/commit-msg, .githooks/post-merge and CI.
# Tickets themselves are covered by the global gate, ~/.config/ticket-gate/.
set -euo pipefail

tickets() { # tickets <filter>...: open tickets of this repo as JSON
  task rc.verbose=nothing rc.context= \
    '(project.is:ahi or project:ahi.)' status:pending "$@" export
}

primary() { # primary: whether this is the main checkout, not a linked worktree
  [[ $(git rev-parse --absolute-git-dir) == "$(git rev-parse --path-format=absolute --git-common-dir)" ]]
}

# Nothing builds in the main checkout, so its compiled dependencies, which new worktrees copy,
# only stay current if merged worktrees hand theirs over. All of them or none: some crates compile
# differently each time, so a unit works only with those that it was compiled against. And only
# from a worktree that began as a copy of what main has now, by the id that .githooks/post-checkout
# copies along, so that nothing main has is lost.
keep_units() { # keep_units <worktree>: replace main's compiled dependencies by its, if it has more
  local from=$1/target/release/build to=$PWD/target/release/build
  [[ -d $from ]] || return 0
  rm -rf "$from/ahi"
  if [[ -d $to ]]; then
    cmp -s "$from.id" "$to.id" || return 0
    [[ -n $(comm -23 <(units "$from") <(units "$to")) ]] || return 0
  fi
  mkdir -p "${to%/*}"
  rm -rf "$to"
  mv "$from" "$to"
  uuidgen >"$to.id"
}

units() { # units <directory>: the units of the dependencies in it
  (cd "$1" && find . -mindepth 2 -maxdepth 2 -type d ! -path './ahi/*' | sort)
}

WORKTREE='Work in a worktree of its own, so that tasks run in parallel without touching each other:
git worktree add .claude/worktrees/<name> -b feat/<name> develop
(or fix/, refactor/, perf/, test/, docs/, chore/, ci/). Merging into develop removes it.'

START='Look for a matching open ticket: ~/.config/ticket-gate/ticket-gate.sh list
Start it: task rc.confirmation=off <uuid> start
If there is none, create one first (see Create in ~/.config/ticket-gate/issue-tracker.md).'

case "${1:-}" in
commit-msg) # git hook: a work branch, and a commit naming a started ticket
  git rev-parse -q --verify MERGE_HEAD >/dev/null && exit 0
  branch=$(git rev-parse --abbrev-ref HEAD) # HEAD while rebasing
  if [[ ! $branch =~ ^(HEAD$|(feat|fix|refactor|perf|test|docs|chore|ci)/) ]]; then
    printf 'Commit on a work branch, not %s: git switch -c feat/<name> develop\n(or fix/, refactor/, perf/, test/, docs/, chore/, ci/), then merge it into develop.\n' "$branch" >&2
    exit 1
  fi
  if primary; then
    printf 'Commit in a worktree, not the main checkout.\n%s\n' "$WORKTREE" >&2
    exit 1
  fi
  id=$(git interpret-trailers --parse "$2" | sed -n 's/^Ticket: *//p' | head -1)
  if [[ ! $id =~ ^[0-9a-f]{8}(-[0-9a-f-]{27})?$ ]]; then
    printf 'The commit message needs a trailer naming its ticket, such as "Ticket: 1d02b8e3".\n%s\n' "$START" >&2
    exit 1
  fi
  if [[ $(tickets +ACTIVE "uuid:$id" | jq length) != 1 ]]; then
    printf 'Ticket %s is not a started ahi ticket.\n%s\n' "$id" "$START" >&2
    exit 1
  fi
  ;;

post-merge) # git hook: for work just merged into develop, hand over its compiled dependencies, remove its worktree and branch
  primary || exit 0
  [[ $(git rev-parse --abbrev-ref HEAD) == develop ]] || exit 0
  # By name: a new branch without commits of its own is an ancestor of develop too.
  merged=$(git reflog -1 --format=%gs)
  git worktree list --porcelain | awk '/^worktree /{dir=substr($0,10)} /^branch /{print dir "\t" substr($0,19)}' |
    while IFS=$'\t' read -r dir branch; do
      [[ $dir == "$PWD"/.claude/worktrees/* ]] || continue
      [[ $merged == "merge $branch: "* ]] || continue
      git merge-base --is-ancestor "$branch" develop || continue
      [[ -z $(git -C "$dir" status --porcelain) ]] || continue
      git diff --quiet "$branch" develop -- Cargo.lock && keep_units "$dir"
      git worktree remove "$dir" && git branch -d "$branch"
    done
  ;;

history) # history [<range>], for CI: every commit names a ticket
  missing=$(git log --no-merges --format='%h %s%x09%(trailers:key=Ticket,valueonly,separator=%x2C)' \
    "${2:-HEAD}" | awk -F'\t' '$2 == "" { print $1 }')
  if [[ -n $missing ]]; then
    printf 'These commits have no "Ticket: <uuid>" trailer. Reword them to name their ticket:\n%s\n' "$missing" >&2
    exit 1
  fi
  ;;

*)
  echo 'usage: ticket-gate.sh commit-msg <file> | post-merge | history [<range>]' >&2
  exit 64
  ;;
esac
