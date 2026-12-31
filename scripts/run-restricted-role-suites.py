"""Story 70.5: run the API, worker and scheduler database tests with the
application connected as the restricted runtime role.

Called by scripts/test-restricted-role.sh, which creates the role and the
databases. Fixtures and assertions keep the admin login: they create databases
and write across organizations. The code under test connects as the role, through
crates/storage/tests/support/restricted.rs, which runs the go-live check on
every database first and records each test that used the role.

The run fails when a test fails or is ignored, when a file that mentions a
database was not run, and when a database test never connected as the role,
unless it is listed in NOT_RUN or OWN_ROLE below. An entry there that no longer
applies fails the run too.
"""

import json
import os
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from itertools import count
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = Path(os.environ["RESTRICTED_WORK"])
ADMIN_URL = os.environ["RESTRICTED_ADMIN_URL"]
SUITE_DB = os.environ["RESTRICTED_SUITE_DB"]
TEMPLATE_DB = os.environ["RESTRICTED_TEMPLATE_DB"]
USES = WORK / "runtime-role-uses.log"
PARALLEL = 4

# Every database test of these packages is run.
PACKAGES = {"anseo-api": "apps/api", "anseo-worker": "apps/worker", "anseo-scheduler": "crates/scheduler"}
# Suites of other packages that exercise the role.
EXTRA = {("anseo-storage", "restricted_role_readiness"), ("anseo-storage", "tenant_org_scope"),
         ("anseo-cli", "restricted_role_serve")}

PLACEHOLDER = "has an empty body: nothing to run as any role"
NOT_RUN = {
    "prompt_run_persist::live_provider_with_key_round_trips": "calls the paid OpenAI API",
    "comparisons::live_db_two_brand_request_returns_matrix": PLACEHOLDER,
    "comparisons::live_db_six_brand_request_succeeds": PLACEHOLDER,
    "comparisons::live_db_window_filter_narrows_result_set": PLACEHOLDER,
    "comparisons::live_db_one_brand_returns_400": PLACEHOLDER,
    "comparisons::live_db_seven_brands_returns_400": PLACEHOLDER,
    "brands::brands_live_db_returns_primary_and_competitors": PLACEHOLDER,
    "anomalies::anomalies_live_db_filters_empty_result": PLACEHOLDER,
}
SELF_HOST = "self-host behaviour: needs a login that row security does not bind"
OWNER = "is about a migration or self-host role that owns the tables"
# These run, but do not connect as the harness's role.
OWN_ROLE = {
    "accuracy_rls::verdict_reads_are_confined_to_the_org_for_an_rls_subject_role":
        "creates its own NOSUPERUSER NOBYPASSRLS login and reads as that",
    "restricted_role_boot::self_host_bootstrap_seeding_is_unchanged": SELF_HOST,
    "restricted_role_boot::a_table_owner_keeps_the_self_host_boot": OWNER,
    "restricted_role_worker::a_failed_migration_names_its_cause_for_a_migration_role": OWNER,
    "workos_auth::legacy_self_host_surfaces_are_unchanged": SELF_HOST,
    "workos_auth::self_host_rename_is_unchanged": SELF_HOST,
    "anseo_worker::boot::tests::causes_name_the_error_but_quote_no_stored_value":
        "formats error messages from a scratch table; no tenant data",
}

# An ignored test needs something the default run lacks, so its file counts too.
DATABASE = re.compile(r"sqlx::test|DATABASE_URL|#\[ignore")
TEST_FN = re.compile(r"((?:^[ \t]*#\[[^\n]*\n)+)[ \t]*(?:pub )?(?:async )?fn (\w+)", re.M)


def fail(message):
    sys.exit(f"FAIL: {message}")


def psql(sql):
    subprocess.run(["psql", ADMIN_URL, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-c", sql], check=True)


def database_url(name):
    scheme, rest = ADMIN_URL.split("://", 1)
    authority, _, tail = rest.partition("/")
    _, mark, query = tail.partition("?")
    return f"{scheme}://{authority}/{name}{mark}{query}"


def sources(package, target):
    """The source files compiled into a test binary that can hold its tests."""
    path = Path(target["src_path"])
    if "test" in target["kind"]:
        return [path]
    if path.name == "lib.rs":
        return sorted(p for p in path.parent.rglob("*.rs") if p.name != "main.rs")
    return [path]


def build(arguments):
    command = ["cargo", "test", "--locked", "--no-run", "--message-format=json-render-diagnostics", *arguments]
    print("$", *command, flush=True)
    done = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, text=True)
    if done.returncode:
        fail("the test build failed")
    binaries = []
    for line in done.stdout.splitlines():
        message = json.loads(line)
        if message["reason"] != "compiler-artifact" or not message["executable"] or not message["profile"]["test"]:
            continue
        directory = Path(message["manifest_path"]).parent
        target = message["target"]
        package = next((p for p, d in PACKAGES.items() if ROOT / d == directory), None)
        extra = next((p for p, t in EXTRA if t == target["name"] and directory.name == p.removeprefix("anseo-")), None)
        if package or extra:
            binaries.append((package or extra, target, message["executable"], directory))
    return binaries


class Suite:
    def __init__(self, package, target, executable, directory):
        self.package, self.executable, self.directory = package, executable, directory
        self.name = target["name"].replace("-", "_")
        self.files = [p for p in sources(package, target) if DATABASE.search(p.read_text())]
        self.required = package in PACKAGES
        self.tests = self.listed("--include-ignored")
        ignored = set(self.listed("--ignored"))
        kinds = {}
        for path in self.files:
            text = path.read_text()
            live_only = 'cfg(feature = "live_db_tests")' in text
            for attributes, function in TEST_FN.findall(text):
                if "sqlx::test" in attributes:
                    kinds[function] = "sqlx"
                elif live_only and "serial" in attributes:
                    kinds[function] = "shared"
        self.sqlx = {t for t in self.tests if kinds.get(t.split("::")[-1]) == "sqlx"}
        # Tests on DATABASE_URL itself. Each gets a database of its own.
        self.shared = {t for t in self.tests
                       if t not in self.sqlx and (t in ignored or kinds.get(t.split("::")[-1]) == "shared")}

    def listed(self, *flags):
        done = subprocess.run([self.executable, "--list", "--format", "terse", *flags], cwd=self.directory,
                              capture_output=True, text=True, check=True)
        return [line.removesuffix(": test") for line in done.stdout.splitlines() if line.endswith(": test")]

    def full(self, test):
        return f"{self.name}::{test}"


numbers = count(1)


def run(suite, label, tests, arguments, url):
    """Run one process; return the problems it had."""
    number = next(numbers)
    config = WORK / "config" / str(number)
    config.mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}
    env.update(DATABASE_URL=url, ANSEO_TEST_RUNTIME_LOG=str(USES), ANSEO_DISABLE_KEYRING="1",
               ANSEO_KEYRING_PASSPHRASE="restricted-role-harness", XDG_CONFIG_HOME=str(config))
    env.pop("RUST_TEST_THREADS", None)
    done = subprocess.run([suite.executable, "--include-ignored", *arguments], cwd=suite.directory, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    (WORK / f"suite-{number:03}-{label.replace('::', '.')}.log").write_text(done.stdout)
    # Captured output of a failure can follow "...", so match names, not lines.
    passed = {t for t in tests if re.search(rf"^test {re.escape(t)}(?: - should panic)? \.\.\. ok$", done.stdout, re.M)}
    problems = [f"{suite.full(t)}: not passed" for t in tests if t not in passed]
    if done.returncode and not problems:
        problems.append(f"{label}: exit status {done.returncode}")
    if problems:
        print(done.stdout, flush=True)
    print(f"{'ok  ' if not problems else 'FAIL'} {label}: {len(passed)} of {len(tests)} tests passed", flush=True)
    return problems


def run_shared(suite, test):
    database = f"{SUITE_DB}_{next(numbers)}"
    psql(f"CREATE DATABASE {database} TEMPLATE {TEMPLATE_DB}")
    # Two threads: with one, libtest runs the test on the unnamed main thread.
    try:
        return run(suite, suite.full(test), [test], ["--exact", test, "--test-threads=2"], database_url(database))
    finally:
        psql(f"DROP DATABASE {database} WITH (FORCE)")


def run_build(title, binaries, wanted=None):
    print(f"\n-- {title}", flush=True)
    suites = [Suite(*binary) for binary in binaries]
    suites = [s for s in suites if s.files and s.tests and (wanted is None or s.name in wanted)]
    jobs = []
    with ThreadPoolExecutor(PARALLEL) as pool:
        # Suites are independent, but a test name must not run twice at once:
        # #[sqlx::test] derives its database name from it.
        for suite in suites:
            skipped = {t for t in suite.tests if suite.full(t) in NOT_RUN}
            batch = [t for t in suite.tests if t not in suite.shared and t not in skipped]
            if batch:
                flags = [a for t in sorted(suite.shared | skipped) for a in ("--skip", t)]
                jobs.append(pool.submit(run, suite, suite.name, batch, ["--exact", *flags, "--test-threads=3"],
                                        database_url(SUITE_DB)))
            jobs += [pool.submit(run_shared, suite, t) for t in sorted(suite.shared - skipped)]
        problems = [p for job in jobs for p in job.result()]
    if not jobs:
        fail("no test was run")
    return suites, problems


def coverage(suites):
    """Every database test connected as the role, or is listed with a reason."""
    used = set(USES.read_text().split("\n")) if USES.exists() else set()
    required = [s for s in suites if s.required]
    database_tests = {s.full(t) for s in required for t in s.sqlx | s.shared}
    problems = []
    for test in sorted(database_tests - used - NOT_RUN.keys() - OWN_ROLE.keys()):
        problems.append(f"{test}: never connected as the restricted role")
    for test in sorted((NOT_RUN.keys() | OWN_ROLE.keys()) - database_tests):
        problems.append(f"{test}: listed as an exception, but there is no such database test")
    for test in sorted((NOT_RUN.keys() | OWN_ROLE.keys()) & used):
        problems.append(f"{test}: listed as an exception, but it used the role")
    ran = {path for s in required for path in s.files}
    for package, directory in PACKAGES.items():
        for path in sorted((ROOT / directory / "tests").glob("*.rs")):
            text = path.read_text()
            if DATABASE.search(text) and re.search(r"sqlx::test|#\[ignore", text) and path not in ran:
                problems.append(f"{path.relative_to(ROOT)}: a database suite that was not run")
    print("\nTests that did not run:")
    for test, reason in NOT_RUN.items():
        print(f"  {test}: {reason}")
    print("Tests that ran without the harness's role:")
    for test, reason in OWN_ROLE.items():
        print(f"  {test}: {reason}")
    as_role = len(database_tests & used)
    print(f"{as_role} of {len(database_tests)} database tests connected as the restricted role", flush=True)
    if not as_role:
        problems.append("no test connected as the restricted role")
    return problems


def main():
    packages = [a for p in [*PACKAGES, "anseo-storage", "anseo-cli"] for a in ("-p", p)]
    default = build([*packages, "--features", "anseo-scheduler/live_db_tests"])
    suites, problems = run_build("default build", default)
    workos = build(["-p", "anseo-api", "--features", "workos"])
    # The suites whose content depends on the feature.
    wanted = {"workos_auth", "restricted_role_boot", "boot_gating"}
    more, found = run_build("anseo-api with --features workos", workos, wanted)
    problems += found + coverage(suites + more)
    if problems:
        print("\nProblems:", *sorted(set(problems)), sep="\n  ", flush=True)
        fail(f"{len(set(problems))} problem(s) in the restricted-role suites")


main()
