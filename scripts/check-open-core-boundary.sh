#!/usr/bin/env bash
# Open-core boundary guard v2 (story 57.4).
#
# Verifies that no Pro/premium crate or Pro path appears in the public anseo
# repo outside the pending-removal ledger.  Run with --check in CI; --enforce
# when the ledger is empty (story 57.15); --self-test to prove correctness.
#
# Manifests:
#   scripts/open-core/deny.txt           dep:, content:, and path glob entries
#   scripts/open-core/pending-removal.txt  exact paths or narrower globs admitted
#                                           until the named story removes them
#
# Matching rules:
#   dep:<name>     — package must not appear in cargo tree -e normal.
#   content:<d>:<r>— no tracked file under <d> may match regex <r> (ERE).
#   <glob>         — for each tracked file matching the glob, --check requires
#                    a ledger entry that covers it (exact path or narrower glob,
#                    e.g. crates/billing/** for a whole crate tree).  A ledger
#                    entry matching no tracked file is stale.
#
# Modes:
#   --check      Fail on any deny hit not in the ledger; fail on stale entries.
#   --enforce    --check plus fail when the ledger is non-empty.
#   --self-test  Run fixture-based tests: new_denied_path_fails,
#                oss_lookalikes_pass, denied_dependency_fails,
#                stale_ledger_fails, enforce_requires_empty_ledger,
#                content_leak_fails.
#
# Exit codes: 0 = clean, 1 = violation, 2 = usage/environment error.
#
# Note: pipelines ending in grep -q run in a subshell with set +o pipefail
# because grep -q exits early on match (SIGPIPE to upstream); with pipefail
# active the pipeline would appear to fail even when the match was found.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEFAULT_DENY_FILE="$SCRIPT_DIR/open-core/deny.txt"
DEFAULT_PENDING_FILE="$SCRIPT_DIR/open-core/pending-removal.txt"

# ---------------------------------------------------------------------------
# glob_to_egrep <glob>
# Converts a shell-style glob to an anchored extended-regex pattern.
# * matches any characters except /; ** matches any characters including /.
# ---------------------------------------------------------------------------
glob_to_egrep() {
  local g="$1" r="" i=0 c
  local len="${#g}"
  while [ "$i" -lt "$len" ]; do
    c="${g:$i:1}"
    if [ "${g:$i:2}" = "**" ]; then
      r="${r}.*"
      i=$((i + 2))
      continue
    fi
    case "$c" in
      '*') r="${r}[^/]*" ;;
      '.') r="${r}\\." ;;
      '[') r="${r}\\[" ;;
      ']') r="${r}\\]" ;;
      '^') r="${r}\\^" ;;
      '$') r="${r}\\$" ;;
      '+') r="${r}\\+" ;;
      '{') r="${r}\\{" ;;
      '}') r="${r}\\}" ;;
      '|') r="${r}\\|" ;;
      '(') r="${r}\\(" ;;
      ')') r="${r}\\)" ;;
      *)   r="${r}${c}" ;;
    esac
    i=$((i + 1))
  done
  printf '%s' "^${r}\$"
}

# ---------------------------------------------------------------------------
# load_entries <file>
# Prints non-comment, non-blank first-field values from a manifest file.
# ---------------------------------------------------------------------------
load_entries() {
  grep -v '^[[:space:]]*#' "$1" | grep -v '^[[:space:]]*$' | awk '{print $1}'
}

# ---------------------------------------------------------------------------
# in_pending <entry> <pending_file>
# Returns 0 if entry is in the pending-removal ledger (exact first-field match).
# Used for dep: entries.
# ---------------------------------------------------------------------------
in_pending() {
  ( set +o pipefail; load_entries "$2" | grep -qxF "$1" )
}

# ---------------------------------------------------------------------------
# repo_has_path <repo> <egrep_pattern>
# Returns 0 if any git-tracked file matches the pattern.
# ---------------------------------------------------------------------------
repo_has_path() {
  local n
  n="$(git -C "$1" ls-files -z | tr '\0' '\n' | (grep -cE "$2" || true))"
  [ "${n:-0}" -gt 0 ]
}

# ---------------------------------------------------------------------------
# tree_has_dep <tree_text> <dep_name>
# Returns 0 if dep_name appears as a package in the cargo tree output.
# ---------------------------------------------------------------------------
tree_has_dep() {
  local n
  n="$(printf '%s\n' "$1" | (grep -cE "^${2} v" || true))"
  [ "${n:-0}" -gt 0 ]
}

# ---------------------------------------------------------------------------
# file_in_ledger <path> <pending_file>
# Returns 0 if any path entry in pending_file matches <path> as a glob.
# Used to check that a file matching a deny glob is admitted by the ledger.
# ---------------------------------------------------------------------------
file_in_ledger() {
  local path="$1" pending_f="$2"
  local entry entry_pat n
  while IFS= read -r entry; do
    case "$entry" in dep:*) continue ;; esac
    entry_pat="$(glob_to_egrep "$entry")"
    n="$(printf '%s\n' "$path" | (grep -cE "$entry_pat" || true))"
    if [ "${n:-0}" -gt 0 ]; then
      return 0
    fi
  done < <(load_entries "$pending_f")
  return 1
}

# ---------------------------------------------------------------------------
# check_all <repo> <deny_file> <pending_file> <mode:check|enforce> [tree_fixture]
#
# tree_fixture: if non-empty, used as the cargo tree output instead of running
#               cargo.  Pass a single space to simulate an empty dep graph
#               without invoking cargo (useful for path-only self-tests).
# ---------------------------------------------------------------------------
check_all() {
  local repo="$1" deny_f="$2" pending_f="$3" mode="$4" tree_fixture="${5:-}"

  local fail_msgs stale_msgs dep_entries path_entries content_entries
  fail_msgs=()
  stale_msgs=()
  dep_entries=()
  path_entries=()
  content_entries=()

  # Partition deny entries into dep:, content:, and path glob buckets.
  local entry
  while IFS= read -r entry; do
    case "$entry" in
      dep:*)     dep_entries+=("$entry") ;;
      content:*) content_entries+=("$entry") ;;
      *)         path_entries+=("$entry") ;;
    esac
  done < <(load_entries "$deny_f")

  # Determine whether a dep check is needed.
  local has_pending_deps=0
  if ( set +o pipefail; grep -qE '^[[:space:]]*dep:' "$pending_f" 2>/dev/null ); then
    has_pending_deps=1
  fi
  local need_tree=0
  if [ "${#dep_entries[@]}" -gt 0 ] || [ "$has_pending_deps" -eq 1 ]; then
    need_tree=1
  fi

  local tree_out="" tree_checked=0
  if [ "$need_tree" -eq 1 ]; then
    if [ -n "$tree_fixture" ]; then
      tree_out="$tree_fixture"
      tree_checked=1
    else
      local cargo_exit=0
      tree_out="$(cargo tree -e normal --prefix none --workspace --locked 2>&1)" \
        || cargo_exit=$?
      if [ "$cargo_exit" -ne 0 ]; then
        printf 'ERROR: cargo tree failed (exit %d); cannot verify the OSS dependency graph:\n%s\n' \
          "$cargo_exit" "$tree_out" >&2
        return 1
      fi
      tree_checked=1
    fi
  fi

  # --- Dependency check ---
  if [ "${#dep_entries[@]}" -gt 0 ]; then
    local dep_entry dep_name
    for dep_entry in "${dep_entries[@]}"; do
      dep_name="${dep_entry#dep:}"
      if tree_has_dep "$tree_out" "$dep_name"; then
        if in_pending "$dep_entry" "$pending_f"; then
          : # allowed by ledger
        else
          fail_msgs+=("denied dependency '$dep_name' in cargo tree (add to pending-removal.txt with a story tag, or remove the dependency)")
        fi
      fi
    done
  fi

  # --- Path check ---
  # For each deny glob, enumerate every matching tracked file.  Each such file
  # must be admitted by a ledger entry (exact path or narrower glob); if not,
  # the check fails naming the specific file.
  if [ "${#path_entries[@]}" -gt 0 ]; then
    local glob egrep_pat matched_file
    for glob in "${path_entries[@]}"; do
      egrep_pat="$(glob_to_egrep "$glob")"
      while IFS= read -r matched_file; do
        [ -z "$matched_file" ] && continue
        if ! file_in_ledger "$matched_file" "$pending_f"; then
          fail_msgs+=("path '$matched_file' matches deny glob '$glob' but is not admitted by any ledger entry in pending-removal.txt")
        fi
      done < <(git -C "$repo" ls-files -z | tr '\0' '\n' | (grep -E "$egrep_pat" || true))
    done
  fi

  # --- Content check ---
  # content:<dir>:<egrep-pattern>: no tracked file under <dir> may match.
  # Content violations are never exempt by the ledger.
  if [ "${#content_entries[@]}" -gt 0 ]; then
    local content_entry rest cdir cpat match_line
    for content_entry in "${content_entries[@]}"; do
      rest="${content_entry#content:}"
      cdir="${rest%%:*}"
      cpat="${rest#*:}"
      if [ -z "$cdir" ] || [ -z "$cpat" ]; then
        printf 'ERROR: malformed content entry (expected content:<dir>:<pattern>): %s\n' \
          "$content_entry" >&2
        return 1
      fi
      while IFS= read -r match_line; do
        [ -z "$match_line" ] && continue
        fail_msgs+=("content deny in '$cdir': $match_line (pattern '$cpat')")
      done < <(git -C "$repo" grep -nE "$cpat" -- "$cdir" 2>/dev/null || true)
    done
  fi

  # --- Stale ledger check ---
  # A path ledger entry is stale when no tracked file matches it.
  local pending_entry pname ep
  while IFS= read -r pending_entry; do
    case "$pending_entry" in
      dep:*)
        if [ "$tree_checked" -eq 1 ]; then
          pname="${pending_entry#dep:}"
          if ! tree_has_dep "$tree_out" "$pname"; then
            stale_msgs+=("stale ledger entry: $pending_entry (not in cargo tree; remove from pending-removal.txt in the same PR as the dependency removal)")
          fi
        fi
        ;;
      *)
        ep="$(glob_to_egrep "$pending_entry")"
        if ! repo_has_path "$repo" "$ep"; then
          stale_msgs+=("stale ledger entry: $pending_entry (no matching tracked file; remove from pending-removal.txt in the same PR as the file removal)")
        fi
        ;;
    esac
  done < <(load_entries "$pending_f")

  # --- Enforce mode: fail on non-empty ledger ---
  if [ "$mode" = "enforce" ]; then
    local n_pending
    n_pending="$(load_entries "$pending_f" | wc -l | tr -d ' ')"
    if [ "${n_pending:-0}" -gt 0 ]; then
      fail_msgs+=("--enforce requires an empty pending-removal ledger; $n_pending entries remain (run after story 57.15)")
    fi
  fi

  # --- Report ---
  local exit_code=0
  if [ "${#fail_msgs[@]}" -gt 0 ] || [ "${#stale_msgs[@]}" -gt 0 ]; then
    if [ "${#fail_msgs[@]}" -gt 0 ]; then
      printf '::error::open-core boundary violation(s):\n' >&2
      local m
      for m in "${fail_msgs[@]}"; do printf '  %s\n' "$m" >&2; done
    fi
    if [ "${#stale_msgs[@]}" -gt 0 ]; then
      printf '::error::stale pending-removal ledger entry/entries (scripts/open-core/pending-removal.txt):\n' >&2
      local s
      for s in "${stale_msgs[@]}"; do printf '  %s\n' "$s" >&2; done
    fi
    exit_code=1
  fi

  if [ "$exit_code" -eq 0 ]; then
    printf 'open-core-boundary: OK\n'
    # Print counts per removal story on one line, e.g. "pending-removal: 57.13=10 57.14=9".
    local story_line
    story_line="$(grep -v '^[[:space:]]*#' "$pending_f" \
      | grep -v '^[[:space:]]*$' \
      | awk '{print $2}' | sort | uniq -c | sort -k2 \
      | awk '{p=p sep $2"="$1; sep=" "} END{if(p=="") p="(empty)"; print p}')"
    printf 'pending-removal: %s\n' "${story_line:-(empty)}"
  fi

  return "$exit_code"
}

# ---------------------------------------------------------------------------
# self_test: fixture-based proof that the guard catches violations and passes
#            OSS look-alikes.  Named cases match the Test Design table.
#            Exits non-zero on first case failure.
# ---------------------------------------------------------------------------
self_test() {
  # tmp must not be declared local — the EXIT trap references it after the
  # function scope ends.
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  local d_file p_file

  # Minimal git repo for path and content tests.
  gt() {
    git -C "$tmp" -c user.name=guard-selftest -c user.email=guard@invalid \
        -c commit.gpgsign=false "$@"
  }
  gt init -q
  printf 'init\n' > "$tmp/README.md"
  gt add README.md && gt commit -q -m init

  d_file="$tmp/deny.txt"
  p_file="$tmp/pending.txt"

  # expect <rc> <label> [mode] [tree_fixture]
  expect() {
    local exp="$1" label="$2" mode="${3:-check}" rc=0
    if [ "$#" -ge 4 ]; then
      check_all "$tmp" "$d_file" "$p_file" "$mode" "$4" >/dev/null 2>&1 || rc=$?
    else
      check_all "$tmp" "$d_file" "$p_file" "$mode" >/dev/null 2>&1 || rc=$?
    fi
    if [ "$rc" -ne "$exp" ]; then
      printf 'SELF-TEST FAIL: %s — expected exit %d, got %d\n' "$label" "$exp" "$rc" >&2
      exit 1
    fi
    printf 'self-test ok: %s -> exit %d\n' "$label" "$rc"
  }

  # -------------------------------------------------------------------
  # new_denied_path_fails
  # Story's exact example: deny glob sso*, ledger has sso.rs, fixture
  # adds sso_v2.rs — --check exits 1 naming the unadmitted file.
  # -------------------------------------------------------------------
  printf '%s\n' 'apps/api/src/routes/sso*' > "$d_file"
  printf '%s\n' 'apps/api/src/routes/sso.rs 57.14' > "$p_file"
  mkdir -p "$tmp/apps/api/src/routes"
  printf 'x\n' > "$tmp/apps/api/src/routes/sso.rs"
  printf 'x\n' > "$tmp/apps/api/src/routes/sso_v2.rs"
  gt add -A && gt commit -q -m "add sso.rs (admitted) and sso_v2.rs (unadmitted)"
  expect 1 "new_denied_path_fails"

  # sso.rs alone is admitted; removing sso_v2.rs must pass.
  gt rm -qf apps/api/src/routes/sso_v2.rs && gt commit -q -m "rm sso_v2.rs"
  expect 0 "ledger_covers_admitted_path"

  # -------------------------------------------------------------------
  # oss_lookalikes_pass
  # AC2 negative: none of the OSS files from the story match any deny glob.
  # Covered look-alikes: billing.tsx, crates/audit/src/central_log.rs,
  # apps/api/src/routes/audit.rs, migrations with "org" or "rls" in name, and
  # the public row-security tests (rls_catalog_lint.rs, rls_allowlist.toml,
  # oss_default_org.rs). Checked against the real deny.txt path globs.
  # -------------------------------------------------------------------
  gt rm -qf apps/api/src/routes/sso.rs && gt commit -q -m "rm sso.rs — start oss_lookalikes_pass"

  # Use the real deny list's path globs so the check covers what CI enforces.
  ( set +o pipefail; grep -vE '^[[:space:]]*(dep|content):' "$DEFAULT_DENY_FILE" > "$d_file" || true )
  : > "$p_file"

  mkdir -p "$tmp/apps/web/app/settings/_components"
  mkdir -p "$tmp/crates/audit/src"
  mkdir -p "$tmp/apps/api/src/routes"
  mkdir -p "$tmp/crates/storage/migrations"
  printf 'x\n' > "$tmp/apps/web/app/settings/_components/billing.tsx"
  printf 'x\n' > "$tmp/crates/audit/src/central_log.rs"
  printf 'x\n' > "$tmp/apps/api/src/routes/audit.rs"
  printf 'x\n' > "$tmp/crates/storage/migrations/20260617200000_orgs.sql"
  printf 'x\n' > "$tmp/crates/storage/migrations/20260617220000_rls_enable.sql"
  mkdir -p "$tmp/crates/storage/tests"
  printf 'x\n' > "$tmp/crates/storage/tests/rls_catalog_lint.rs"
  printf 'x\n' > "$tmp/crates/storage/tests/rls_allowlist.toml"
  printf 'x\n' > "$tmp/crates/storage/tests/oss_default_org.rs"
  gt add -A && gt commit -q -m "add oss lookalikes"
  expect 0 "oss_lookalikes_pass"

  # -------------------------------------------------------------------
  # denied_dependency_fails
  # A fixture cargo tree containing a denied package must exit 1.
  # -------------------------------------------------------------------
  printf '%s\n' 'dep:anseo-billing' > "$d_file"
  : > "$p_file"
  local tree_with_billing="anseo-billing v0.6.0 (/path/to/billing)"
  expect 1 "denied_dependency_fails" "check" "$tree_with_billing"

  # Clean dep in fixture must pass (not denied).
  local tree_clean="axum v0.7.0"
  expect 0 "clean_dependency_passes" "check" "$tree_clean"

  # Dep in fixture AND in ledger must pass (pending-removal exemption).
  printf '%s\n' 'dep:anseo-billing 57.13' > "$p_file"
  expect 0 "ledger_covers_denied_dep" "check" "$tree_with_billing"

  # -------------------------------------------------------------------
  # stale_ledger_fails
  # A pending-removal path entry for a file that no longer exists exits 1.
  # -------------------------------------------------------------------
  printf '%s\n' 'apps/api/src/routes/billing*' > "$d_file"
  printf '%s\n' 'apps/api/src/routes/billing.rs 57.14' > "$p_file"
  # billing.rs is NOT in the temp repo → stale
  expect 1 "stale_ledger_fails"

  # Dep entry in ledger but absent from tree is also stale.
  printf '%s\n' 'dep:anseo-billing' > "$d_file"
  printf '%s\n' 'dep:anseo-billing 57.13' > "$p_file"
  local tree_no_billing="axum v0.7.0"
  expect 1 "stale_ledger_dep_fails" "check" "$tree_no_billing"

  # -------------------------------------------------------------------
  # enforce_requires_empty_ledger
  # --enforce fails when the ledger has any entry.
  # -------------------------------------------------------------------
  printf '%s\n' 'apps/api/src/routes/billing*' > "$d_file"
  printf '%s\n' 'apps/api/src/routes/billing.rs 57.14' > "$p_file"
  printf 'x\n' > "$tmp/apps/api/src/routes/billing.rs"
  gt add -A && gt commit -q -m "add billing.rs (simulates pending-removal item)"

  # --check passes: billing.rs is in ledger.
  expect 0 "enforce_check_passes_with_ledger"
  # --enforce fails: ledger non-empty.
  expect 1 "enforce_requires_empty_ledger" "enforce"

  # Empty ledger + clean tree → --enforce passes.
  gt rm -qf apps/api/src/routes/billing.rs && gt commit -q -m "rm billing.rs"
  : > "$d_file"
  : > "$p_file"
  expect 0 "enforce_passes_empty_ledger" "enforce"

  # -------------------------------------------------------------------
  # content_leak_fails
  # A tracked file under packages/ containing a forbidden term exits 1.
  # -------------------------------------------------------------------
  printf '%s\n' 'content:packages/:hallucination|premium_disabled|premium_enabled' > "$d_file"
  : > "$p_file"
  mkdir -p "$tmp/packages/python/anseo"
  printf 'hallucination = True\n' > "$tmp/packages/python/anseo/client.py"
  gt add -A && gt commit -q -m "add packages with forbidden content"
  expect 1 "content_leak_fails"

  # Clean content (term removed) must pass.
  printf '# clean generated file\n' > "$tmp/packages/python/anseo/client.py"
  gt add -A && gt commit -q -m "clean content"
  expect 0 "content_clean_passes"

  printf 'self-test: all cases passed.\n'
}

# ---------------------------------------------------------------------------
# main
# ---------------------------------------------------------------------------
main() {
  local mode
  case "${1:---check}" in
    --check)     mode=check ;;
    --enforce)   mode=enforce ;;
    --self-test) self_test; return ;;
    *) printf 'usage: %s [--check|--enforce|--self-test]\n' "$0" >&2; return 2 ;;
  esac

  local root
  root="$(git rev-parse --show-toplevel 2>/dev/null)" || {
    printf 'not inside a git work tree\n' >&2; return 2
  }

  check_all "$root" "$DEFAULT_DENY_FILE" "$DEFAULT_PENDING_FILE" "$mode"
}

main "$@"
