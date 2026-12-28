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

# Prefixes are split so this file does not trip secret scanners.
SECRET_PATTERNS = {
    "email address": re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}"),
    "API key": re.compile(r"\b(s" r"k|r" r"k|p" r"k)[-_](live_|test_|proj-|ant-)?[A-Za-z0-9_-]{16,}"),
    "webhook secret": re.compile(r"\bwh" r"sec_[A-Za-z0-9]{8,}"),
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
    bad = identifiers & FORBIDDEN_COLUMNS - ALLOWED_IDENTIFIERS.get(relative, set())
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
    errors = [f"{relation}: forbidden column {c}" for c in columns if c.lower() in FORBIDDEN_COLUMNS]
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
    failures = 0
    for label, errors in cases.items():
        print(f"self-test {'ok' if errors else 'FAIL'}: detects {label}")
        failures += not errors
    clean = scan_content("models/x.sql", "select org_id, created_at from t") + scan_rows(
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
