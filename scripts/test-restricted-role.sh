#!/usr/bin/env bash
# Story 70.5 — prove on a disposable local PostgreSQL that the API, the worker
# and the scheduler run as a LOGIN NOSUPERUSER NOBYPASSRLS role when no API key
# or project belongs to the default organization.
#
#   ADMIN_DATABASE_URL=postgres://<superuser>:<password>@localhost:5432/postgres \
#     scripts/test-restricted-role.sh
#
# ADMIN_DATABASE_URL (else DATABASE_URL) must be a superuser on a local,
# disposable server: the script creates databases and roles and drops them on
# exit. Needs cargo, psql, curl and python3. Logs are kept when a check fails.
#
# The existing live-DB test suites cannot connect as the restricted role: they
# create databases, run the migrator or insert fixtures with no tenant scope.
# They run against a second disposable database with the admin login. The
# restricted role is exercised by the tests named restricted_role_* (their own
# logins of that shape) and by the real binaries below.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ADMIN_URL="${ADMIN_DATABASE_URL:-${DATABASE_URL:-}}"
[ -n "$ADMIN_URL" ] || { echo "set ADMIN_DATABASE_URL or DATABASE_URL" >&2; exit 2; }
unset DATABASE_URL PGHOST PGPORT PGUSER PGPASSWORD PGDATABASE

scheme="${ADMIN_URL%%://*}"
rest="${ADMIN_URL#*://}"
authority="${rest%%/*}"
hostport="${authority##*@}"
query=""
case "$rest" in *\?*) query="?${rest#*\?}" ;; esac
case "${hostport%:*}" in
  localhost | 127.0.0.1 | "[::1]" | "") ;;
  *) echo "refusing a non-local database server" >&2; exit 2 ;;
esac

db_url() { echo "$scheme://$authority/$1$query"; }
login_url() { echo "$scheme://$1:$2@$hostport/$3$query"; }
ADMIN_URL="$(db_url postgres)"

suffix="$$_$RANDOM"
DB="anseo_70_5_harness_$suffix"
SUITE_DB="anseo_70_5_suites_$suffix"
MIGRATOR="anseo_mig_$suffix"
RUNTIME="anseo_app_$suffix"
migrator_password="$(openssl rand -hex 16)"
runtime_password="$(openssl rand -hex 16)"

WORK="$(mktemp -d)"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
export SQLX_OFFLINE=true
pids=()

admin_psql() { psql -X -q -At -v ON_ERROR_STOP=1 "$@"; }

cleanup() {
  status=$?
  set +e
  for pid in "${pids[@]:-}"; do
    [ -n "$pid" ] && kill "$pid" 2>/dev/null && wait "$pid" 2>/dev/null
  done
  admin_psql "$ADMIN_URL" >/dev/null <<SQL
DROP DATABASE IF EXISTS $DB WITH (FORCE);
DROP DATABASE IF EXISTS $SUITE_DB WITH (FORCE);
DROP ROLE IF EXISTS $RUNTIME;
DROP ROLE IF EXISTS $MIGRATOR;
SQL
  [ $? -eq 0 ] || echo "WARNING: could not drop $DB, $SUITE_DB, $RUNTIME, $MIGRATOR" >&2
  if [ "$status" -eq 0 ]; then
    rm -rf "$WORK"
    echo "restricted role harness: PASS"
  else
    keep="$TARGET/restricted-role-failures/$suffix"
    mkdir -p "$keep" && cp -R "$WORK"/. "$keep"/
    rm -rf "$WORK"
    echo "restricted role harness: FAIL (logs in $keep)" >&2
  fi
  exit "$status"
}
trap cleanup EXIT

step() { echo; echo "== $*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
free_port() { python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
ulid_of() {
  python3 -I -c '
import sys, uuid
a = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
n = uuid.UUID(sys.argv[1]).int
print("".join(a[(n >> (5 * i)) & 31] for i in range(25, -1, -1)))' "$1"
}

# Start a binary with a clean environment: start <log name> <program> [VAR=value...]
start() {
  local log="$WORK/$1.log" program="$2"
  shift 2
  (cd "$WORK" && exec env -i HOME="$WORK" PATH="$PATH" ANSEO_DISABLE_KEYRING=1 "$@" "$program" >"$log" 2>&1) &
  started=$!
  pids+=("$started")
}
stop() { kill "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true; }

# wait_for <pid> <log name> <command...>: retry until it succeeds, 60 s at most.
wait_for() {
  local pid="$1" log="$WORK/$2.log"
  shift 2
  for _ in $(seq 1 300); do
    "$@" && return 0
    kill -0 "$pid" 2>/dev/null || { cat "$log" >&2; fail "process exited"; }
    sleep 0.2
  done
  cat "$log" >&2
  fail "timed out: $*"
}
no_errors_in() {
  if grep -E 'permission denied|row-level security|service\.db_role_bypasses_rls' "$WORK/$1.log"; then
    fail "errors in $1.log"
  fi
}

step "1. disposable databases, migrations as the migration role"
admin_psql "$ADMIN_URL" <<SQL
CREATE ROLE $MIGRATOR LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD '$migrator_password';
CREATE ROLE $RUNTIME LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE PASSWORD '$runtime_password';
CREATE DATABASE $DB OWNER $MIGRATOR;
CREATE DATABASE $SUITE_DB;
SQL
MIGRATOR_URL="$(login_url "$MIGRATOR" "$migrator_password" "$DB")"
RUNTIME_URL="$(login_url "$RUNTIME" "$runtime_password" "$DB")"
cargo build --locked -p anseo-worker
# The worker applies the embedded migrations before it reports ready.
start migrate "$TARGET/debug/anseo-worker" DATABASE_URL="$MIGRATOR_URL"
wait_for "$started" migrate grep -q worker.ready "$WORK/migrate.log"
stop "$started"
# Some live-DB suites expect a migrated database.
start migrate-suites "$TARGET/debug/anseo-worker" DATABASE_URL="$(db_url "$SUITE_DB")"
wait_for "$started" migrate-suites grep -q worker.ready "$WORK/migrate-suites.log"
stop "$started"

step "2. two organizations with a project and a key; nothing in the default one"
org_a=aaaaaaaa-0000-4000-8000-000000000001
org_b=bbbbbbbb-0000-4000-8000-000000000001
project_a=aaaaaaaa-0000-4000-8000-000000000002
project_b=bbbbbbbb-0000-4000-8000-000000000002
key_a="ogeo_$(openssl rand -hex 16)"
key_b="ogeo_$(openssl rand -hex 16)"
seed_tenant() { # org project brand key
  cat <<SQL
INSERT INTO organizations (id, slug, name) VALUES ('$1', 'h-$3', '$3');
INSERT INTO projects (id, name, organization_id, org_id) VALUES ('$2', '$3', '$1', '$1');
INSERT INTO api_keys (id, project_id, name, sha256_hash, prefix, org_id)
VALUES (gen_random_uuid(), '$2', 'harness', encode(sha256(convert_to('$4', 'UTF8')), 'hex'),
        substr('$4', 6, 8), '$1');
INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id)
VALUES (gen_random_uuid(), '$2', 'watch', 'hourly', '["p"]', '["openai"]', '$1');
INSERT INTO schedule_ticks (id, schedule_id, tick_ts, status, claimed_at, claimed_by, org_id)
SELECT gen_random_uuid(), id, now() - interval '1 hour', 'claimed', now() - interval '1 hour',
       'harness', org_id FROM schedules WHERE project_id = '$2';
SQL
}
{ seed_tenant "$org_a" "$project_a" acme "$key_a"
  seed_tenant "$org_b" "$project_b" initech "$key_b"; } | admin_psql "$(db_url "$DB")"

step "3. runbook 3.5 grants"
sed "s/__ROLE__/$RUNTIME/g" scripts/fixtures/restricted-role-provision.sql |
  admin_psql "$MIGRATOR_URL" >/dev/null

step "go-live check"
DATABASE_URL="$MIGRATOR_URL" bash scripts/check-restricted-role-readiness.sh "$RUNTIME"

step "4. live-DB suites (none may be skipped for a missing DATABASE_URL)"
suite() {
  local log="$WORK/suite-$((++suite_count)).log"
  echo "cargo test $*"
  DATABASE_URL="$(db_url "$SUITE_DB")" cargo test --locked "$@" 2>&1 | tee "$log"
  if grep -Ei 'DATABASE_URL (is )?(not set|unset|missing)|skipp.*DATABASE_URL' "$log"; then
    fail "a suite was skipped: cargo test $*"
  fi
}
suite_count=0
suite -p anseo-storage --test restricted_role_readiness --test tenant_org_scope
suite -p anseo-api
suite -p anseo-api --features workos --test workos_auth --test restricted_role_boot
suite -p anseo-api --test accuracy_rls --test accuracy_routes \
  --test legacy_upgrade --test project_header --test projects_api --test site_events \
  -- --ignored --test-threads=1
suite -p anseo-worker
suite -p anseo-worker --test credit_gate_wiring --test run_quota_characterization \
  -- --ignored --test-threads=1
suite -p anseo-scheduler --features live_db_tests -- --test-threads=1
suite -p anseo-cli --test restricted_role_serve

step "5. real anseo-api: non-loopback, production, with and without ANSEO_PROJECT_ID"
cargo build --locked -p anseo-api --features workos
status_of() { # port [key]
  if [ $# -eq 2 ]; then
    printf 'X-Anseo-API-Key: %s\n' "$2" | curl -s -o /dev/null -w '%{http_code}' -H @- "http://127.0.0.1:$1/healthz"
  else
    curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$1/healthz"
  fi
}
listening() { [ "$(status_of "$1")" != "000" ]; }
boot_api() { # log name, extra VAR=value...
  local name="$1" port
  shift
  port="$(free_port)"
  start "$name" "$TARGET/debug/anseo-api" DATABASE_URL="$RUNTIME_URL" \
    ANSEO_API_BIND="0.0.0.0:$port" ANSEO_ENV=production \
    ANSEO_AUTH_PROVIDER=workos WORKOS_CLIENT_ID=client_test \
    WORKOS_ISSUER=https://auth.example.test WORKOS_JWKS_URL=https://auth.example.test/jwks \
    RESEND_API_KEY=re_test ANSEO_MAIL_FROM=from@example.test \
    ANSEO_MAIL_REPLY_TO=reply@example.test "$@"
  wait_for "$started" "$name" listening "$port"
  [ "$(status_of "$port")" = 401 ] || fail "$name: expected 401 without a key"
  [ "$(status_of "$port" "$key_a")" = 200 ] || fail "$name: expected 200 for organization A"
  [ "$(status_of "$port" "$key_b")" = 200 ] || fail "$name: expected 200 for organization B"
  kill -0 "$started" || fail "$name: the API stopped"
  stop "$started"
  no_errors_in "$name"
  echo "$name: 401 without a key, 200 for both organizations"
}
boot_api api-with-project ANSEO_PROJECT_ID="$(ulid_of "$project_a")"
boot_api api-without-project

step "6. real anseo-worker: ready, and a poll tick without permission errors"
start worker "$TARGET/debug/anseo-worker" DATABASE_URL="$RUNTIME_URL" ANSEO_ENV=production
reaped() {
  [ "$(admin_psql "$(db_url "$DB")" -c "SELECT count(*) FROM schedule_ticks WHERE claimed_by = 'harness' AND status = 'claimed'")" = 0 ]
}
wait_for "$started" worker reaped
sleep 7
kill -0 "$started" || { cat "$WORK/worker.log" >&2; fail "the worker stopped"; }
stop "$started"
grep -q worker.ready "$WORK/worker.log" || fail "no worker.ready"
grep -q worker.reaper_swept "$WORK/worker.log" || fail "no reaper sweep"
if grep -E '_failed|_error' "$WORK/worker.log"; then fail "errors in worker.log"; fi
no_errors_in worker

step "7. drop the databases and roles"
