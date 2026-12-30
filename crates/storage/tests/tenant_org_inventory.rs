//! Story 70.2 — inventory of tenant tables and of the production statements that
//! insert into them.
//!
//! A new table defaulting to `default_org_id()`, or a new insert path, fails
//! here until it is classified and stamps the owning organization.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sqlx::PgPool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Rows belong to one organization; every insert names it.
    Tenant,
}

/// Every table whose `org_id` defaults to `default_org_id()`.
const DEFAULT_ORG_TABLES: [(&str, Class); 18] = [
    ("alert_rules", Class::Tenant),
    ("anonymous_contributions", Class::Tenant),
    ("api_keys", Class::Tenant),
    ("audit_runs", Class::Tenant),
    ("benchmark_consent", Class::Tenant),
    ("citations", Class::Tenant),
    ("contributions", Class::Tenant),
    ("mentions", Class::Tenant),
    ("notification_targets", Class::Tenant),
    ("plugin_installs", Class::Tenant),
    ("projects", Class::Tenant),
    ("prompt_runs", Class::Tenant),
    ("prompts", Class::Tenant),
    ("recommendations", Class::Tenant),
    ("schedule_ticks", Class::Tenant),
    ("schedules", Class::Tenant),
    ("webhook_deliveries", Class::Tenant),
    ("webhooks", Class::Tenant),
];

/// Tenant tables without `org_id`: ownership is `organization_id`.
const ORGANIZATION_ID_TABLES: [&str; 2] = ["brand_ground_truth_facts", "extracted_claims"];

const REPOSITORIES: &str =
    "crates/storage/tests/tenant_org_scope.rs::every_repository_insert_stamps_the_owning_organization";
const API: &str =
    "apps/api/tests/tenant_org_scope.rs::hosted_writes_and_requests_stay_in_their_organization";
const BACKGROUND: &str = "apps/worker/tests/tenant_background.rs::\
     scheduled_runs_webhooks_and_reaping_stay_in_their_organization";
const BULK_IMPORT: &str =
    "apps/api/tests/prompt_bulk.rs::imported_rows_are_isolated_under_the_restricted_role";

/// The test that asserts the owning organization of the rows each production
/// insert path writes: by source file, else the repository test.
fn covering_test(file: &str) -> &'static str {
    match file {
        "apps/api/src/routes/bundle_import.rs"
        | "apps/api/src/routes/schedules.rs"
        | "crates/providers/src/persistence.rs" => API,
        "apps/api/src/routes/prompt_bulk.rs" => BULK_IMPORT,
        "crates/scheduler/src/dispatch.rs" | "crates/scheduler/src/worker.rs" => BACKGROUND,
        f if f.starts_with("crates/storage/src/repositories/") => REPOSITORIES,
        other => panic!("{other}: no test covers this insert path"),
    }
}

/// Production insert paths: source file and the table it writes.
const INSERT_PATHS: [(&str, &str); 27] = [
    ("apps/api/src/routes/bundle_import.rs", "projects"),
    ("apps/api/src/routes/bundle_import.rs", "prompt_runs"),
    ("apps/api/src/routes/bundle_import.rs", "prompts"),
    ("apps/api/src/routes/prompt_bulk.rs", "prompts"),
    ("apps/api/src/routes/prompt_bulk.rs", "schedules"),
    ("apps/api/src/routes/schedules.rs", "schedules"),
    ("crates/providers/src/persistence.rs", "projects"),
    ("crates/providers/src/persistence.rs", "prompts"),
    ("crates/scheduler/src/dispatch.rs", "prompt_runs"),
    ("crates/scheduler/src/worker.rs", "schedule_ticks"),
    (
        "crates/storage/src/repositories/alert_rules.rs",
        "alert_rules",
    ),
    (
        "crates/storage/src/repositories/anonymous_contributions.rs",
        "anonymous_contributions",
    ),
    ("crates/storage/src/repositories/api_keys.rs", "api_keys"),
    ("crates/storage/src/repositories/audit.rs", "audit_runs"),
    (
        "crates/storage/src/repositories/benchmark_consent.rs",
        "benchmark_consent",
    ),
    (
        "crates/storage/src/repositories/brand_accuracy.rs",
        "brand_ground_truth_facts",
    ),
    (
        "crates/storage/src/repositories/brand_accuracy.rs",
        "extracted_claims",
    ),
    ("crates/storage/src/repositories/citations.rs", "citations"),
    (
        "crates/storage/src/repositories/contributions.rs",
        "contributions",
    ),
    ("crates/storage/src/repositories/mentions.rs", "mentions"),
    (
        "crates/storage/src/repositories/plugin_installs.rs",
        "plugin_installs",
    ),
    ("crates/storage/src/repositories/projects.rs", "projects"),
    (
        "crates/storage/src/repositories/prompt_runs.rs",
        "prompt_runs",
    ),
    ("crates/storage/src/repositories/prompts.rs", "prompts"),
    (
        "crates/storage/src/repositories/recommendations.rs",
        "recommendations",
    ),
    (
        "crates/storage/src/repositories/webhook_deliveries.rs",
        "webhook_deliveries",
    ),
    ("crates/storage/src/repositories/webhooks.rs", "webhooks"),
];

#[sqlx::test(migrations = "./migrations")]
async fn default_org_tables_match_the_live_catalog(pool: PgPool) {
    let live: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND column_name = 'org_id' \
           AND column_default LIKE '%default_org_id()%' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .expect("catalog");
    let listed: Vec<&str> = DEFAULT_ORG_TABLES.iter().map(|(t, _)| *t).collect();
    assert_eq!(live, listed, "classify the new table");

    // Every tenant table with a parent is covered by the guard.
    let guarded: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid \
         WHERE t.tgname = 'zz_tenant_org_guard_insert' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .expect("triggers");
    let expected: Vec<&str> = DEFAULT_ORG_TABLES
        .iter()
        .filter(|(t, class)| *class == Class::Tenant && *t != "plugin_installs")
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(guarded, expected);
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The source without its trailing test module and without comment lines.
fn production_code(source: &str) -> String {
    let mut lines = Vec::new();
    let mut source_lines = source.lines().peekable();
    while let Some(line) = source_lines.next() {
        let trimmed = line.trim_start();
        if trimmed == "#[cfg(test)]"
            && source_lines.peek().is_some_and(|next| {
                let next = next.trim_start();
                (next.starts_with("mod ") || next.starts_with("pub mod ")) && next.ends_with('{')
            })
        {
            break;
        }
        if !trimmed.starts_with("//") {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// `(table, column list)` for each `INSERT INTO` / `COPY` in `code`.
fn inserts(code: &str) -> Vec<(String, String)> {
    let words: Vec<&str> = code.split_whitespace().collect();
    let mut found = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let word = word.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
        let target = if word.ends_with("INSERT") && words.get(i + 1) == Some(&"INTO") {
            i + 2
        } else if word.ends_with("COPY") {
            i + 1
        } else {
            continue;
        };
        let Some(raw) = words.get(target) else {
            continue;
        };
        let table: String = raw
            .trim_start_matches("public.")
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || *c == '_')
            .collect();
        let columns = words[target..]
            .iter()
            .take_while(|w| !w.starts_with("VALUES") && !w.starts_with("SELECT"))
            .take(60)
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        found.push((table, columns));
    }
    found
}

#[test]
fn every_production_insert_path_is_listed_and_names_the_organization() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for top in ["apps", "crates"] {
        for member in std::fs::read_dir(root.join(top)).expect("workspace") {
            let src = member.expect("member").path().join("src");
            if src.is_dir() {
                rust_sources(&src, &mut files);
            }
        }
    }

    let tenant: BTreeSet<&str> = DEFAULT_ORG_TABLES
        .iter()
        .map(|(t, _)| *t)
        .chain(ORGANIZATION_ID_TABLES)
        .collect();
    let mut found = BTreeSet::new();
    for file in files {
        let source = std::fs::read_to_string(&file).expect("source");
        let relative = file
            .strip_prefix(&root)
            .expect("inside the workspace")
            .to_string_lossy()
            .replace('\\', "/");
        for (table, columns) in inserts(&production_code(&source)) {
            if !tenant.contains(table.as_str()) {
                continue;
            }
            let column = if ORGANIZATION_ID_TABLES.contains(&table.as_str()) {
                "organization_id"
            } else {
                "org_id"
            };
            assert!(
                columns
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|c| c == column),
                "{relative}: insert into {table} does not set {column}"
            );
            found.insert((relative.clone(), table));
        }
    }

    let listed: BTreeSet<(String, String)> = INSERT_PATHS
        .iter()
        .map(|(f, t)| (f.to_string(), t.to_string()))
        .collect();
    assert_eq!(found, listed, "inventory and source disagree");
}

#[test]
fn every_inventoried_path_has_a_named_test() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, table) in INSERT_PATHS {
        let (test_file, name) = covering_test(file).split_once("::").expect("file::test");
        let source = std::fs::read_to_string(root.join(test_file)).expect("test file");
        assert!(
            source.contains(&format!("async fn {name}(")),
            "{file} ({table}): {name} is missing from {test_file}"
        );
    }
}
