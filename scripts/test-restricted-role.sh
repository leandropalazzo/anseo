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
# The role is created, provisioned and checked with the commands of
# docs/runbooks/workos-legacy-auth-migration.md, section 1.1, as written there.
# Every API, worker and scheduler database suite then runs with the application
# connected as that role (scripts/run-restricted-role-suites.py); fixtures and
# assertions keep the admin login. A test that is skipped, or that never used
# the role, fails the run unless it is listed there with its reason.
#
# Do not run other #[sqlx::test] suites on the same server at the same time.
# sqlx names each test's database after the test, so two runs of one test drop
# each other's database ("database ... does not exist", SQLSTATE 3D000).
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
TEMPLATE_DB="anseo_70_5_template_$suffix"
MIGRATOR="anseo_mig_$suffix"
RUNTIME="anseo_app_$suffix"
migrator_password="$(openssl rand -hex 16)"
runtime_password="$(openssl rand -hex 16)"

WORK="$(mktemp -d)"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
RUNBOOK=docs/runbooks/workos-legacy-auth-migration.md
export SQLX_OFFLINE=true
pids=()

admin_psql() { psql -X -q -At -v ON_ERROR_STOP=1 "$@"; }

# Everything this run created: its own databases, the sqlx test databases in
# which its uniquely named role was given privileges, and its roles.
leftover_databases() {
  admin_psql "$ADMIN_URL" -c "
    SELECT d.datname FROM pg_database d
     WHERE d.datname IN ('$DB', '$TEMPLATE_DB') OR starts_with(d.datname, '$SUITE_DB')
        OR (starts_with(d.datname, '_sqlx_test_') AND EXISTS (
              SELECT 1 FROM pg_shdepend s JOIN pg_roles r ON r.oid = s.refobjid
               WHERE s.refclassid = 'pg_authid'::regclass AND s.dbid = d.oid
                 AND starts_with(r.rolname, '$RUNTIME')))"
}
leftover_roles() {
  admin_psql "$ADMIN_URL" -c "
    SELECT rolname FROM pg_roles WHERE rolname = '$MIGRATOR' OR starts_with(rolname, '$RUNTIME')"
}
remove_everything() {
  local name names
  names="$(leftover_databases)" || return 1
  for name in $names; do
    admin_psql "$ADMIN_URL" -c "DROP DATABASE IF EXISTS \"$name\" WITH (FORCE)" || return 1
  done
  names="$(leftover_roles)" || return 1
  for name in $names; do
    admin_psql "$ADMIN_URL" -c "DROP ROLE IF EXISTS \"$name\"" || return 1
  done
  names="$(leftover_databases && leftover_roles)" || return 1
  [ -z "$names" ]
}

cleanup() {
  status=$?
  set +e
  for pid in "${pids[@]:-}"; do
    [ -n "$pid" ] && kill "$pid" 2>/dev/null && wait "$pid" 2>/dev/null
  done
  if ! remove_everything; then
    echo "FAIL: could not remove every database and role of this run:" >&2
    { leftover_databases; leftover_roles; } >&2
    [ "$status" -ne 0 ] || status=1
  fi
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
# The commands under "<!-- restricted-role: NAME -->" in the runbook, with this
# run's role name and password.
runbook_step() {
  local commands
  commands="$(awk -v marker="<!-- restricted-role: $1 -->" '
    $0 == marker { found = 1; next }
    found && /^```/ { if (inside) exit; inside = 1; next }
    inside' "$RUNBOOK")"
  [ -n "$commands" ] || fail "no step '$1' in $RUNBOOK"
  sed -e "s/anseo_app/$RUNTIME/g" -e "s/<secret>/$runtime_password/g" <<<"$commands"
}
as_migrator() { MIGRATION_DATABASE_URL="$MIGRATOR_URL" bash -euc "$(runbook_step "$1")"; }

# Succeeds only for a login that row security really binds.
is_restricted_login() {
  local reasons
  reasons="$(admin_psql "$1" -c "
    SELECT concat_ws(', ',
      CASE WHEN r.rolsuper THEN 'is a superuser' END,
      CASE WHEN r.rolbypassrls THEN 'has BYPASSRLS' END,
      CASE WHEN EXISTS (SELECT 1 FROM pg_roles o WHERE (o.rolsuper OR o.rolbypassrls)
                          AND o.oid <> r.oid AND pg_has_role(r.oid, o.oid, 'MEMBER'))
           THEN 'is a member of a bypassing role' END,
      CASE WHEN EXISTS (SELECT 1 FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
                          AND c.relkind IN ('r', 'p') AND pg_has_role(r.oid, c.relowner, 'MEMBER'))
           THEN 'owns tables' END)
    FROM pg_roles r WHERE r.rolname = current_user")" || fail "cannot connect to check the login"
  [ -z "$reasons" ] || { echo "the login $reasons"; return 1; }
}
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
CREATE DATABASE $DB OWNER $MIGRATOR;
CREATE DATABASE $SUITE_DB;
CREATE DATABASE $TEMPLATE_DB;
SQL
MIGRATOR_URL="$(login_url "$MIGRATOR" "$migrator_password" "$DB")"
RUNTIME_URL="$(login_url "$RUNTIME" "$runtime_password" "$DB")"
cargo build --locked -p anseo-worker
# The worker applies the embedded migrations before it reports ready.
start migrate "$TARGET/debug/anseo-worker" DATABASE_URL="$MIGRATOR_URL"
wait_for "$started" migrate grep -q worker.ready "$WORK/migrate.log"
stop "$started"
# Copied for each suite that expects a migrated database.
start migrate-suites "$TARGET/debug/anseo-worker" DATABASE_URL="$(db_url "$TEMPLATE_DB")"
wait_for "$started" migrate-suites grep -q worker.ready "$WORK/migrate-suites.log"
stop "$started"

step "2. two organizations with a project and a key; nothing in the default one"
org_a=aaaaaaaa-0000-4000-8000-000000000001
org_b=bbbbbbbb-0000-4000-8000-000000000001
project_a=aaaaaaaa-0000-4000-8000-000000000002
project_b=bbbbbbbb-0000-4000-8000-000000000002
key_a="anseo_$(openssl rand -hex 16)"
key_b="anseo_$(openssl rand -hex 16)"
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

step "3. the runtime role, with the commands of the runbook"
runbook_step create | admin_psql "$ADMIN_URL"
as_migrator provision
as_migrator check
is_restricted_login "$RUNTIME_URL" || fail "$RUNTIME is not a restricted role"
# The guard itself must refuse the logins that would make this run meaningless.
if is_restricted_login "$(db_url "$DB")"; then fail "the guard accepted the admin login"; fi
if is_restricted_login "$MIGRATOR_URL"; then fail "the guard accepted the table owner"; fi

step "4. API, worker and scheduler database suites as the runtime role"
RESTRICTED_WORK="$WORK" RESTRICTED_ADMIN_URL="$ADMIN_URL" \
  RESTRICTED_SUITE_DB="$SUITE_DB" RESTRICTED_TEMPLATE_DB="$TEMPLATE_DB" \
  ANSEO_TEST_RUNTIME_ROLE="$RUNTIME" ANSEO_TEST_RUNTIME_PASSWORD="$runtime_password" \
  python3 -I scripts/run-restricted-role-suites.py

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
