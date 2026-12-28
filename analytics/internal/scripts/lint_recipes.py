#!/usr/bin/env python3
"""Static lint for the governed internal recipes. Needs PyYAML (ships with dbt).

    python lint_recipes.py              lint recipes/*.yml
    python lint_recipes.py --self-test  prove the SQL rules reject bad input
"""

import re
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent

EXPECTED_IDS = {
    "weekly_funnel_crawl_walk_run",
    "cohort_retention_30_60_90",
    "gross_margin_by_tier_and_model",
    "stripe_mrr_waterfall",
    "agensi_skill_to_ci_upgrade",
}
REQUIRED_KEYS = (
    "recipe_id version title description topics synonyms source_availability "
    "parameters sql output_shape lineage"
).split()
PARAM_TYPES = {"date", "string", "integer", "number"}
AVAILABILITY = {"available", "current_state_only", "not_yet_available"}
# Sources that do not exist; a recipe reading them must say so.
UNAVAILABLE_MODELS = {"stg_agensi_installs"}

FORBIDDEN_WORDS = (
    "insert update delete merge upsert drop alter create truncate grant revoke "
    "copy call do execute prepare deallocate vacuum analyze lock set reset "
    "listen notify refresh reindex cluster comment into begin commit rollback"
).split()
FORBIDDEN_FUNCTIONS = re.compile(
    r"\b(pg_\w+|set_config|nextval|setval|currval|lastval|random|setseed|"
    r"gen_random_uuid|clock_timestamp|timeofday|txid_current|dblink\w*|lo_\w+|"
    r"query_to_xml\w*|resolve_org_by_stripe_customer)\s*\("
)
INTERPOLATION = re.compile(r"\{\{|\{%|\{\w*\}|\$\{|%s|%\(|(?<![:\w]):[A-Za-z_'\"]")


def strip_literals_and_comments(sql):
    """Blank out string literals and comments so keyword checks ignore them."""
    return re.sub(
        r"'(?:[^']|'')*'|--[^\n]*|/\*.*?\*/",
        lambda m: "''" if m.group(0).startswith("'") else " ",
        sql,
        flags=re.S,
    )


def lint_sql(sql, param_count):
    errors = []
    # Interpolation is checked on the raw text: it is just as bad inside quotes.
    if INTERPOLATION.search(sql):
        errors.append("string interpolation / non-positional placeholder")
    if "$$" in sql or re.search(r"\$[A-Za-z_]", sql):
        errors.append("dollar quoting")
    code = strip_literals_and_comments(sql).lower().strip()
    if "'" in code.replace("''", ""):
        errors.append("unterminated string literal")
    if ";" in code:
        errors.append("multiple statements (';' is not allowed)")
    if not re.match(r"(select|with)\b", code):
        errors.append("statement must start with SELECT or WITH")
    for word in FORBIDDEN_WORDS:
        if re.search(rf"\b{word}\b", code):
            errors.append(f"forbidden keyword: {word}")
    if re.search(r"\bfor\s+(update|share|no\s+key|key\s+share)\b", code):
        errors.append("row locking clause")
    match = FORBIDDEN_FUNCTIONS.search(code)
    if match:
        errors.append(f"volatile or side-effecting function: {match.group(1)}")
    binds = {int(n) for n in re.findall(r"\$(\d+)", code)}
    if binds != set(range(1, param_count + 1)):
        errors.append(f"bind parameters {sorted(binds)} do not match {param_count} declared")
    return errors


def relations(sql):
    code = strip_literals_and_comments(sql).lower()
    return set(re.findall(r"\b(?:from|join)\s+([a-z_][\w.]*)", code))


def cte_names(sql):
    code = strip_literals_and_comments(sql).lower()
    return set(re.findall(r"(?:\bwith|,)\s*([a-z_]\w*)\s*(?:\([^()]*\))?\s+as\s*\(", code))


def model_meta():
    meta = {}
    for path in ROOT.glob("models/**/schema.yml"):
        for model in yaml.safe_load(path.read_text())["models"]:
            meta[model["name"]] = model.get("meta", {}).get("dbt_nova", {})
    return meta


def lint_recipe(path, meta):
    recipe = yaml.safe_load(path.read_text())
    errors = [f"missing key: {k}" for k in REQUIRED_KEYS if not recipe.get(k)]
    if errors:
        return errors
    if recipe["recipe_id"] != path.stem:
        errors.append("recipe_id does not match file name")
    if not isinstance(recipe["version"], int) or recipe["version"] < 1:
        errors.append("version must be a positive integer")

    params = recipe["parameters"]
    if [p.get("position") for p in params] != list(range(1, len(params) + 1)):
        errors.append("parameter positions must be 1..n in order")
    for param in params:
        name = param.get("name", "?")
        if param.get("type") not in PARAM_TYPES:
            errors.append(f"{name}: unknown type")
        if "default" not in param and "default_offset_days" not in param:
            errors.append(f"{name}: no default")
        if param.get("type") == "string":
            if not param.get("allowlist"):
                errors.append(f"{name}: string parameter needs an allowlist")
            elif param.get("default") not in param["allowlist"]:
                errors.append(f"{name}: default is not in the allowlist")
        if param.get("type") in ("integer", "number") and not {"minimum", "maximum"} <= set(param):
            errors.append(f"{name}: numeric parameter needs minimum and maximum")
    dates = [p["name"] for p in params if p.get("type") == "date"]
    if dates:
        span = recipe.get("date_range") or {}
        if not span.get("max_span_days") or {span.get("start"), span.get("end")} != set(dates):
            errors.append("date parameters need date_range with max_span_days")

    errors += lint_sql(recipe["sql"], len(params))

    used = relations(recipe["sql"]) - cte_names(recipe["sql"])
    lineage = recipe["lineage"]
    for key in ("marts", "staging_models", "metrics", "definitions"):
        if key not in lineage:
            errors.append(f"lineage.{key} missing")
    declared = {s.get("source"): s for s in recipe["source_availability"]}
    for source in declared.values():
        if source.get("status") not in AVAILABILITY or not source.get("reason"):
            errors.append(f"bad source_availability entry: {source.get('source')}")
    for relation in sorted(used):
        schema, _, model = relation.partition(".")
        if schema not in ("analytics_marts", "analytics_staging") or model not in meta:
            errors.append(f"relation not governed: {relation}")
            continue
        if model not in lineage.get("marts", []) + lineage.get("staging_models", []):
            errors.append(f"{model} read but not in lineage")
        if recipe["recipe_id"] not in meta[model].get("recipes", []):
            errors.append(f"{model} meta.dbt_nova.recipes does not list this recipe")
    for model in lineage.get("staging_models", []):
        if model not in meta:
            errors.append(f"unknown staging model in lineage: {model}")
        if model in UNAVAILABLE_MODELS and declared.get(model, {}).get("status") != "not_yet_available":
            errors.append(f"{model} is unavailable but not disclosed")

    columns = [c.get("name") for c in recipe["output_shape"].get("columns", [])]
    if not columns or not all(columns):
        errors.append("output_shape.columns missing")
    return errors


def lint_all():
    meta = model_meta()
    paths = sorted((ROOT / "recipes").glob("*.yml"))
    failed = False
    found = {p.stem for p in paths}
    if found != EXPECTED_IDS:
        print(f"FAIL recipe set differs: {sorted(found ^ EXPECTED_IDS)}")
        failed = True
    for path in paths:
        errors = lint_recipe(path, meta)
        print(f"{'FAIL' if errors else 'ok  '} {path.name}")
        for error in errors:
            print(f"       - {error}")
        failed = failed or bool(errors)
    return 1 if failed else 0


def self_test():
    good = [
        ("SELECT a FROM t WHERE b = $1", 1),
        ("WITH x AS (SELECT 1) SELECT * FROM x WHERE $1 = 'drop; delete'", 1),
    ]
    bad = {
        "injection tautology via interpolation": ("SELECT * FROM t WHERE a = '{value}'", 0),
        "jinja interpolation": ("SELECT * FROM {{ table }}", 0),
        "percent interpolation": ("SELECT * FROM t WHERE a = %s", 0),
        "shell interpolation": ("SELECT * FROM t WHERE a = ${a}", 0),
        "psql variable": ("SELECT * FROM t WHERE a = :a", 0),
        "stacked injection": ("SELECT * FROM t WHERE a = ''; DROP TABLE t; --'", 0),
        "multi statement": ("SELECT 1; SELECT 2", 0),
        "dml": ("DELETE FROM t", 0),
        "dml inside cte": ("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", 0),
        "ddl": ("CREATE TABLE x (a int)", 0),
        "select into": ("SELECT * INTO x FROM t", 0),
        "row lock": ("SELECT * FROM t FOR UPDATE", 0),
        "volatile function": ("SELECT pg_sleep(10)", 0),
        "sequence function": ("SELECT nextval('s')", 0),
        "config change": ("SELECT set_config('app.org', 'x', false)", 0),
        "undeclared bind": ("SELECT $1, $2", 1),
    }
    failures = 0
    for sql, count in good:
        errors = lint_sql(sql, count)
        print(f"self-test {'FAIL' if errors else 'ok'}: accepts {sql!r}")
        failures += bool(errors)
    for label, (sql, count) in bad.items():
        errors = lint_sql(sql, count)
        print(f"self-test {'ok' if errors else 'FAIL'}: rejects {label}")
        failures += not errors
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(self_test() if "--self-test" in sys.argv[1:] else lint_all())
