#!/usr/bin/env bash
# Post-deploy smoke test (Story 57.1 AC 8).
#
# Usage: post-deploy-smoke.sh <base-url> --phase <phase-name>
#
# Required env vars (never echoed):
#   ANSEO_SMOKE_API_KEY       – project API key for /healthz
#   ANSEO_SMOKE_OPERATOR_KEY  – operator key for /v1/orgs/<org>/billing
#   ANSEO_SMOKE_ORG_ID        – org id for the billing path
#
# Optional:
#   ANSEO_SMOKE_EXPECT_BILLING_STATUS  – expected HTTP status for the billing
#                                        check (default: any non-404)
set -euo pipefail

usage() { echo "Usage: $0 <base-url> --phase <phase-name>" >&2; exit 1; }

[[ $# -lt 3 ]] && usage
BASE_URL="${1%/}"
shift
PHASE=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --phase) PHASE="$2"; shift 2 ;;
        *) usage ;;
    esac
done
[[ -z "$PHASE" ]] && usage

: "${ANSEO_SMOKE_API_KEY:?ANSEO_SMOKE_API_KEY must be set}"
: "${ANSEO_SMOKE_OPERATOR_KEY:?ANSEO_SMOKE_OPERATOR_KEY must be set}"
: "${ANSEO_SMOKE_ORG_ID:?ANSEO_SMOKE_ORG_ID must be set}"

PASS=0
FAIL=0

# HTTP status of a request; "000" when the request itself fails. Keys are
# passed to curl through a header file descriptor so they never appear in the
# process list.
http_status() {
    local key="$1"; shift
    local code
    if [[ -n "$key" ]]; then
        code=$(curl -sS -o /dev/null -w "%{http_code}" --max-time 20             -H @<(printf 'X-Anseo-API-Key: %s
' "$key") "$@" 2>/dev/null) || true
    else
        code=$(curl -sS -o /dev/null -w "%{http_code}" --max-time 20 "$@" 2>/dev/null) || true
    fi
    echo "${code:-000}"
}

check() {
    local label="$1" actual="$2" ok="$3"
    if [[ "$ok" == "1" ]]; then
        echo "PASS  $label"
        PASS=$((PASS + 1))
    else
        echo "FAIL  $label (got $actual)"
        FAIL=$((FAIL + 1))
    fi
}

echo "=== smoke $PHASE: $BASE_URL ==="

# 1. GET /healthz with the project API key — must be 200.
STATUS=$(http_status "$ANSEO_SMOKE_API_KEY" "${BASE_URL}/healthz")
check "GET /healthz with API key = 200" "$STATUS" "$([[ "$STATUS" == "200" ]] && echo 1 || echo 0)"

# 2. GET /v1/orgs/<org>/billing with the operator key — must not be 404 and
#    must equal ANSEO_SMOKE_EXPECT_BILLING_STATUS when that var is set.
BILLING_STATUS=$(http_status "$ANSEO_SMOKE_OPERATOR_KEY" "${BASE_URL}/v1/orgs/${ANSEO_SMOKE_ORG_ID}/billing")
if [[ "$BILLING_STATUS" == "404" || "$BILLING_STATUS" == "000" ]]; then
    check "GET /v1/orgs/<org>/billing operator != 404" "$BILLING_STATUS" "0"
elif [[ -n "${ANSEO_SMOKE_EXPECT_BILLING_STATUS:-}" ]] &&      [[ "$BILLING_STATUS" != "$ANSEO_SMOKE_EXPECT_BILLING_STATUS" ]]; then
    check "GET /v1/orgs/<org>/billing operator = expected $ANSEO_SMOKE_EXPECT_BILLING_STATUS"         "$BILLING_STATUS" "0"
else
    check "GET /v1/orgs/<org>/billing operator != 404" "$BILLING_STATUS" "1"
fi

# 3. POST /v1/orgs/<nil-id>/billing/stripe-webhook (unsigned) — must be 400 or 503, not 404.
WEBHOOK_STATUS=$(http_status "" -X POST     "${BASE_URL}/v1/orgs/00000000-0000-0000-0000-000000000000/billing/stripe-webhook")
if [[ "$WEBHOOK_STATUS" == "400" ]] || [[ "$WEBHOOK_STATUS" == "503" ]]; then
    check "POST stripe-webhook unsigned = 400|503 not 404" "$WEBHOOK_STATUS" "1"
else
    check "POST stripe-webhook unsigned = 400|503 not 404" "$WEBHOOK_STATUS" "0"
fi

echo "=== $PASS passed, $FAIL failed ==="
[[ "$FAIL" -eq 0 ]] || exit 1
