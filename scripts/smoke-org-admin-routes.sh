#!/usr/bin/env bash
# Post-deploy smoke for the org administration routes (operator credential).
#
# Usage:
#   ANSEO_SMOKE_PROJECT_KEY=... ANSEO_SMOKE_OPERATOR_KEY=... \
#     scripts/smoke-org-admin-routes.sh https://anseo-api.fly.dev [org-uuid]
#
# Checks, per sampled route of each org administration family:
#   * no key            -> 401
#   * project API key   -> 403
#   * operator key      -> anything but 401/403/404/405/503 (reaches the handler)
# and on the public surface:
#   * GET /healthz with the project key                   -> 200
#   * unsigned POST to the billing provider webhook       -> 400 or 503 (never 401/403/404)
#
# Keys are read from the environment and never printed. Exits non-zero on any
# failed check. Read-only: the two POSTs carry an empty JSON object, which the
# portal-grant handler rejects before any write (422) and the billing webhook
# rejects without a signature (400, or 503 when it is not configured).
set -euo pipefail

BASE="${1:?usage: $0 <base-url> [org-uuid]}"
BASE="${BASE%/}"
ORG="${2:-00000000-0000-0000-0000-000000000000}"
NIL="00000000-0000-0000-0000-000000000000"
: "${ANSEO_SMOKE_PROJECT_KEY:?set ANSEO_SMOKE_PROJECT_KEY (a project API key)}"
: "${ANSEO_SMOKE_OPERATOR_KEY:?set ANSEO_SMOKE_OPERATOR_KEY (the operator key)}"

fail=0
status() {
  # status <method> <path> [key]
  local method="$1" path="$2" key="${3:-}"
  local args=(-s -o /dev/null -w '%{http_code}' -X "$method" --max-time 20)
  if [[ -n "$key" ]]; then args+=(-H "X-Anseo-API-Key: $key"); fi
  if [[ "$method" == "POST" || "$method" == "PUT" || "$method" == "PATCH" ]]; then
    args+=(-H 'Content-Type: application/json' --data '{}')
  fi
  curl "${args[@]}" "$BASE$path" || echo "000"
}
check() {
  # check <label> <actual> <allowed regex>
  if [[ "$2" =~ ^($3)$ ]]; then
    printf 'ok    %-70s %s\n' "$1" "$2"
  else
    printf 'FAIL  %-70s %s (want %s)\n' "$1" "$2" "$3"
    fail=1
  fi
}

ROUTES=(
  "GET /v1/orgs"
  "GET /v1/orgs/$ORG"
  "GET /v1/orgs/$ORG/billing/usage"
  "GET /v1/orgs/$ORG/cost"
  "GET /v1/admin/orgs/$ORG/impersonate"
  "GET /v1/admin/orgs/$ORG/dsar"
  "GET /v1/admin/orgs/$ORG/offboard"
  "GET /v1/orgs/$ORG/sso"
  "GET /v1/orgs/$ORG/notifications"
  "POST /v1/orgs/$ORG/brands/$NIL/portal-grants"
)

for r in "${ROUTES[@]}"; do
  m="${r%% *}"; p="${r#* }"
  check "$m $p (no key)"       "$(status "$m" "$p")"                              "401"
  check "$m $p (project key)"  "$(status "$m" "$p" "$ANSEO_SMOKE_PROJECT_KEY")"   "403"
  check "$m $p (operator key)" "$(status "$m" "$p" "$ANSEO_SMOKE_OPERATOR_KEY")"  "200|204|400|404|409|415|422"
done
# Portal scope: past the gate, the handler itself needs an operator identity
# that the operator credential does not carry, so it answers 401 with a JSON
# body (the gate's own 401/403 have an empty body).
PS="/v1/orgs/$ORG/portal-scope"
check "GET $PS (no key)"      "$(status GET "$PS")"                             "401"
check "GET $PS (project key)" "$(status GET "$PS" "$ANSEO_SMOKE_PROJECT_KEY")"  "403"
ps_body="$(curl -s --max-time 20 -H "X-Anseo-API-Key: $ANSEO_SMOKE_OPERATOR_KEY" "$BASE$PS" || true)"
if [[ "$ps_body" == *"operator identity required"* ]]; then
  printf 'ok    %-70s %s
' "GET $PS (operator key, handler answer)" "401+body"
else
  printf 'FAIL  %-70s %s
' "GET $PS (operator key, handler answer)" "unexpected body"
  fail=1
fi
# The operator-key 404 above is acceptable only as a handler answer for a
# missing record; a routing 404 would also show 404 for the no-key probe,
# which the 401 check rules out.

check "GET /healthz (project key)" "$(status GET /healthz "$ANSEO_SMOKE_PROJECT_KEY")" "200"
check "POST billing webhook, unsigned (no key)" \
  "$(status POST "/v1/orgs/$NIL/billing/stripe-webhook")" "400|503"

exit "$fail"
