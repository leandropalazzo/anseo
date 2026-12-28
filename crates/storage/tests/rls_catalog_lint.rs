//! Catalog lint: row-level security coverage for organisation-scoped tables.
//!
//! Every table in the public schema whose column set includes `org_id` or any
//! column whose name ends in `_org_id` must have three database-level controls
//! in place:
//!
//!   1. `ENABLE ROW LEVEL SECURITY`  — `pg_class.relrowsecurity = true`
//!   2. `FORCE ROW LEVEL SECURITY`   — `pg_class.relforcerowsecurity = true`
//!   3. At least one row-security policy in `pg_policies`
//!
//! Tables that do not satisfy all three must appear on the explicit allow-list
//! (`crates/storage/tests/rls_allowlist.toml`) with an owned reason. An entry
//! whose table does not exist in the catalog, or whose table already satisfies
//! all three controls, is treated as stale and fails the lint.
//!
//! All queries use runtime `sqlx::query` (no macros); no `SQLX_OFFLINE` data is
//! needed. Tests are `#[sqlx::test(migrations = "./migrations")]` and run
//! against an isolated database that the sqlx test harness provisions.
//!
//! # Test design (story 57.9b)
//!
//! | AC  | Test name                                  |
//! |-----|--------------------------------------------|
//! | 1   | current_schema_passes                      |
//! | 2   | missing_rls_fails                          |
//! | 2   | missing_force_fails                        |
//! | 2   | missing_policy_fails                       |
//! | 2   | compliant_table_passes                     |
//! | 3   | stale_allowlist_entry_fails                |
//! | 57.9c AC5 | org_scoped_access_tables_have_full_row_security |

use serde::Deserialize;
use sqlx::{Executor, PgPool, Row};
use std::fmt;

// ---------------------------------------------------------------------------
// Allow-list types and loader
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct AllowEntry {
    table: String,
    reason: String,
    pending: Option<String>,
}

#[derive(Deserialize)]
struct Allowlist {
    entry: Vec<AllowEntry>,
}

fn load_allowlist() -> Vec<AllowEntry> {
    let raw = include_str!("rls_allowlist.toml");
    toml::from_str::<Allowlist>(raw)
        .expect("parse rls_allowlist.toml")
        .entry
}

// ---------------------------------------------------------------------------
// Catalog helpers
// ---------------------------------------------------------------------------

struct RlsStatus {
    enabled: bool,
    forced: bool,
    policy_count: i64,
}

/// Fetch row-security status for a table in the public schema.
/// Returns None when the table does not exist.
async fn rls_status(pool: &PgPool, table: &str) -> Option<RlsStatus> {
    let row = sqlx::query(
        "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                (SELECT count(*) FROM pg_policies p \
                 WHERE p.schemaname = 'public' AND p.tablename = $1)::bigint \
         FROM pg_class c \
         WHERE c.relname = $1 AND c.relnamespace = 'public'::regnamespace",
    )
    .bind(table)
    .fetch_optional(pool)
    .await
    .expect("query pg_class");
    row.map(|r| RlsStatus {
        enabled: r.get(0),
        forced: r.get(1),
        policy_count: r.get(2),
    })
}

/// All public-schema base tables (views excluded) that carry an `org_id`
/// column or any column whose name ends in `_org_id` (e.g. `target_org_id`).
///
/// Only `uuid` columns count: every tenant reference to `organizations(id)` is
/// a `UUID`, while a `TEXT` column such as `organizations.workos_org_id` holds
/// an external identity provider's identifier and scopes no rows.
async fn org_scoped_tables(pool: &PgPool) -> Vec<String> {
    sqlx::query(
        "SELECT DISTINCT c.table_name::text AS table_name \
         FROM information_schema.columns c \
         JOIN information_schema.tables t \
           ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
         WHERE c.table_schema = 'public' \
           AND t.table_type = 'BASE TABLE' \
           AND (c.column_name = 'org_id' OR c.column_name ~ '_org_id$') \
           AND c.data_type = 'uuid' \
         ORDER BY table_name",
    )
    .fetch_all(pool)
    .await
    .expect("query information_schema.columns")
    .into_iter()
    .map(|r| r.get::<String, _>(0))
    .collect()
}

// ---------------------------------------------------------------------------
// Lint result types
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct AllowReport {
    table: String,
    reason: String,
    pending: Option<String>,
}

#[derive(Debug)]
enum LintFailure {
    /// A table has an org_id/org-column but is not fully covered and not
    /// on the allow-list.
    Missing {
        table: String,
        missing: Vec<&'static str>,
    },
    /// An allow-list entry is stale: the table does not exist, or it
    /// already satisfies all three controls.
    Stale { table: String, detail: String },
}

impl fmt::Display for LintFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LintFailure::Missing { table, missing } => write!(
                f,
                "table '{}' lacks row-level security controls: {}",
                table,
                missing.join(", ")
            ),
            LintFailure::Stale { table, detail } => {
                write!(f, "stale allow-list entry '{}': {}", table, detail)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Core lint function
// ---------------------------------------------------------------------------

/// Run the RLS catalog lint against the given pool.
///
/// Returns `Ok(reports)` when every org-scoped table either has full row
/// security or is covered by a valid allow-list entry. `reports` describes
/// the allow-listed exceptions (table + reason + optional pending marker).
///
/// Returns `Err(failures)` when one or more tables are non-compliant and
/// not on the allow-list, or when an allow-list entry is stale.
async fn run_lint(
    pool: &PgPool,
    allowlist: &[AllowEntry],
) -> Result<Vec<AllowReport>, Vec<LintFailure>> {
    let tables = org_scoped_tables(pool).await;
    let allow_map: std::collections::HashMap<&str, &AllowEntry> =
        allowlist.iter().map(|e| (e.table.as_str(), e)).collect();

    let mut failures = Vec::new();
    let mut reports = Vec::new();

    for table in &tables {
        let status = rls_status(pool, table).await.unwrap_or_else(|| {
            panic!("table '{table}' found in information_schema but not pg_class")
        });
        if status.enabled && status.forced && status.policy_count > 0 {
            // Fully compliant. Check it is not erroneously on the allow-list.
        } else {
            match allow_map.get(table.as_str()) {
                Some(entry) => {
                    reports.push(AllowReport {
                        table: table.clone(),
                        reason: entry.reason.clone(),
                        pending: entry.pending.clone(),
                    });
                }
                None => {
                    let mut missing = Vec::new();
                    if !status.enabled {
                        missing.push("ENABLE ROW LEVEL SECURITY");
                    }
                    if !status.forced {
                        missing.push("FORCE ROW LEVEL SECURITY");
                    }
                    if status.policy_count == 0 {
                        missing.push("at least one policy");
                    }
                    failures.push(LintFailure::Missing {
                        table: table.clone(),
                        missing,
                    });
                }
            }
        }
    }

    for entry in allowlist {
        match rls_status(pool, &entry.table).await {
            None => {
                failures.push(LintFailure::Stale {
                    table: entry.table.clone(),
                    detail: format!(
                        "table '{}' does not exist in the public schema",
                        entry.table
                    ),
                });
            }
            Some(s) if s.enabled && s.forced && s.policy_count > 0 => {
                failures.push(LintFailure::Stale {
                    table: entry.table.clone(),
                    detail: format!(
                        "table '{}' now has full row-level security \
                         (relrowsecurity={}, relforcerowsecurity={}, policies={}); \
                         remove it from rls_allowlist.toml",
                        entry.table, s.enabled, s.forced, s.policy_count
                    ),
                });
            }
            _ => {}
        }
    }

    if failures.is_empty() {
        Ok(reports)
    } else {
        Err(failures)
    }
}

// ---------------------------------------------------------------------------
// AC1 — current schema passes
// ---------------------------------------------------------------------------

/// The full current migration set must pass the catalog lint.
///
/// Every org-scoped table in the public schema either has ENABLE + FORCE
/// row-level security with at least one policy, or appears on the
/// allow-list with an explicit reason. The test prints the allow-listed
/// exceptions so reviewers can audit them.
#[sqlx::test(migrations = "./migrations")]
async fn current_schema_passes(pool: PgPool) {
    let allowlist = load_allowlist();
    let reports = run_lint(&pool, &allowlist)
        .await
        .unwrap_or_else(|failures| {
            let msgs: Vec<String> = failures.iter().map(|f| f.to_string()).collect();
            panic!(
                "RLS catalog lint failed ({} issue(s)):\n  {}",
                failures.len(),
                msgs.join("\n  ")
            );
        });
    for r in &reports {
        let pending_note = r
            .pending
            .as_deref()
            .map(|p| format!("; pending {p}"))
            .unwrap_or_default();
        println!("allow-listed: {} — {}{}", r.table, r.reason, pending_note);
    }
}

// ---------------------------------------------------------------------------
// AC2 — fixture migrations (each tests one missing control)
// ---------------------------------------------------------------------------

/// A table with an org_id column but no row-level security fails the lint,
/// naming the table and "ENABLE ROW LEVEL SECURITY" as the missing control.
#[sqlx::test(migrations = "./migrations")]
async fn missing_rls_fails(pool: PgPool) {
    pool.execute(
        "CREATE TABLE lint_fixture_no_rls \
         (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), org_id uuid NOT NULL)",
    )
    .await
    .expect("create fixture table");

    let allowlist = load_allowlist();
    let result = run_lint(&pool, &allowlist).await;
    assert!(
        result.is_err(),
        "lint must fail when a table lacks row-level security"
    );
    let failures = result.unwrap_err();
    let matched = failures.iter().find(
        |f| matches!(f, LintFailure::Missing { table, .. } if table == "lint_fixture_no_rls"),
    );
    assert!(
        matched.is_some(),
        "failure must name 'lint_fixture_no_rls'; got: {:?}",
        failures
    );
    if let Some(LintFailure::Missing { missing, .. }) = matched {
        assert!(
            missing.contains(&"ENABLE ROW LEVEL SECURITY"),
            "must report ENABLE ROW LEVEL SECURITY as missing; got {missing:?}"
        );
    }
}

/// A table with ENABLE but without FORCE fails the lint, naming the table
/// and "FORCE ROW LEVEL SECURITY" as the missing control.
#[sqlx::test(migrations = "./migrations")]
async fn missing_force_fails(pool: PgPool) {
    pool.execute(
        "CREATE TABLE lint_fixture_no_force \
         (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), org_id uuid NOT NULL); \
         ALTER TABLE lint_fixture_no_force ENABLE ROW LEVEL SECURITY; \
         CREATE POLICY lint_fixture_no_force_policy ON lint_fixture_no_force \
             USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid)",
    )
    .await
    .expect("create fixture table with enable but no force");

    let allowlist = load_allowlist();
    let result = run_lint(&pool, &allowlist).await;
    assert!(
        result.is_err(),
        "lint must fail when a table lacks FORCE ROW LEVEL SECURITY"
    );
    let failures = result.unwrap_err();
    let matched = failures.iter().find(
        |f| matches!(f, LintFailure::Missing { table, .. } if table == "lint_fixture_no_force"),
    );
    assert!(
        matched.is_some(),
        "failure must name 'lint_fixture_no_force'; got: {:?}",
        failures
    );
    if let Some(LintFailure::Missing { missing, .. }) = matched {
        assert!(
            missing.contains(&"FORCE ROW LEVEL SECURITY"),
            "must report FORCE ROW LEVEL SECURITY as missing; got {missing:?}"
        );
    }
}

/// A table with ENABLE and FORCE but no policy fails the lint, naming the
/// table and "at least one policy" as the missing control.
#[sqlx::test(migrations = "./migrations")]
async fn missing_policy_fails(pool: PgPool) {
    pool.execute(
        "CREATE TABLE lint_fixture_no_policy \
         (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), org_id uuid NOT NULL); \
         ALTER TABLE lint_fixture_no_policy ENABLE ROW LEVEL SECURITY; \
         ALTER TABLE lint_fixture_no_policy FORCE ROW LEVEL SECURITY",
    )
    .await
    .expect("create fixture table with enable and force but no policy");

    let allowlist = load_allowlist();
    let result = run_lint(&pool, &allowlist).await;
    assert!(
        result.is_err(),
        "lint must fail when a table has no row-security policy"
    );
    let failures = result.unwrap_err();
    let matched = failures.iter().find(
        |f| matches!(f, LintFailure::Missing { table, .. } if table == "lint_fixture_no_policy"),
    );
    assert!(
        matched.is_some(),
        "failure must name 'lint_fixture_no_policy'; got: {:?}",
        failures
    );
    if let Some(LintFailure::Missing { missing, .. }) = matched {
        assert!(
            missing.contains(&"at least one policy"),
            "must report 'at least one policy' as missing; got {missing:?}"
        );
    }
}

/// A table with all three controls passes the lint without appearing on the
/// allow-list.
#[sqlx::test(migrations = "./migrations")]
async fn compliant_table_passes(pool: PgPool) {
    pool.execute(
        "CREATE TABLE lint_fixture_compliant \
         (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), org_id uuid NOT NULL); \
         ALTER TABLE lint_fixture_compliant ENABLE ROW LEVEL SECURITY; \
         ALTER TABLE lint_fixture_compliant FORCE ROW LEVEL SECURITY; \
         CREATE POLICY lint_fixture_compliant_policy ON lint_fixture_compliant \
             USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid) \
             WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid)",
    )
    .await
    .expect("create fully-compliant fixture table");

    let allowlist = load_allowlist();
    let result = run_lint(&pool, &allowlist).await;
    // The lint must pass; the fixture table is compliant and not allow-listed.
    result.unwrap_or_else(|failures| {
        let compliant_failure = failures.iter().find(|f| {
            matches!(f, LintFailure::Missing { table, .. } if table == "lint_fixture_compliant")
        });
        assert!(
            compliant_failure.is_none(),
            "lint must not report a failure for the compliant fixture table; failures: {:?}",
            failures
        );
        vec![]
    });
}

// ---------------------------------------------------------------------------
// AC3 — stale allow-list entries
// ---------------------------------------------------------------------------

/// An allow-list entry whose table does not exist fails the lint with
/// "stale allow-list entry". An allow-list entry for a table that already
/// has all three controls also fails the lint with "stale allow-list entry".
#[sqlx::test(migrations = "./migrations")]
async fn stale_allowlist_entry_fails(pool: PgPool) {
    // Case 1: table named on the allow-list does not exist in the catalog.
    {
        let mut allowlist = load_allowlist();
        allowlist.push(AllowEntry {
            table: "nosuchfable_57_9b_test".to_string(),
            reason: "test entry for a non-existent table".to_string(),
            pending: None,
        });
        let result = run_lint(&pool, &allowlist).await;
        assert!(
            result.is_err(),
            "lint must fail when allow-list names a non-existent table"
        );
        let failures = result.unwrap_err();
        assert!(
            failures.iter().any(|f| matches!(
                f,
                LintFailure::Stale { table, .. } if table == "nosuchfable_57_9b_test"
            )),
            "must report a stale entry for 'nosuchfable_57_9b_test'; got: {:?}",
            failures
        );
    }

    // Case 2: table named on the allow-list already has full row-level security.
    // impersonation_grants received full RLS in migration 20261214210000.
    {
        let mut allowlist = load_allowlist();
        allowlist.push(AllowEntry {
            table: "impersonation_grants".to_string(),
            reason: "would be stale — table already has full row-level security".to_string(),
            pending: None,
        });
        let result = run_lint(&pool, &allowlist).await;
        assert!(
            result.is_err(),
            "lint must fail when allow-list names a table that already has full row-level security"
        );
        let failures = result.unwrap_err();
        assert!(
            failures.iter().any(|f| matches!(
                f,
                LintFailure::Stale { table, .. } if table == "impersonation_grants"
            )),
            "must report a stale entry for 'impersonation_grants'; got: {:?}",
            failures
        );
    }
}

// ---------------------------------------------------------------------------
// 57.9c AC5 — four access tables have complete row-level security
// ---------------------------------------------------------------------------

/// Each of the four organisation-scoped access tables that received row-level
/// security in migration 20261214210000 has relrowsecurity, relforcerowsecurity
/// and at least one policy in the live catalog, and none of them appears on the
/// allow-list. The allow-list holds no entry for a table that already satisfies
/// all three controls.
#[sqlx::test(migrations = "./migrations")]
async fn org_scoped_access_tables_have_full_row_security(pool: PgPool) {
    const FOUR_TABLES: [&str; 4] = [
        "impersonation_grants",
        "operator_org_roles",
        "brand_grants",
        "org_invites",
    ];

    let allowlist = load_allowlist();
    let allow_names: Vec<&str> = allowlist.iter().map(|e| e.table.as_str()).collect();

    for table in FOUR_TABLES {
        // Not on the allow-list.
        assert!(
            !allow_names.contains(&table),
            "'{table}' must not appear on the allow-list after migration 20261214210000"
        );

        // Has full row-level security.
        let (enabled, forced, policies): (bool, bool, i64) = sqlx::query_as(
            "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                    (SELECT count(*) FROM pg_policies p \
                     WHERE p.schemaname = 'public' AND p.tablename = $1)::bigint \
             FROM pg_class c \
             WHERE c.relname = $1 AND c.relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("read pg_class for '{table}': {e}"));

        assert!(
            enabled,
            "'{table}': relrowsecurity must be true (ENABLE ROW LEVEL SECURITY)"
        );
        assert!(
            forced,
            "'{table}': relforcerowsecurity must be true (FORCE ROW LEVEL SECURITY)"
        );
        assert!(
            policies >= 1,
            "'{table}': must have at least one row-security policy"
        );
    }

    // The allow-list holds zero entries for tables with full row-level security.
    // Every allow-listed entry must be for a table that genuinely lacks one of
    // the three controls.
    for entry in &allowlist {
        if let Some(status) = rls_status(&pool, &entry.table).await {
            assert!(
                !(status.enabled && status.forced && status.policy_count > 0),
                "allow-listed table '{}' now has full row-level security; \
                 remove it from rls_allowlist.toml",
                entry.table
            );
        }
    }
}
