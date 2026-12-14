#!/usr/bin/env bash
# Open-core boundary guard: no private-only documentation path may be
# tracked (or staged) in the PUBLIC anseo repo. Guarded paths:
#   * docs-internal/                (any depth, case-insensitive)
#   * docs/manual/_full-overlay/    (workspace-full operator manual, private-only)
#
# docs/open-core-boundary.md: "Internal docs (docs-internal/)" are PRIVATE
# (anseo-internal overlay only) and "never appear in the public repo".
# .gitignore lists docs-internal/ but cannot stop `git add -f`, so this check
# is the enforcement point.
#
# Modes:
#   (default) | --tracked   fail if any file in the git index is under
#                           docs-internal/                  (used by CI)
#   --staged                fail if any staged add/copy/modify/rename targets
#                           docs-internal/                  (used by pre-commit)
#   --self-test             prove the check fails on a violation and passes on
#                           a clean tree, using a throwaway repo (used by CI)
#
# A match is any path with a "docs-internal" directory component at any depth,
# case-insensitive (so Docs-Internal/ cannot slip through on case-insensitive
# filesystems). Exit 0 = clean, 1 = violation, 2 = usage/environment error.

set -euo pipefail

# docs-internal/ anywhere; docs/manual/_full-overlay/ anchored at the repo root.
PATTERN='(^|/)docs-internal/|^docs/manual/_full-overlay/'

list_paths() { # <repo-dir> <mode>
  local repo="$1" mode="$2"
  case "$mode" in
    tracked) git -C "$repo" ls-files -z ;;
    staged) git -C "$repo" diff --cached --name-only -z --diff-filter=ACMR ;;
    *) echo "unknown mode: $mode" >&2; return 2 ;;
  esac
}

check_repo() { # <repo-dir> <mode>
  local repo="$1" mode="$2" hits
  # NUL-delimited from git, newline-delimited for matching on whole paths.
  hits="$(list_paths "$repo" "$mode" | tr '\0' '\n' | grep -iE "$PATTERN" || true)"
  if [ -n "$hits" ]; then
    echo "FAIL: private-only docs (docs-internal/, docs/manual/_full-overlay/) must not be tracked in the public anseo repo ($mode check):" >&2
    printf '%s\n' "$hits" | sed 's/^/  /' >&2
    echo "docs/open-core-boundary.md lists docs-internal/ as PRIVATE (anseo-internal overlay only)." >&2
    echo "Move the file(s) to the private anseo-internal repo; do not 'git add -f' them here." >&2
    echo "To unstage:  git rm -r --cached docs-internal/ docs/manual/_full-overlay/" >&2
    return 1
  fi
  echo "OK: no private-only docs paths (docs-internal/, docs/manual/_full-overlay/) ($mode)."
}

self_test() {
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  gt() { git -C "$tmp" -c user.name=guard-selftest -c user.email=guard-selftest@invalid -c commit.gpgsign=false "$@"; }
  git init -q "$tmp"
  mkdir -p "$tmp/docs"
  echo ok >"$tmp/docs/readme.md"
  gt add -A
  gt commit -q -m clean

  expect() { # <expected-rc> <label> <mode>
    local rc=0
    check_repo "$tmp" "$3" >/dev/null 2>&1 || rc=$?
    if [ "$rc" -ne "$1" ]; then
      echo "SELF-TEST FAIL: $2 (mode=$3): expected exit $1, got $rc" >&2
      exit 1
    fi
    echo "self-test ok: $2 (mode=$3) -> exit $rc"
  }

  expect 0 "clean tree" tracked
  expect 0 "clean index" staged
  for p in docs-internal/a.md Docs-Internal/b.md pkg/docs-internal/c.md \
           docs/manual/_full-overlay/README.md docs/manual/_full-overlay/x/y.md \
           docs/manual/_Full-Overlay/z.md; do
    mkdir -p "$tmp/$(dirname "$p")"
    echo x >"$tmp/$p"
    gt add -f "$p"
    expect 1 "staged $p" staged
    expect 1 "tracked $p" tracked
    gt rm -q -f --cached "$p"
    rm -f "$tmp/$p"
  done
  # Lookalikes that are NOT docs-internal/ directories must pass.
  for p in docs/docs-internal.md docs-internals/x.md my-docs-internal/x.md \
           docs/manual/_full-overlay.md docs/manual/full-overlay/x.md \
           pkg/docs/manual/_full-overlay/x.md; do
    mkdir -p "$tmp/$(dirname "$p")"
    echo x >"$tmp/$p"
    gt add -f "$p"
    expect 0 "lookalike $p" tracked
    gt rm -q -f --cached "$p"
    rm -f "$tmp/$p"
  done
  echo "self-test: all cases passed."
}

main() {
  local mode root
  case "${1:---tracked}" in
    --tracked) mode=tracked ;;
    --staged) mode=staged ;;
    --self-test) self_test; return ;;
    *) echo "usage: $0 [--tracked|--staged|--self-test]" >&2; return 2 ;;
  esac
  root="$(git rev-parse --show-toplevel 2>/dev/null)" || { echo "not inside a git work tree" >&2; return 2; }
  check_repo "$root" "$mode"
}

main "$@"
