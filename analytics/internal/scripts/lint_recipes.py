#!/usr/bin/env python3
"""Static lint for the governed internal recipes. Needs PyYAML and sqlglot (both ship with dbt).

    python lint_recipes.py              lint recipes/*.yml
    python lint_recipes.py --self-test  prove the SQL rules reject bad input
"""

import re
import sys
from pathlib import Path

import yaml

try:
    import sqlglot
    from sqlglot import exp as sqlglot_exp
except ImportError as exc:
    raise SystemExit(
        "ERROR: sqlglot is required for Postgres AST recipe linting "
        "(install with: pip install sqlglot, or run inside the dbt venv)."
    ) from exc

# Tight read-only function allowlist enforced on the Postgres AST.
ALLOWED_AST_FUNCTIONS = set(
    "abs and avg bool_and bool_or case cast ceil ceiling coalesce count "
    "date_part date_trunc extract floor greatest if least lower max min "
    "not nullif or round sum to_char upper".split()
)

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
).split() + ["tablesample", "lateral", "recursive"]
FORBIDDEN_FUNCTIONS = re.compile(
    r"\b(pg_\w+|set_config|nextval|setval|currval|lastval|random|setseed|"
    r"gen_random_uuid|clock_timestamp|timeofday|txid_current|dblink\w*|lo_\w+|"
    r"query_to_xml\w*|table_to_xml\w*|ts_stat|resolve_org_by_stripe_customer)\s*\("
)
INTERPOLATION = re.compile(r"\{\{|\{%|\{\w*\}|\$\{|%s|%\(|(?<![:\w]):[A-Za-z_'\"]")


def strip_literals_and_comments(sql):
    """Blank out string literals and comments; quoted identifiers are kept."""

    def blank(match):
        text = match.group(0)
        if text.startswith("'"):
            return "''"
        return text if text.startswith('"') else " "

    return re.sub(r"""'(?:[^']|'')*'|"(?:[^"]|"")*"|--[^\n\r]*|/\*.*?\*/""", blank, sql, flags=re.S)


def lint_sql(sql, param_count):
    errors = []
    # Interpolation is checked on the raw text: it is just as bad inside quotes.
    if INTERPOLATION.search(sql):
        errors.append("string interpolation / non-positional placeholder")
    if "\\" in sql or re.search(r"\bu&", sql, flags=re.I):
        errors.append("backslash or unicode-escaped identifier")
    if "\r" in sql:
        errors.append("carriage return is not allowed in recipe SQL")
    if re.search(r"\$(?![0-9])", sql):
        errors.append("dollar quoting or non-positional $")
    if "/*" in sql or "*/" in sql:
        errors.append("block comments are not allowed in recipe SQL")
    if '"' in sql:
        errors.append("quoted identifiers are not allowed in recipe SQL")
    code = strip_literals_and_comments(sql).lower().strip()
    if any(ord(c) > 127 for c in code):
        errors.append("non-ASCII characters are not allowed in recipe SQL")
    if has_comma_join(sql):
        errors.append("comma joins are not allowed in recipe SQL")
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
    errors += _ast_lint_errors(sql)
    return errors


def _ast_lint_errors(sql):
    """Parse SQL with sqlglot's Postgres grammar and enforce read-only AST invariants."""
    errors = []
    try:
        statements = [s for s in sqlglot.parse(sql, read="postgres") if s is not None]
    except Exception as exc:
        return [f"SQL failed Postgres AST parse: {exc}"]
    if len(statements) != 1:
        return [f"expected exactly 1 SQL statement, parsed {len(statements)}"]
    root = statements[0]
    allowed_roots = (sqlglot_exp.Select, sqlglot_exp.Union, sqlglot_exp.Intersect, sqlglot_exp.Except)
    if not isinstance(root, allowed_roots):
        errors.append(f"root statement must be SELECT/set-op, got {type(root).__name__}")
    forbidden_nodes = (
        sqlglot_exp.Insert, sqlglot_exp.Update, sqlglot_exp.Delete, sqlglot_exp.Create,
        sqlglot_exp.Drop, sqlglot_exp.Alter, sqlglot_exp.Merge, sqlglot_exp.Command,
        sqlglot_exp.Copy, sqlglot_exp.Grant, sqlglot_exp.Set, sqlglot_exp.Transaction,
        sqlglot_exp.Lock, sqlglot_exp.Into, sqlglot_exp.TableSample, sqlglot_exp.Lateral,
    )
    for node in root.walk():
        if isinstance(node, forbidden_nodes):
            errors.append(f"forbidden AST node: {type(node).__name__}")
        elif isinstance(node, sqlglot_exp.Anonymous):
            fn = node.name.lower()
            if fn not in ALLOWED_AST_FUNCTIONS:
                errors.append(f"disallowed SQL function: {fn}")
        elif isinstance(node, sqlglot_exp.Func):
            fn = (node.sql_name() or "").lower()
            if fn and fn not in ALLOWED_AST_FUNCTIONS:
                errors.append(f"disallowed SQL function: {fn}")
    return errors


def _ast_external_relations(sql):
    """Extract all non-CTE table relations using sqlglot's Postgres AST (sequential CTE scope)."""
    try:
        statements = [s for s in sqlglot.parse(sql, read="postgres") if s is not None]
    except Exception:
        return set()
    if len(statements) != 1:
        return set()
    root = statements[0]
    defined = set()
    used = set()

    def tbl_name(tbl):
        parts = [p.lower() for p in (tbl.catalog, tbl.db, tbl.name) if p]
        return ".".join(parts)

    with_clause = root.args.get("with_")
    cte_nodes = list(with_clause.expressions) if with_clause else []
    cte_ids = set()
    for cte in cte_nodes:
        cte_ids.add(id(cte))
        body = cte.this
        if body is not None:
            for tbl in body.find_all(sqlglot_exp.Table):
                name = tbl_name(tbl)
                if name and name not in defined:
                    used.add(name)
        alias = cte.alias_or_name.lower()
        if alias:
            defined.add(alias)
    for tbl in root.find_all(sqlglot_exp.Table):
        # Skip tables inside CTE definitions (already checked against their sequential scope)
        anc = tbl.parent
        inside_cte = False
        while anc is not None:
            if id(anc) in cte_ids:
                inside_cte = True
                break
            anc = anc.parent
        if inside_cte:
            continue
        name = tbl_name(tbl)
        if name and name not in defined:
            used.add(name)
    return used


def tokens(sql):
    """Words and punctuation; identifiers are unquoted, unquoted ones lowercased."""
    found = []
    for text in re.findall(r"""''|"(?:[^"]|"")*"|[^\W\d][\w$]*|\S""", strip_literals_and_comments(sql)):
        if text.startswith('"'):
            found.append(("name", text[1:-1].replace('""', '"')))
        elif re.match(r"[^\W\d]", text):
            found.append(("word", text.lower()))
        else:
            found.append(("punct", text))
    return found


# Words that can follow a relation and therefore are not its alias.
CLAUSE_WORDS = set(
    "where group order limit offset having window union intersect except on using join "
    "inner left right full cross natural fetch for tablesample".split()
)


def relations(sql):
    """Every relation named after FROM, JOIN or TABLE, including comma lists."""
    stream = tokens(sql) + [("punct", "")] * 3
    end = len(stream) - 3
    found = set()

    def closing(i):
        """Index just after the parenthesis group that opens at i."""
        depth = 0
        while i < end:
            depth += {("punct", "("): 1, ("punct", ")"): -1}.get(stream[i], 0)
            if depth == 0:
                break
            i += 1
        return i + 1

    def item(i):
        """Read one FROM item; return the index after it."""
        while stream[i] in (("word", "only"), ("word", "lateral")):
            i += 1
        if stream[i] == ("punct", "("):
            # Subqueries are reached by the outer scan; a bare (relation) is read here.
            if stream[i + 1][1] not in ("select", "with", "values"):
                item(i + 1)
            return closing(i)
        if stream[i][0] == "punct":
            return i
        parts = [stream[i][1]]
        i += 1
        while stream[i] == ("punct", "."):
            parts.append(stream[i + 1][1])
            i += 2
        found.add(".".join(parts))
        return closing(i) if stream[i] == ("punct", "(") else i

    for index, token in enumerate(stream[:end]):
        if token not in (("word", "from"), ("word", "join"), ("word", "table")):
            continue
        if (
            index >= 2
            and stream[index - 1] == ("word", "distinct")
            and (
                stream[index - 2] == ("word", "is")
                or (index >= 3 and stream[index - 2] == ("word", "not") and stream[index - 3] == ("word", "is"))
            )
        ):
            continue
        i = item(index + 1)
        while True:
            if stream[i] == ("word", "as"):
                i += 1
            if stream[i][0] == "name" or (stream[i][0] == "word" and stream[i][1] not in CLAUSE_WORDS):
                i += 1
            if stream[i] == ("punct", "("):
                i = closing(i)
            if stream[i] != ("punct", ","):
                break
            i = item(i + 1)
    return found


FROM_END_WORDS = set(
    "where group order limit offset having window union intersect except fetch for".split()
)


def has_comma_join(sql):
    """True if any FROM clause contains a top-level comma (implicit cross join)."""
    stream = tokens(sql)
    n = len(stream)
    for idx, tok in enumerate(stream):
        if tok != ("word", "from"):
            continue
        if (
            idx >= 2
            and stream[idx - 1] == ("word", "distinct")
            and (
                stream[idx - 2] == ("word", "is")
                or (idx >= 3 and stream[idx - 2] == ("word", "not") and stream[idx - 3] == ("word", "is"))
            )
        ):
            continue
        depth = 0
        j = idx + 1
        while j < n:
            t_kind, t_val = stream[j]
            if t_kind == "punct" and t_val == "(":
                depth += 1
            elif t_kind == "punct" and t_val == ")":
                if depth == 0:
                    break
                depth -= 1
            elif depth == 0:
                if t_kind == "punct" and t_val == ",":
                    return True
                if t_kind == "word" and t_val in FROM_END_WORDS:
                    prev = stream[j - 1] if j > 0 else ("punct", "")
                    if prev not in (("punct", "."), ("word", "as")):
                        break
            j += 1
    return False


def _relations_in_tokens(stream):
    """Relations named after FROM, JOIN or TABLE inside a token slice."""
    s = list(stream) + [("punct", "")] * 3
    end = len(s) - 3
    found = set()

    def closing(i):
        depth = 0
        while i < end:
            depth += {("punct", "("): 1, ("punct", ")"): -1}.get(s[i], 0)
            if depth == 0:
                break
            i += 1
        return i + 1

    def item(i):
        while s[i] in (("word", "only"), ("word", "lateral")):
            i += 1
        if s[i] == ("punct", "("):
            if s[i + 1][1] not in ("select", "with", "values"):
                item(i + 1)
            return closing(i)
        if s[i][0] == "punct":
            return i
        parts = [s[i][1]]
        i += 1
        while s[i] == ("punct", "."):
            parts.append(s[i + 1][1])
            i += 2
        found.add(".".join(parts))
        return closing(i) if s[i] == ("punct", "(") else i

    for index, token in enumerate(s[:end]):
        if token not in (("word", "from"), ("word", "join"), ("word", "table")):
            continue
        if (
            index >= 2
            and s[index - 1] == ("word", "distinct")
            and (
                s[index - 2] == ("word", "is")
                or (index >= 3 and s[index - 2] == ("word", "not") and s[index - 3] == ("word", "is"))
            )
        ):
            continue
        i = item(index + 1)
        while True:
            if s[i] == ("word", "as"):
                i += 1
            if s[i][0] == "name" or (s[i][0] == "word" and s[i][1] not in CLAUSE_WORDS):
                i += 1
            if s[i] == ("punct", "("):
                i = closing(i)
            if s[i] != ("punct", ","):
                break
            i = item(i + 1)
    return found


def external_relations(sql):
    """All non-CTE relations read by SQL; each CTE body sees only prior CTEs."""
    stream = tokens(sql)
    n = len(stream)
    defined = set()
    used = set()
    i = 0
    if i < n and stream[i] == ("word", "with"):
        i += 1
        if i < n and stream[i] == ("word", "recursive"):
            i += 1
        while i < n:
            if stream[i][0] not in ("word", "name"):
                break
            cte_name = stream[i][1]
            i += 1
            if i < n and stream[i] == ("punct", "("):
                depth = 0
                while i < n:
                    depth += {("punct", "("): 1, ("punct", ")"): -1}.get(stream[i], 0)
                    i += 1
                    if depth == 0:
                        break
            if i < n and stream[i] == ("word", "as"):
                i += 1
            while i < n and stream[i] in (("word", "not"), ("word", "materialized")):
                i += 1
            if i >= n or stream[i] != ("punct", "("):
                break
            body_start = i + 1
            depth = 0
            while i < n:
                depth += {("punct", "("): 1, ("punct", ")"): -1}.get(stream[i], 0)
                i += 1
                if depth == 0:
                    break
            body_end = i - 1
            # A CTE body may reference only previously defined CTEs, never itself.
            used |= _relations_in_tokens(stream[body_start:body_end]) - defined
            defined.add(cte_name)
            if i < n and stream[i] == ("punct", ","):
                i += 1
                continue
            break
    used |= _relations_in_tokens(stream[i:]) - defined
    used |= _ast_external_relations(sql)
    return used


def ungoverned(sql, meta):
    """Relations read by the SQL that are not governed staging or mart models."""
    bad = []
    for relation in sorted(external_relations(sql)):
        schema, _, model = relation.partition(".")
        if schema not in ("analytics_marts", "analytics_staging") or model not in meta:
            bad.append(relation)
    return bad


def recipe_metadata(recipe):
    """The discovery entry each model's meta.dbt_nova.recipes must carry."""
    keys = "recipe_id version title description topics synonyms parameters output_shape lineage"
    entry = {key: recipe.get(key) for key in keys.split()}
    entry["description"] = str(entry["description"]).strip()
    entry["source_file"] = f"recipes/{recipe['recipe_id']}.yml"
    return entry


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

    used = external_relations(recipe["sql"])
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
        entries = {e["recipe_id"]: e for e in meta[model].get("recipes", [])}
        if entries.get(recipe["recipe_id"]) != recipe_metadata(recipe):
            errors.append(f"{model} meta.dbt_nova.recipes entry is missing or out of date")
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
        "nested block comment injection": ("SELECT 1 /* /* */ ' */ ; DELETE FROM t --'", 0),
        "carriage return comment injection": ("SELECT 1 --\r; DELETE FROM t", 0),
        "carriage return hidden relation": ("SELECT 1 --\r FROM public.operators", 0),
        "non-ascii dollar quote injection": ("SELECT $é$ ' $é$ ; DELETE FROM t --'", 0),
        "quoted function call (R5-1)": ('SELECT "set_config"(\'default_transaction_read_only\',\'off\',false)', 0),
        "comma join after JOIN ON (R5-2)": ("SELECT * FROM analytics_marts.mart_funnel_conversion a JOIN analytics_marts.mart_funnel_conversion b ON true, public.operators", 0),
        "tablesample comma join (R5-2)": ("SELECT * FROM analytics_marts.mart_funnel_conversion TABLESAMPLE SYSTEM (100), public.operators", 0),
        "non-ascii emoji alias": ("SELECT * FROM analytics_marts.mart_funnel_conversion a😀", 0),
        "reserved word after dot hides comma join (R6-1)": ("SELECT * FROM analytics_marts.mart_funnel_conversion a JOIN (SELECT true AS where) s ON s.where, public.operators", 0),
        "ts_stat relation-reading function": ("SELECT * FROM ts_stat('SELECT 1')", 0),
        "table_to_xml relation-reading function": ("SELECT table_to_xml('public.operators', true, false, '')", 0),
        "ast function allowlist for to_jsonb (R7-1)": ("SELECT to_jsonb(1)", 0),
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

    governed = {"mart_funnel_conversion": {}}
    mart = "analytics_marts.mart_funnel_conversion"
    rejected = [
        f"SELECT * FROM {mart}, public.operators",
        'SELECT * FROM "public"."operators"',
        f"SELECT * FROM {mart} AS a, public.operators b",
        f"SELECT * FROM {mart} a JOIN public.operators b ON true",
        "SELECT * FROM (SELECT 1) x, public.operators",
        f"SELECT * FROM (public.operators CROSS JOIN {mart}) x",
        f"SELECT (SELECT count(*) FROM public.operators) FROM {mart}",
        "WITH x AS (SELECT * FROM public.operators) SELECT * FROM x",
        f"SELECT * FROM {mart} UNION ALL TABLE public.operators",
        f"SELECT * FROM {mart}, ONLY operators",
        "WITH operators AS (SELECT * FROM operators) SELECT * FROM operators",
        f"SELECT * FROM {mart} a JOIN (SELECT true AS where) s ON s.where, public.operators",
        "SELECT a.id AS distinct FROM public.operators a",
    ]
    accepted = [
        f"SELECT * FROM {mart} a JOIN {mart} b ON a.funnel_key = b.funnel_key",
        f"WITH x(n) AS (SELECT 1), y AS (SELECT * FROM {mart}) SELECT * FROM x JOIN y ON true",
        f"SELECT 'from public.operators' FROM {mart} WHERE a IS DISTINCT FROM b",
    ]
    for sql in rejected:
        found = ungoverned(sql, governed)
        print(f"self-test {'ok' if found else 'FAIL'}: rejects relation in {sql!r}")
        failures += not found
    for sql in accepted:
        found = ungoverned(sql, governed)
        print(f"self-test {'FAIL' if found else 'ok'}: accepts relations in {sql!r}")
        failures += bool(found)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(self_test() if "--self-test" in sys.argv[1:] else lint_all())
