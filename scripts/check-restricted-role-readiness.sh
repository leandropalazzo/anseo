#!/usr/bin/env bash
# Story 70.5 — run the read-only go-live check for the restricted runtime role.
#
#   scripts/check-restricted-role-readiness.sh [runtime_role]
#
# Connects with the libpq PG* variables when PGHOST is set, else DATABASE_URL.
# Prefer PG* against production, so no password appears in the process list.
set -euo pipefail

role="${1:-anseo_app}"
sql="$(cd "$(dirname "$0")" && pwd)/check-restricted-role-readiness.sql"
args=(-X -v ON_ERROR_STOP=1 -v "runtime_role=$role" -f "$sql")

if [ -z "${PGHOST:-}" ]; then
  : "${DATABASE_URL:?set DATABASE_URL or the PG* variables}"
  args+=("$DATABASE_URL")
fi

exec psql "${args[@]}"
