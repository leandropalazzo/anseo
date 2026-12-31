#!/usr/bin/env bash
# Recurrence check (Story 71.1): the pre-rename CLI name and brand must not come
# back. Scans tracked file contents and tracked paths, case-insensitively.
#
# The only exceptions are the files listed one by one in
# scripts/legacy-name-allowlist.txt, each with a reason:
#
#   <tracked path>  # <reason>
#
# An entry fails the check when it has no reason, is a glob or a directory,
# names a path that is not tracked, or names a file with no hit left.
#
# Modes:
#   (default)     tracked files as they are in the work tree   (used by CI)
#   --staged      the content about to be committed            (used by pre-commit)
#   --self-test   prove the check, and the pre-commit hook's use of --staged,
#                 on planted cases in a throwaway repo
#
# Exit 0 = clean, 1 = violation, 2 = usage/environment error.

set -euo pipefail

ALLOWLIST="scripts/legacy-name-allowlist.txt"

# Written with [o] so this file does not match itself.
PATTERN='[o]geo|[o]pengeo|[o]pen-geo|[o]pen_geo|[o]_geo'

# Known false positives, removed from a line before it is judged:
#   Briogeo                         a real cosmetics brand in the test corpus
#   noGeo                           a camelCase test name
#   anseo_geo_consent_v1            the consent cookie ("anseo" + "geo")
#   "largest open GEO dataset"      product copy about GEO, the discipline
strip_known() {
  sed -E \
    -e 's/[Bb]ri[o]geo/~/g' \
    -e 's/noGeo/~/g' \
    -e 's/anseo_geo_consent_v1/~/g' \
    -e 's/largest open GEO dataset/~/g'
}

find_hits() { strip_known | LC_ALL=C grep -inE "$PATTERN" || true; }

check_repo() { # <repo-dir> <worktree|staged>
  local repo="$1" mode="$2" failed=0 path reason line hits
  cd "$repo"

  read_file() {
    if [ "$mode" = staged ]; then git show ":$1"; else cat -- "$1"; fi
  }

  local tracked allowed candidates
  tracked="$(git ls-files -z | tr '\0' '\n')"
  if [ "$mode" = worktree ]; then
    # A deletion that is not staged yet is already gone from the work tree.
    local deleted
    deleted="$(git ls-files -z --deleted | tr '\0' '\n')"
    if [ -n "$deleted" ]; then
      tracked="$(printf '%s\n' "$tracked" | grep -vxF -- "$deleted" || true)"
    fi
    candidates="$(git grep -zlIiE -e "$PATTERN" | tr '\0' '\n' || true)"
  else
    candidates="$(git grep --cached -zlIiE -e "$PATTERN" | tr '\0' '\n' || true)"
  fi

  # 1. The allowlist itself.
  allowed=""
  if ! grep -qxF -- "$ALLOWLIST" <<<"$tracked"; then
    echo "FAIL: $ALLOWLIST is not tracked" >&2
    return 1
  fi
  while IFS= read -r line; do
    case "$line" in ""|"#"*) continue ;; esac
    path="${line%%  # *}"
    reason="${line#*  # }"
    if [ "$path" = "$line" ] || [ -z "${reason// /}" ]; then
      echo "FAIL: allowlist entry without a reason: $line" >&2; failed=1; continue
    fi
    case "$path" in
      *[\*\?\[]*|*/)
        echo "FAIL: allowlist entry must be one explicit file path: $path" >&2; failed=1; continue ;;
    esac
    if ! grep -qxF -- "$path" <<<"$tracked"; then
      echo "FAIL: allowlist entry is not a tracked file: $path" >&2; failed=1; continue
    fi
    hits="$({ printf '%s\n' "$path"; read_file "$path"; } | find_hits)"
    if [ -z "$hits" ]; then
      echo "FAIL: stale allowlist entry, no pre-rename name left: $path" >&2; failed=1; continue
    fi
    allowed="$allowed$path"$'\n'
  done < <(read_file "$ALLOWLIST")

  is_allowed() { grep -qxF -- "$1" <<<"$allowed"; }

  # 2. Tracked paths.
  while IFS= read -r path; do
    if [ -n "$(printf '%s\n' "$path" | find_hits)" ] && ! is_allowed "$path"; then
      echo "FAIL: pre-rename name in path: $path" >&2; failed=1
    fi
  done < <(printf '%s\n' "$tracked" | LC_ALL=C grep -iE "$PATTERN" || true)

  # 3. Tracked contents.
  while IFS= read -r path; do
    [ -n "$path" ] || continue
    is_allowed "$path" && continue
    hits="$(read_file "$path" | find_hits)"
    if [ -n "$hits" ]; then
      printf '%s\n' "$hits" | cut -c1-200 | awk -v p="$path" '{ print "FAIL: " p ":" $0 }' >&2
      failed=1
    fi
  done <<<"$candidates"

  if [ "$failed" -ne 0 ]; then
    echo "Use the Anseo spelling. Code that must accept a pre-rename input belongs in" >&2
    echo "crates/core/src/legacy_compat.rs or apps/web/lib/legacy-compat.ts." >&2
    return 1
  fi
  echo "OK: no pre-rename names outside $ALLOWLIST ($mode)."
}

self_test() {
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  local self old upper brand
  self="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
  # Assembled so this file stays clean.
  old="o""geo"; upper="O""GEO"; brand="O""penGEO"
  git init -q "$tmp"
  mkdir -p "$tmp/scripts" "$tmp/src"
  echo "clean" >"$tmp/src/a.txt"
  echo "$old accepted here" >"$tmp/src/compat.txt"

  set_allowlist() { printf '%s\n' "# comment" "$@" >"$tmp/$ALLOWLIST"; }
  local ok_entry="src/compat.txt  # compatibility fixture"
  set_allowlist "$ok_entry"

  expect() { # <expected-rc> <label>
    local mode rc
    git -C "$tmp" add -A
    for mode in "" --staged; do
      rc=0
      # shellcheck disable=SC2086
      (cd "$tmp" && bash "$self" $mode) >"$tmp/.git/out" 2>&1 || rc=$?
      if [ "$rc" -ne "$1" ]; then
        echo "SELF-TEST FAIL: $2 (${mode:-worktree}): expected exit $1, got $rc" >&2
        cat "$tmp/.git/out" >&2
        exit 1
      fi
    done
    echo "self-test ok: $2 -> exit $1"
  }
  plant() { # <expected-rc> <label> <content>
    printf '%s\n' "$3" >"$tmp/src/planted.txt"
    expect "$1" "$2"
    rm "$tmp/src/planted.txt"
  }

  expect 0 "allowlisted compatibility file"

  plant 1 "planted content hit" "run $old init"
  plant 1 "upper-case content hit" "${upper}_CONFIG=1"
  plant 1 "brand content hit" "$brand"
  plant 1 "hyphen content hit" "o""pen-geo"
  plant 1 "underscore content hit" "o""pen_geo"
  plant 1 "split underscore content hit" "o""_geo"
  plant 0 "false positive Briogeo" "Briogeo"
  plant 0 "false positive noGeo" "noGeo"
  plant 0 "false positive anseo_geo_consent_v1" "anseo_geo_consent_v1"
  plant 0 "false positive open GEO phrase" "the largest open GEO dataset"
  plant 1 "hit next to a false positive" "Briogeo $old"

  echo x >"$tmp/src/$old.txt"
  expect 1 "planted file path hit"
  rm "$tmp/src/$old.txt"
  mkdir "$tmp/src/$upper"
  echo x >"$tmp/src/$upper/x.txt"
  expect 1 "planted upper-case directory path hit"
  rm -r "$tmp/src/$upper"

  set_allowlist
  expect 1 "compatibility file without an allowlist entry"
  set_allowlist "src/*.txt  # glob"
  expect 1 "glob allowlist entry"
  set_allowlist "$ok_entry" "src/  # directory"
  expect 1 "directory allowlist entry"
  set_allowlist "$ok_entry" "src/missing.txt  # not tracked"
  expect 1 "untracked allowlist entry"
  set_allowlist "$ok_entry" "src/a.txt  # nothing left"
  expect 1 "stale allowlist entry"
  set_allowlist "src/compat.txt"
  expect 1 "allowlist entry without a reason"

  set_allowlist "$ok_entry"
  expect 0 "clean again"

  # The two modes must judge different content when the index and the work
  # tree disagree. Nothing is re-staged here, unlike expect().
  expect_run() { # <expected-rc> <label> <command...>
    local want="$1" label="$2" rc=0
    shift 2
    (cd "$tmp" && "$@") >"$tmp/.git/out" 2>&1 || rc=$?
    if [ "$rc" -ne "$want" ]; then
      echo "SELF-TEST FAIL: $label: expected exit $want, got $rc" >&2
      cat "$tmp/.git/out" >&2
      exit 1
    fi
    echo "self-test ok: $label -> exit $want"
  }

  # The real pre-commit hook and the checks it calls, run inside the throwaway
  # repo from a subdirectory, so the hook's own arguments are what is proven.
  local hook
  hook="$(dirname "$self")/../.githooks/pre-commit"
  [ -f "$hook" ] || { echo "SELF-TEST FAIL: pre-commit hook not found at $hook" >&2; exit 1; }
  mkdir -p "$tmp/.githooks"
  cp "$hook" "$tmp/.githooks/pre-commit"
  cp "$self" "$(dirname "$self")/check-no-docs-internal.sh" "$tmp/scripts/"
  git -C "$tmp" add -A
  run_hook() { (cd src && bash ../.githooks/pre-commit); }
  expect_run 0 "pre-commit hook on a clean index" run_hook

  # (a) Staged hit, then the work-tree copy is cleaned without re-staging.
  printf '%s\n' "run $old init" >"$tmp/src/planted.txt"
  git -C "$tmp" add src/planted.txt
  echo "clean" >"$tmp/src/planted.txt"
  expect_run 1 "staged hit with a clean work-tree copy (--staged)" bash "$self" --staged
  expect_run 0 "staged hit with a clean work-tree copy (work tree, not what gets committed)" bash "$self"
  expect_run 1 "pre-commit hook blocks a staged hit with a clean work-tree copy" run_hook

  # (b) Clean staged content, then an unstaged work-tree edit adds a hit.
  git -C "$tmp" add src/planted.txt
  printf '%s\n' "run $old init" >"$tmp/src/planted.txt"
  expect_run 0 "unstaged hit over a clean staged copy (--staged)" bash "$self" --staged
  expect_run 1 "unstaged hit over a clean staged copy (work tree)" bash "$self"
  expect_run 0 "pre-commit hook allows a clean staged commit despite an unstaged hit" run_hook

  echo "self-test: all cases passed."
}

main() {
  local mode root
  case "${1:-}" in
    "") mode=worktree ;;
    --staged) mode=staged ;;
    --self-test) self_test; return ;;
    *) echo "usage: $0 [--staged|--self-test]" >&2; return 2 ;;
  esac
  root="$(git rev-parse --show-toplevel 2>/dev/null)" || { echo "not inside a git work tree" >&2; return 2; }
  check_repo "$root" "$mode"
}

main "$@"
