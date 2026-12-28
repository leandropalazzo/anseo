#!/usr/bin/env python3
"""End-to-end local verification on a THROWAWAY Postgres database.

Needs: a local Postgres (15+ recommended) reached as a superuser, psql, dbt-postgres
and psycopg2. Connection: ANSEO_ANALYTICS_DB_HOST/PORT/USER/PASSWORD.

    python verify_local.py          run everything, then drop the database and roles
    python verify_local.py --keep   keep them for manual inspection
"""

import argparse
import datetime
import getpass
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
from decimal import Decimal
from pathlib import Path

import psycopg2
import yaml

from lint_recipes import recipe_metadata

ROOT =Path(__file__).resolve().parent.parent
MIGRATIONS = ROOT.parent.parent / "crates" / "storage" / "migrations"
# Drop order. The deployer is the non-superuser CREATEROLE table owner under test.
DEPLOYER = "anseo_analytics_deployer"
ROLES = ("anseo_analytics_ro", "anseo_analytics_owner", DEPLOYER)
STAGING = (
    "stg_orgs", "stg_users", "stg_scans", "stg_run_credit_ledger",
    "stg_stripe_subscriptions", "stg_agensi_installs",
)
MARTS = {
    "mart_funnel_conversion": "period_start, stage_order",
    "mart_retention_cohorts": "cohort_month, period_offset_days",
    "mart_unit_economics_gm": "period_month, plan_tier, engine_tier",
}
RECIPE_PARAMS = {
    "weekly_funnel_crawl_walk_run": ["2026-08-01", "2026-12-28", "all"],
    "cohort_retention_30_60_90": ["2026-08-01", "2026-12-01"],
    "gross_margin_by_tier_and_model": ["2026-09-01", "2026-12-01", "all"],
    "stripe_mrr_waterfall": ["all"],
    "agensi_skill_to_ci_upgrade": ["2026-10-01", "2026-12-28"],
}
SQL_TYPES = {"date": "date", "string": "text", "integer": "bigint", "number": "numeric"}


class Failure(Exception):
    pass


def check(condition, message):
    if not condition:
        raise Failure(message)
    print(f"  ok: {message}")


def run(command, env, label):
    print(f"$ {label}")
    result = subprocess.run(command, env=env, capture_output=True, text=True)
    output = (result.stdout + result.stderr).rstrip()
    if output:
        print(output)
    if result.returncode != 0:
        raise Failure(f"{label} exited {result.returncode}")
    if "deprecat" in output.lower():
        raise Failure(f"{label} emitted a deprecation warning")


def connect(cfg, dbname, user=None, password=None):
    connection = psycopg2.connect(
        host=cfg["host"], port=cfg["port"], dbname=dbname,
        user=user or cfg["user"], password=password if user else cfg["password"],
    )
    connection.autocommit = True
    return connection


def query(connection, sql, args=None):
    with connection.cursor() as cursor:
        cursor.execute(sql, args)
        if cursor.description is None:
            return []
        columns = [d[0] for d in cursor.description]
        return [dict(zip(columns, row)) for row in cursor.fetchall()]


def normalise(value):
    return value.isoformat() if isinstance(value, datetime.date) else value


def run_recipe(connection, recipe, values):
    types = ", ".join(SQL_TYPES[p["type"]] for p in recipe["parameters"])
    marks = ", ".join(["%s"] * len(values))
    with connection.cursor() as cursor:
        cursor.execute("BEGIN READ ONLY")
        try:
            cursor.execute("SET LOCAL statement_timeout = '5s'")
            # PREPARE keeps $n as server-side binds; no SQL text is rewritten.
            cursor.execute(f"PREPARE governed_recipe ({types}) AS {recipe['sql']}")
            cursor.execute(f"EXECUTE governed_recipe ({marks})", values)
            columns = [d[0] for d in cursor.description]
            rows = cursor.fetchall()
            cursor.execute("DEALLOCATE governed_recipe")
        finally:
            cursor.execute("ROLLBACK")
    expected = [c["name"] for c in recipe["output_shape"]["columns"]]
    check(columns == expected, f"{recipe['recipe_id']}: {len(rows)} rows, columns match output_shape")
    lineage = {k: recipe["lineage"][k] for k in ("marts", "staging_models", "metrics")}
    return {"rows": rows, "lineage": lineage, "definitions": recipe["lineage"]["definitions"]}


def run_all_recipes(connection):
    for recipe_id, values in RECIPE_PARAMS.items():
        recipe = yaml.safe_load((ROOT / "recipes" / f"{recipe_id}.yml").read_text())
        result = run_recipe(connection, recipe, values)
        rows, lineage = result["rows"], result["lineage"]
        check(bool(rows), f"{recipe_id}: returned at least one row")
        check(bool(lineage["marts"] or lineage["staging_models"]) and bool(lineage["metrics"])
              and bool(result["definitions"]), f"{recipe_id}: returns lineage and definitions")
        if recipe_id == "stripe_mrr_waterfall":
            check(rows[-1][2:4] == (Decimal("597.00"), 3), "ending MRR is 597.00 from 3 live subscriptions")
            check(all(r[2] is None for r in rows[:-1]), "unavailable MRR movements are NULL")
        if recipe_id == "agensi_skill_to_ci_upgrade":
            check(rows[0][:3] == (None, None, None), "Agensi measures are NULL, not zero")


def verify_marts(connection, expected):
    for model in STAGING:
        count = query(connection, f"select count(*) as n from analytics_staging.{model}")[0]["n"]
        check(count == expected["staging_row_counts"][model], f"{model}: {count} rows")
    for mart, order in MARTS.items():
        columns = ", ".join(expected[mart][0])
        rows = query(connection, f"select {columns} from analytics_marts.{mart} order by {order}")
        actual = [{k: normalise(v) for k, v in row.items()} for row in rows]
        if actual != expected[mart]:
            for got, want in zip(actual, expected[mart]):
                if got != want:
                    print(f"  got  {got}\n  want {want}")
            raise Failure(f"{mart}: {len(actual)} rows differ from expected_marts.json")
        check(True, f"{mart}: {len(actual)} rows equal expected_marts.json")


def must_fail(connection, sql, codes, label):
    try:
        query(connection, sql)
    except psycopg2.Error as error:
        check(error.pgcode in codes, f"{label} denied ({error.pgcode})")
        return
    raise Failure(f"{label} unexpectedly succeeded")


def verify_role(ro, expected):
    row = query(ro, "select rolsuper, rolcreatedb, rolcreaterole, rolbypassrls, rolcanlogin "
                    "from pg_roles where rolname = current_user")[0]
    check(list(row.values()) == [False, False, False, False, True], "role attributes as specified")
    check(query(ro, "show default_transaction_read_only")[0]["default_transaction_read_only"] == "on",
          "default_transaction_read_only = on")
    check(query(ro, "show statement_timeout")[0]["statement_timeout"] == "5s", "statement_timeout = 5s")
    # Same counts as the superuser saw: cross-org reads work without BYPASSRLS.
    verify_marts(ro, expected)
    count = query(ro, "select count(*) as n from analytics_src.src_run_credit_ledger")[0]["n"]
    check(count == expected["staging_row_counts"]["stg_run_credit_ledger"],
          "source view shows all organizations' ledger rows")

    # Turning the read-only default off must not help: grants are the barrier.
    query(ro, "set default_transaction_read_only = off")
    denied = {"42501"}
    writes = {
        "INSERT mart": "insert into analytics_marts.mart_funnel_conversion (funnel_key) values ('x')",
        "UPDATE mart": "update analytics_marts.mart_funnel_conversion set org_count = 0",
        "DELETE mart": "delete from analytics_marts.mart_funnel_conversion",
        "INSERT source view": "insert into analytics_src.src_stripe_events (event_type) values ('x')",
        "UPDATE source view": "update analytics_src.src_stripe_events set event_type = 'x'",
        "DELETE source view": "delete from analytics_src.src_stripe_events",
        "SELECT operational_secret_test": "select * from public.operational_secret_test",
        "INSERT operational_secret_test": "insert into public.operational_secret_test values ('x')",
        "UPDATE operational_secret_test": "update public.operational_secret_test set marker = 'x'",
        "DELETE operational_secret_test": "delete from public.operational_secret_test",
        "SELECT operators": "select * from public.operators",
        "SELECT credit_ledger": "select * from public.credit_ledger",
        "SET ROLE to view owner": "set role anseo_analytics_owner",
    }
    for label, sql in writes.items():
        must_fail(ro, sql, denied, label)


def verify_manifest(manifest, models, connection):
    for mart in MARTS:
        columns = [r["column_name"] for r in query(
            connection, "select column_name from information_schema.columns "
                        "where table_schema = 'analytics_marts' and table_name = %s", (mart,))]
        described = models[mart]["columns"]
        missing = [c for c in columns if not described.get(c, {}).get("description", "").strip()]
        check(not missing, f"{mart}: {len(columns)} columns, undescribed: {missing or 'none'}")
        related = [n for n in manifest["nodes"].values()
                   if n["resource_type"] == "test" and (n.get("attached_node") or "").endswith("." + mart)
                   and (n.get("test_metadata") or {}).get("name") == "relationships"]
        check(bool(related), f"{mart}: has a relationships test")
    embedded = {
        entry["recipe_id"]: entry
        for model in models.values()
        for entry in model["meta"]["dbt_nova"].get("recipes", [])
    }
    for recipe_id in RECIPE_PARAMS:
        recipe = yaml.safe_load((ROOT / "recipes" / f"{recipe_id}.yml").read_text())
        check(embedded.get(recipe_id) == recipe_metadata(recipe),
              f"{recipe_id}: full discovery metadata is in manifest.json")


def hand_over_to_deployer(db):
    """Make the non-superuser deployer own the tables, schemas and relations."""
    statements = query(db, """
        select format('alter %%s %%I.%%I owner to %%I',
                      case c.relkind when 'v' then 'view' when 'm' then 'materialized view' else 'table' end,
                      n.nspname, c.relname, %s::text) as sql
        from pg_class c join pg_namespace n on n.oid = c.relnamespace
        where n.nspname in ('public', 'analytics_src', 'analytics_staging', 'analytics_marts')
          and c.relkind in ('r', 'p', 'v', 'm')
          and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'e')
        union all
        select format('alter schema %%I owner to %%I', nspname, %s::text)
        from pg_namespace where nspname in ('analytics_src', 'analytics_staging', 'analytics_marts')
    """, (DEPLOYER, DEPLOYER))
    for statement in statements:
        query(db, statement["sql"])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", default="anseo_69_4_analytics")
    parser.add_argument("--keep", action="store_true")
    args = parser.parse_args()

    cfg = {
        "host": os.environ.get("ANSEO_ANALYTICS_DB_HOST", "localhost"),
        "port": os.environ.get("ANSEO_ANALYTICS_DB_PORT", "5432"),
        "user": os.environ.get("ANSEO_ANALYTICS_DB_USER") or getpass.getuser(),
        "password": os.environ.get("ANSEO_ANALYTICS_DB_PASSWORD", ""),
    }
    # This script drops databases: refuse anything that is not local and throwaway.
    if cfg["host"] not in ("localhost", "127.0.0.1", "::1") and not cfg["host"].startswith("/"):
        print(f"refusing non-local host {cfg['host']!r}")
        return 2
    if not re.fullmatch(r"anseo_69_4_[a-z0-9_]+", args.db):
        print("refusing database name outside anseo_69_4_*")
        return 2

    dbt = os.environ.get("DBT_BIN") or shutil.which("dbt") or str(Path(sys.executable).parent / "dbt")
    psql = shutil.which("psql")
    if not psql or not Path(dbt).exists():
        print("psql and dbt are required (set DBT_BIN if dbt is not on PATH)")
        return 2

    env = dict(
        os.environ,
        PGPASSWORD=cfg["password"],
        ANSEO_ANALYTICS_DB_HOST=cfg["host"],
        ANSEO_ANALYTICS_DB_PORT=cfg["port"],
        ANSEO_ANALYTICS_DB_USER=cfg["user"],
        ANSEO_ANALYTICS_DB_NAME=args.db,
        DBT_SEND_ANONYMOUS_USAGE_STATS="false",
        DO_NOT_TRACK="1",
        PYTHONDONTWRITEBYTECODE="1",
    )
    psql_base = [psql, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-h", cfg["host"],
                 "-p", cfg["port"], "-U", cfg["user"], "-d", args.db]
    expected = json.loads((ROOT / "fixtures" / "expected_marts.json").read_text(), parse_float=Decimal)
    dbt_vars = json.dumps(expected["dbt_vars"], default=float)

    admin = connect(cfg, "postgres")
    if not query(admin, "select rolsuper from pg_roles where rolname = current_user")[0]["rolsuper"]:
        print("the local user must be a superuser (forced RLS, role creation)")
        return 2
    existing = query(admin, "select rolname from pg_roles where rolname in %s", (ROLES,))
    if existing:
        print(f"refusing to continue: roles already exist on this server: {existing}. "
              "If they are left over from --keep, drop the database, then the roles.")
        return 2

    status, roles_attempted = 1, False
    work = Path(tempfile.mkdtemp(prefix="anseo-69-4-"))
    connections = []
    try:
        print(f"== 1. reset {args.db}, apply real migrations, views and synthetic fixtures")
        query(admin, f"drop database if exists {args.db} with (force)")
        query(admin, f"create database {args.db}")
        migrations = sorted(MIGRATIONS.glob("*.sql"))
        for path in migrations:
            result = subprocess.run(psql_base + ["-1", "-f", str(path)], env=env, capture_output=True, text=True)
            if result.returncode != 0:
                raise Failure(f"migration {path.name}: {result.stderr.strip()}")
        print(f"  applied {len(migrations)} migrations")
        db = connect(cfg, args.db)
        connections.append(db)
        query(db, "create table public.operational_secret_test (marker text)")
        query(db, "insert into public.operational_secret_test values ('not for analytics')")
        run(psql_base + ["-f", str(ROOT / "sql" / "analytics_src_views.sql")], env, "psql analytics_src_views.sql")
        run(psql_base + ["-f", str(ROOT / "fixtures" / "seed_synthetic_analytics_src.sql")], env,
            "psql seed_synthetic_analytics_src.sql")

        print("== 2. dbt build, test, docs generate")
        shutil.copy(ROOT / "profiles.example.yml", work / "profiles.yml")
        target = work / "target"
        flags = ["--project-dir", str(ROOT), "--profiles-dir", str(work), "--target-path", str(target),
                 "--log-path", str(work / "logs"), "--vars", dbt_vars]
        for command in (["build"], ["test"], ["docs", "generate"]):
            run([dbt, "--no-use-colors", *command, *flags], env, "dbt " + " ".join(command))
        manifest = json.loads((target / "manifest.json").read_text())
        models = {n["name"]: n for n in manifest["nodes"].values() if n["resource_type"] == "model"}
        check(set(models) == set(STAGING) | set(MARTS), "manifest has all 6 staging models and 3 marts")
        check(all(m["meta"].get("dbt_nova") for m in models.values()), "every model carries meta.dbt_nova")
        verify_manifest(manifest, models, db)

        print("== 3. marts and staging against hand-computed expectations")
        verify_marts(db, expected)

        print("== 4. recipes with bind parameters")
        run_all_recipes(db)

        print("== 5. read-only role, applied by a non-superuser CREATEROLE table owner")
        password = os.environ.get("ANSEO_ANALYTICS_RO_PASSWORD") or secrets.token_urlsafe(24)
        deployer_password = secrets.token_urlsafe(24)
        roles_attempted = True
        query(admin, f"create role {DEPLOYER} login nosuperuser createrole password %s", (deployer_password,))
        hand_over_to_deployer(db)
        deployer = connect(cfg, args.db, user=DEPLOYER, password=deployer_password)
        connections.append(deployer)
        attributes = query(deployer, "select rolsuper, rolcreaterole, rolbypassrls from pg_roles "
                                     "where rolname = current_user")[0]
        check(list(attributes.values()) == [False, True, False], "deployer is CREATEROLE, not superuser")
        deployer_base = list(psql_base)
        deployer_base[deployer_base.index("-U") + 1] = DEPLOYER
        run(deployer_base + ["-v", f"ro_password={password}", "-v", f"dbt_role={DEPLOYER}",
                             "-f", str(ROOT / "sql" / "create_analytics_ro_role.sql")],
            dict(env, PGPASSWORD=deployer_password), "psql create_analytics_ro_role.sql (non-superuser)")
        inherited = query(deployer, "select pg_has_role('anseo_analytics_owner', 'usage') as u")[0]["u"]
        check(not inherited, "deployer keeps no privileges of the view owner")
        ro = connect(cfg, args.db, user="anseo_analytics_ro", password=password)
        connections.append(ro)
        run_all_recipes(ro)
        verify_role(ro, expected)

        print("== 6. linter and PII checks")
        scripts = ROOT / "scripts"
        run([sys.executable, str(scripts / "lint_recipes.py"), "--self-test"], env, "lint_recipes.py --self-test")
        run([sys.executable, str(scripts / "lint_recipes.py")], env, "lint_recipes.py")
        dsn = f"host={cfg['host']} port={cfg['port']} dbname={args.db} user={cfg['user']}"
        run([sys.executable, str(scripts / "check_pii.py"), "--self-test", "--dsn", dsn], env,
            "check_pii.py --self-test --dsn <local>")
        print("\nRESULT: PASS")
        status = 0
    except (Failure, psycopg2.Error) as error:
        print(f"\nRESULT: FAIL: {error}")
    finally:
        for connection in connections:
            connection.close()
        shutil.rmtree(work, ignore_errors=True)
        if args.keep:
            print(f"kept database {args.db} and any analytics roles. Remove with: "
                  f"dropdb {args.db} && " + " && ".join(f"dropuser {r}" for r in ROLES))
        else:
            query(admin, f"drop database if exists {args.db} with (force)")
            # Only roles this run could have created: none existed at the start.
            if roles_attempted:
                for role in ROLES:
                    query(admin, f"drop role if exists {role}")
            print(f"cleaned up: database {args.db} and analytics roles removed")
        admin.close()
    return status


if __name__ == "__main__":
    sys.exit(main())
