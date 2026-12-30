//! Story 70.5 — worker boot checks for a restricted database role.

use anseo_storage::Storage;
use anyhow::Context;

/// Bring the schema up to date without running the migrator when nothing is
/// pending: the migrator issues DDL even then, which a restricted runtime role
/// may not do.
///
/// Under a role subject to row security a failure is reported by naming the
/// pending migrations only, so no database error text reaches the log.
pub async fn ensure_migrated(storage: &Storage) -> anyhow::Result<()> {
    let Err(err) = storage.migrate_if_pending().await else {
        return Ok(());
    };
    let restricted = storage
        .identity()
        .current_db_role()
        .await
        .is_ok_and(|role| !role.bypasses_row_security());
    if !restricted {
        return Err(err).context("failed to apply migrations");
    }
    let pending = storage.pending_migrations().await.unwrap_or_default();
    let step = if pending.is_empty() {
        "the migration ledger does not match this build".to_string()
    } else {
        format!("pending migrations: {}", pending.join(", "))
    };
    anyhow::bail!(
        "cannot start: {step}. This database role cannot apply migrations; run \
         `sqlx migrate run --source crates/storage/migrations` with the migration \
         role, then start anseo-worker again"
    )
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
