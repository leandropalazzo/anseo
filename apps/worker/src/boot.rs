//! Story 70.5 — worker boot checks for a restricted database role.

use anseo_storage::{Error, Storage};
use anyhow::Context;
use sqlx::migrate::MigrateError;

/// Bring the schema up to date without running the migrator when nothing is
/// pending: the migrator issues DDL even then, which a restricted runtime role
/// may not do.
///
/// A role without DDL rights gets the missing deployment step. A migration role
/// that is subject to row security gets the migration that failed and its
/// cause, without the parts of a database error that can quote stored data. A
/// bypassing (self-host) role keeps the full error.
pub async fn ensure_migrated(storage: &Storage) -> anyhow::Result<()> {
    let Err(err) = storage.migrate_if_pending().await else {
        return Ok(());
    };
    let Ok(role) = storage.identity().current_db_role().await else {
        anyhow::bail!("cannot start: {}", migration_failure(&err, &[]));
    };
    if role.bypasses_row_security() {
        return Err(err).context("failed to apply migrations");
    }
    let pending = storage.pending_migrations().await.unwrap_or_default();
    if role.can_create_tables {
        anyhow::bail!("cannot start: {}", migration_failure(&err, &pending));
    }
    if pending.is_empty() {
        anyhow::bail!(
            "cannot start: the migration ledger does not match this build. Deploy the \
             anseo-worker build that matches the migrated database"
        );
    }
    anyhow::bail!(
        "cannot start: pending migrations: {}. This database role cannot apply migrations; \
         run `sqlx migrate run --source crates/storage/migrations` with the migration \
         role, then start anseo-worker again",
        pending.join(", ")
    )
}

/// Which migration step failed, and why. `pending` holds `<version> <name>`.
fn migration_failure(err: &Error, pending: &[String]) -> String {
    match err {
        Error::Migrate(MigrateError::ExecuteMigration(source, version)) => {
            let version = version.to_string();
            let name = pending
                .iter()
                .find(|p| p.starts_with(&version))
                .unwrap_or(&version);
            format!("migration {name} failed: {}", database_cause(source))
        }
        Error::Migrate(MigrateError::Execute(source)) | Error::Sqlx(source) => {
            format!("could not run the migrator: {}", database_cause(source))
        }
        // A ledger problem: names migration versions only.
        other => format!("could not run the migrator: {other}"),
    }
}

/// The SQLSTATE and primary message of a database error. DETAIL is never shown,
/// and neither is the message of a data exception (class 22): both can quote
/// stored values. Other errors are connection failures, whose text can name the
/// server.
fn database_cause(err: &sqlx::Error) -> String {
    let Some(db) = err.as_database_error() else {
        return "the database connection failed".to_string();
    };
    let code = db.code().unwrap_or_default();
    if code.starts_with("22") {
        return format!("SQLSTATE {code} (data exception; the message is in the database log)");
    }
    format!("SQLSTATE {code}: {}", db.message())
}

/// Whether this is a production deployment, as the API decides it.
pub fn is_production(auth_provider: Option<&str>, anseo_env: Option<&str>) -> bool {
    auth_provider.map(str::trim) == Some("workos") || anseo_env == Some("production")
}

/// Report a role that bypasses row security. Like the API, the worker keeps
/// running: an error in production, a warning elsewhere. Returns the failure in
/// production. Only the role name is logged.
pub async fn db_role_readiness(
    storage: &Storage,
    production: bool,
) -> Result<Option<&'static str>, anseo_storage::Error> {
    let role = storage.identity().current_db_role().await?;
    if !role.bypasses_row_security() {
        return Ok(None);
    }
    if production {
        tracing::error!(
            event = "service.db_role_bypasses_rls",
            role = %role.rolname,
            "database role is a superuser or has BYPASSRLS; row-level security is not enforced"
        );
        Ok(Some("database role bypasses row-level security"))
    } else {
        tracing::warn!(
            event = "service.db_role_bypasses_rls",
            role = %role.rolname,
            "database role bypasses row-level security (allowed outside production)"
        );
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrations = false)]
    async fn causes_name_the_error_but_quote_no_stored_value(pool: sqlx::PgPool) {
        sqlx::raw_sql(
            "CREATE TABLE t (email TEXT UNIQUE); INSERT INTO t VALUES ('user@example.test')",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (sql, expected) in [
            ("SELECT email::uuid FROM t", "SQLSTATE 22P02 (data"),
            ("INSERT INTO t SELECT email FROM t", "SQLSTATE 23505: dup"),
            ("SELECT * FROM missing", "SQLSTATE 42P01: relation"),
        ] {
            let err = sqlx::raw_sql(sql).execute(&pool).await.unwrap_err();
            let cause = database_cause(&err);
            assert!(cause.starts_with(expected), "{cause}");
            assert!(!cause.contains("user@example.test"), "{cause}");
        }
        assert_eq!(
            migration_failure(&Error::Sqlx(sqlx::Error::PoolClosed), &[]),
            "could not run the migrator: the database connection failed"
        );
    }
}
