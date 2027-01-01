#!/usr/bin/env python3
"""PII guard for the internal analytics project (rules: docs/pii-rules.md).

    python check_pii.py                 static scan of project files
    python check_pii.py --dsn "..."     also scan live analytics relations
    python check_pii.py --self-test     prove violations are detected
"""

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIVE_SCHEMAS = ("analytics_src", "analytics_staging", "analytics_marts")

FORBIDDEN_COLUMNS = set(
    "email e_mail invited_email name full_name first_name last_name display_name "
    "login slug ip ip_address client_ip password password_hash api_key key_hash "
    "key_hint ciphertext nonce token token_hash secret idp_sub stripe_customer_id "
    "stripe_subscription_id stripe_session_id stripe_payment_intent_id payment_key "
    "event_id card_number card_last4 iban phone address user_agent raw_response "
    "request_parameters report target url matched_text ref_id session_id path "
    "referrer properties custom_domain".split()
)

# Token / suffix rules, so customer_email, org_name, session_token and the like
# are caught without listing every spelling.
FORBIDDEN_COLUMN_PATTERN = re.compile(
    r"e_?mail|passw(or)?d"
    r"|(^|_)(iban|card|phone|passport|ssn|token|secret|ciphertext)(_|$)"
    r"|_(token|api_?key|secret|ip|ip_address|address|name)$"
    r"|^(apikey|fullname|firstname|lastname|username)$"
)
# Non-PII technical names the pattern would otherwise reject. Keep this tight.
SAFE_COLUMNS = set(
    "plan_name model_name stage_name metric_name recipe_name table_name schema_name "
    "column_name event_name tier_name provider_name stage_label "
    # a timestamp, selected only as a presence boolean
    "email_verified_at".split()
)


def is_forbidden_column(name):
    name = name.lower()
    if name in SAFE_COLUMNS:
        return False
    return name in FORBIDDEN_COLUMNS or bool(FORBIDDEN_COLUMN_PATTERN.search(name))


# SQL that must name an operational column in order to build or protect the
# boundary. Exact file and identifier only; live output is still checked.
ALLOWED_IDENTIFIERS = {
    # slug: boolean is_default_org; subscription id: presence test;
    # payment_key and ref_id: filter and grouping. No values are selected.
    "sql/analytics_src_views.sql": {"slug", "stripe_subscription_id", "payment_key", "ref_id"},
    # Column grants to the non-login view owner for the same four uses.
    # "login" and "password" are CREATE ROLE keywords; the value is a psql variable.
    "sql/create_analytics_ro_role.sql": {
        "slug", "stripe_subscription_id", "payment_key", "ref_id", "login", "password",
    },
    # Synthetic operational rows must fill these (all values are synthetic).
    "fixtures/seed_synthetic_analytics_src.sql": {
        "slug", "name", "login", "stripe_subscription_id", "payment_key", "ref_id",
        "event_id", "report", "target",
    },
}

# Anseo API key prefixes (crates/core/src/api_key.rs issues the first;
# crates/core/src/legacy_compat.rs still accepts the second, so keys issued
# before the rename remain valid secrets and must stay detected). The second
# literal is why this file is on scripts/legacy-name-allowlist.txt.
ANSEO_KEY_PREFIX = "anseo_"
PRE_RENAME_KEY_PREFIX = "ogeo_"


def anseo_key_pattern(prefix):
    # The issuer appends exactly 32 base62 characters. The lower bound stays at
    # 20 so a truncated key is still reported.
    return re.compile(r"(?<![A-Za-z0-9])" + re.escape(prefix) + r"[A-Za-z0-9]{20,}")


# Third-party prefixes are split so this file does not trip secret scanners.
SECRET_PATTERNS = {
    "email address": re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}"),
    "API key": re.compile(r"\b(s" r"k|r" r"k|p" r"k)[-_](live_|test_|proj-|ant-)?[A-Za-z0-9_-]{16,}"),
    "Anseo API key": anseo_key_pattern(ANSEO_KEY_PREFIX),
    "Anseo API key (pre-rename prefix)": anseo_key_pattern(PRE_RENAME_KEY_PREFIX),
    "Google API key": re.compile(r"(?<![A-Za-z0-9])AI" r"za[0-9A-Za-z_-]{35}"),
    "xAI API key": re.compile(r"(?<![A-Za-z0-9])xa" r"i-[A-Za-z0-9_-]{20,}"),
    "Groq API key": re.compile(r"(?<![A-Za-z0-9])gs" r"k_[A-Za-z0-9]{20,}"),
    "Anthropic API key": re.compile(r"(?<![A-Za-z0-9])s" r"k-ant-[A-Za-z0-9_-]{20,}"),
    "OpenAI API key": re.compile(r"(?<![A-Za-z0-9])s" r"k-[A-Za-z0-9_-]{20,}"),
    "Perplexity API key": re.compile(r"(?<![A-Za-z0-9])pp" r"lx-[A-Za-z0-9_-]{20,}"),
    "GitHub token": re.compile(r"(?<![A-Za-z0-9])(gh" r"p_|gh" r"o_|github_" r"pat_)[A-Za-z0-9_]{20,}"),
    "Slack token": re.compile(r"(?<![A-Za-z0-9])xo" r"x[baprs]-[A-Za-z0-9-]{10,}"),
    "webhook secret":re.compile(r"\bwh" r"sec_[A-Za-z0-9]{8,}"),
    "Stripe object id": re.compile(r"\b(cus|sub|pi|cs|evt|pm)_(live_|test_)?(?=[A-Za-z]*\d)[A-Za-z0-9]{10,}"),
    "cloud or VCS token": re.compile(r"\b(AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{30,})"),
    "JWT": re.compile(r"\bey" r"J[A-Za-z0-9_-]{10,}\.ey" r"J[A-Za-z0-9_-]{10,}"),
    "password hash": re.compile(r"\$(argon2\w*|2[aby])\$"),
    "IP address": re.compile(r"(?<![\w.])(?:\d{1,3}\.){3}\d{1,3}(?![\w.])"),
}


def find_secrets(text):
    return [label for label, pattern in SECRET_PATTERNS.items() if pattern.search(text)]


def sql_identifiers(sql):
    code = re.sub(r"'(?:[^']|'')*'|--[^\n]*|/\*.*?\*/|\{#.*?#\}", " ", sql, flags=re.S)
    return {word.lower() for word in re.findall(r"[A-Za-z_]\w*", code)}


def yaml_identifiers(node):
    """Declared column/field names and identifiers inside recipe SQL."""
    found = set()
    if isinstance(node, dict):
        # Only column-like `name` entries; prose descriptions are not identifiers.
        for key, value in node.items():
            if key in ("columns", "metrics") and isinstance(value, list):
                for item in value:
                    name = item.get("name") if isinstance(item, dict) else item
                    if isinstance(name, str):
                        found.add(name.lower())
            if key == "sql" and isinstance(value, str):
                found |= sql_identifiers(value)
            else:
                found |= yaml_identifiers(value)
    elif isinstance(node, list):
        for item in node:
            found |= yaml_identifiers(item)
    return found


def json_keys(node):
    if isinstance(node, dict):
        return {k.lower() for k in node} | {k for v in node.values() for k in json_keys(v)}
    if isinstance(node, list):
        return {k for v in node for k in json_keys(v)}
    return set()


def scan_content(relative, text):
    errors = [f"{relative}: contains {label}" for label in find_secrets(text)]
    if relative.endswith(".sql"):
        identifiers = sql_identifiers(text)
    elif relative.endswith(".yml"):
        import yaml

        identifiers = yaml_identifiers(yaml.safe_load(text))
    elif relative.endswith(".json"):
        identifiers = json_keys(json.loads(text))
    else:
        identifiers = set()
    bad = {i for i in identifiers if is_forbidden_column(i)} - ALLOWED_IDENTIFIERS.get(relative, set())
    errors += [f"{relative}: forbidden column {column}" for column in sorted(bad)]
    return errors


def static_files():
    patterns = [
        "models/**/*.sql", "models/**/*.yml", "tests/*.sql", "macros/*.sql",
        "recipes/*.yml", "sql/*.sql", "fixtures/*.sql", "fixtures/*.json",
    ]
    return sorted({path for pattern in patterns for path in ROOT.glob(pattern)})


def scan_static():
    files = static_files()
    errors = []
    for path in files:
        errors += scan_content(path.relative_to(ROOT).as_posix(), path.read_text())
    return len(files), errors


def scan_rows(relation, columns, rows):
    errors = [f"{relation}: forbidden column {c}" for c in columns if is_forbidden_column(c)]
    for row in rows:
        for column, value in zip(columns, row):
            if value is not None:
                errors += [f"{relation}.{column}: value looks like {label}" for label in find_secrets(str(value))]
    return errors


def scan_live(dsn):
    import psycopg2
    from psycopg2 import sql

    errors, relations = [], []
    connection = psycopg2.connect(dsn)
    try:
        connection.set_session(readonly=True)
        with connection.cursor() as cursor:
            cursor.execute(
                "select table_schema, table_name from information_schema.tables "
                "where table_schema = any(%s) order by 1, 2",
                (list(LIVE_SCHEMAS),),
            )
            relations = cursor.fetchall()
            for schema, table in relations:
                cursor.execute(sql.SQL("select * from {}").format(sql.Identifier(schema, table)))
                columns = [d[0] for d in cursor.description]
                errors += scan_rows(f"{schema}.{table}", columns, cursor)
    finally:
        connection.close()
    # An empty schema would otherwise pass without having checked anything.
    missing = set(LIVE_SCHEMAS) - {schema for schema, _ in relations}
    errors += [f"live scan found no relations in {schema}" for schema in sorted(missing)]
    return len(relations), errors


def self_test():
    at = "@"
    cases = {
        "forbidden column in model": scan_content("models/x.sql", "select email from t"),
        "forbidden column in schema.yml": scan_content("models/x.yml", "models: [{columns: [{name: password_hash}]}]"),
        "forbidden column in recipe sql": scan_content("recipes/x.yml", "sql: select ip_address from t"),
        "forbidden key in fixture json": scan_content("fixtures/x.json", '[{"display_name": "x"}]'),
        "email string": scan_content("fixtures/x.sql", "select 'person" + at + "example.com'"),
        "API key string": scan_content("fixtures/x.sql", "select 's" + "k-" + "a1" * 12 + "'"),
        "email in output row": scan_rows("r", ["label"], [["a" + at + "b.io"]]),
        "forbidden output column": scan_rows("r", ["token"], []),
        "IP address in output row": scan_rows("r", ["label"], [["10.1.2" + ".3"]]),
    }
    for column in (
        "customer_email user_email billing_email org_name contact_name display_name full_name "
        "first_name last_name session_token provider_api_key client_secret old_password_hash "
        "source_ip_address payment_card_brand payout_iban verify_token_hash secret_ciphertext secret_enc client_secret_ref"
    ).split():
        cases[f"column {column} in model"] = scan_content("models/x.sql", f"select {column} from t")
        cases[f"column {column} in output"] = scan_rows("r", [column], [])
    body = "a1B2" * 10
    keys = {
        "Anseo": ANSEO_KEY_PREFIX + body[:32],
        "Anseo pre-rename": PRE_RENAME_KEY_PREFIX + body[:32],
        "Google": "AI" + "za" + body[:35],
        "xAI": "xa" + "i-" + body,
        "Groq": "gs" + "k_" + body,
        "Anthropic": "s" + "k-ant-" + body,
        "OpenAI": "s" + "k-" + body,
        "Perplexity": "pp" + "lx-" + body,
        "GitHub classic": "gh" + "p_" + body,
        "GitHub OAuth": "gh" + "o_" + body,
        "GitHub fine-grained": "github_" + "pat_" + body,
        "Slack": "xo" + "xb-" + body,
    }
    for provider, key in keys.items():
        cases[f"{provider} key in fixture"] = scan_content("fixtures/x.sql", f"select '{key}'")
        cases[f"{provider} key in output row"] = scan_rows("r", ["label"], [[key]])
    failures = 0
    for label, errors in cases.items():
        print(f"self-test {'ok' if errors else 'FAIL'}: detects {label}")
        failures += not errors
    safe = ", ".join(sorted(SAFE_COLUMNS))
    clean = scan_content("models/x.sql", f"select org_id, created_at, {safe} from t") + scan_rows(
        "r", ["org_id"], [["00000000-0000-4000-a000-000000000001"]]
    )
    print(f"self-test {'FAIL' if clean else 'ok'}: passes pseudonymous input")
    return 1 if failures or clean else 0


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--dsn", help="libpq DSN of a local database to scan")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    status = self_test() if args.self_test else 0
    count, errors = scan_static()
    print(f"static scan: {count} files")
    if args.dsn:
        live_count, live_errors = scan_live(args.dsn)
        print(f"live scan: {live_count} relations")
        errors += live_errors
    for error in errors:
        print(f"FAIL {error}")
    if not errors:
        print("PII check: ok")
    return 1 if errors or status else 0


if __name__ == "__main__":
    sys.exit(main())
