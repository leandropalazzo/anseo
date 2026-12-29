//! Transaction-local organisation scope for row-level-security tables.
//!
//! Tables under row-level security (see
//! crates/storage/migrations/20260617220000_rls_enable.sql and
//! 20261214210000_org_scoped_tables_rls.sql) only show and accept rows whose
//! organisation column equals the app.org setting. Repositories that touch
//! such a table open a transaction with [begin_in_org] and run every query
//! of the operation on it. The setting is applied with
//! set_config('app.org', <org>, true), i.e. transaction-locally, so it
//! never outlives the transaction on a pooled connection.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::tenant::TenantPool;

/// Begin a transaction whose first statement scopes it to org_id.
pub(crate) async fn begin_in_org(
    pool: TenantPool<'_>,
    org_id: Uuid,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.raw().begin().await?;
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org_id.to_string())
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// The organization that owns a project: its hosted binding
/// (`organization_id`) when present, otherwise the row-level-security column
/// (`org_id`). Runs before any organization is known.
pub(crate) async fn resolve_project_org(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT COALESCE(organization_id, org_id) FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await
}

/// True when the error is PostgreSQL rejecting a row under a row-level
/// security policy (SQLSTATE 42501 raised by the policy check).
pub(crate) fn is_row_security_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => {
            db.code().as_deref() == Some("42501") && db.message().contains("row-level security")
        }
        _ => false,
    }
}

/// True when the error is a unique-constraint violation on the named index.
pub(crate) fn is_unique_violation_on(err: &sqlx::Error, constraint: &str) -> bool {
    match err {
        sqlx::Error::Database(db) => {
            db.code().as_deref() == Some("23505") && db.constraint() == Some(constraint)
        }
        _ => false,
    }
}
