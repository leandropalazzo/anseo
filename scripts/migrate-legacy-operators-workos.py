#!/usr/bin/env python3
"""Plan the move of legacy email/password operators to WorkOS (Story 66.1).

Dry run only. This script makes no network or WorkOS API call and never writes
to the database: its one database access is a read-only SELECT through psql,
and it never reads the password hash itself.

  plan          (default) list operators that still have a password hash and
                the steps each one needs
  link-sql      print SQL linking workos_user_id from a results file
  null-sql      print SQL nulling legacy hashes, for verified accounts only

See docs/runbooks/workos-legacy-auth-migration.md.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import uuid
from urllib.parse import parse_qsl, unquote, urlsplit

QUERY = """
SELECT COALESCE(json_agg(t ORDER BY t.operator_id), '[]'::json) FROM (
  SELECT id AS operator_id,
         email,
         deactivated_at IS NOT NULL AS deactivated,
         to_jsonb(o) ->> 'workos_user_id' AS workos_user_id
  FROM operators o
  WHERE password_hash IS NOT NULL
) t
"""

WORKOS_USER_ID = re.compile(r"\Auser_[A-Za-z0-9]+\Z")


def psql_environment(database_url):
    """Split the URL into libpq variables so the password stays off argv."""
    url = urlsplit(database_url)
    if url.scheme not in ("postgres", "postgresql"):
        raise ValueError("DATABASE_URL must be a postgres:// URL")
    env = dict(os.environ)
    values = {
        "PGHOST": url.hostname,
        "PGPORT": str(url.port) if url.port else None,
        "PGUSER": unquote(url.username) if url.username else None,
        "PGPASSWORD": unquote(url.password) if url.password else None,
        "PGDATABASE": unquote(url.path.lstrip("/")) or None,
        "PGSSLMODE": dict(parse_qsl(url.query)).get("sslmode"),
    }
    env.update({k: v for k, v in values.items() if v})
    env["PGOPTIONS"] = "-c default_transaction_read_only=on"
    return env


def load_operators(database_url, run=subprocess.run):
    done = run(
        ["psql", "-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1", "-c", QUERY],
        env=psql_environment(database_url),
        capture_output=True,
        text=True,
    )
    if done.returncode != 0:
        raise RuntimeError(f"psql failed: {done.stderr.strip()}")
    return json.loads(done.stdout)


def build_plan(operators):
    """Decide the steps for each operator. No password data is carried over."""
    counts = {}
    for row in operators:
        email = (row.get("email") or "").strip().lower()
        if email:
            counts[email] = counts.get(email, 0) + 1

    plan = []
    for row in operators:
        email = (row.get("email") or "").strip().lower()
        entry = {"operator_id": row["operator_id"], "email": email or None}
        if row.get("deactivated"):
            entry.update(action="skip_deactivated", steps=[])
        elif "@" not in email:
            entry.update(action="manual_review", reason="no usable email", steps=[])
        elif counts[email] > 1:
            entry.update(action="manual_review", reason="email is shared", steps=[])
        elif row.get("workos_user_id"):
            entry.update(
                action="already_linked",
                steps=["confirm_password_reset_completed", "null_legacy_hash"],
            )
        else:
            entry.update(
                action="migrate",
                steps=[
                    "create_or_invite_workos_user_by_email",
                    "link_workos_user_id",
                    "send_password_reset",
                    "verify_sign_in",
                    "null_legacy_hash",
                ],
            )
        plan.append(entry)
    return plan


def checked_result(row):
    operator_id = str(uuid.UUID(str(row["operator_id"])))
    workos_user_id = str(row["workos_user_id"])
    if not WORKOS_USER_ID.match(workos_user_id):
        raise ValueError(f"operator {operator_id}: not a WorkOS user id")
    return operator_id, workos_user_id


def link_sql(results):
    statements = []
    for row in results:
        operator_id, workos_user_id = checked_result(row)
        statements.append(
            f"UPDATE operators SET workos_user_id = '{workos_user_id}', updated_at = now() "
            f"WHERE id = '{operator_id}' AND workos_user_id IS NULL;"
        )
    return wrap(statements)


def null_sql(results):
    """Only rows explicitly marked verified, and only while the link matches."""
    statements = []
    for row in results:
        if row.get("verified") is not True:
            continue
        operator_id, workos_user_id = checked_result(row)
        statements.append(
            "UPDATE operators SET password_hash = NULL, updated_at = now() "
            f"WHERE id = '{operator_id}' AND workos_user_id = '{workos_user_id}';"
        )
    return wrap(statements)


def wrap(statements):
    return "\n".join(["BEGIN;", *statements, "COMMIT;"]) if statements else ""


def read_json(path):
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "command", nargs="?", default="plan", choices=["plan", "link-sql", "null-sql"]
    )
    parser.add_argument("--input", help="operators JSON export instead of querying")
    parser.add_argument("--results", help="JSON: operator_id, workos_user_id, verified")
    args = parser.parse_args(argv)

    if args.command == "plan":
        if args.input:
            operators = read_json(args.input)
        else:
            database_url = os.environ.get("DATABASE_URL")
            if not database_url:
                parser.error("set DATABASE_URL or pass --input")
            operators = load_operators(database_url)
        plan = build_plan(operators)
        summary = {}
        for entry in plan:
            summary[entry["action"]] = summary.get(entry["action"], 0) + 1
        json.dump({"dry_run": True, "summary": summary, "operators": plan}, sys.stdout, indent=2)
        print()
        return 0

    if not args.results:
        parser.error(f"{args.command} needs --results")
    render = link_sql if args.command == "link-sql" else null_sql
    print(render(read_json(args.results)) or "-- nothing to do")
    return 0


if __name__ == "__main__":
    sys.exit(main())
