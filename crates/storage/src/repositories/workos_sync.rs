//! The user lock and the tombstone read: what every path that brings WorkOS
//! users and memberships into Anseo takes first. The paths are workspace
//! provisioning, the WorkOS webhook receiver and the worker's membership sweep.
//! The membership rule itself (the stored state, the role, the brand grants,
//! the list of known roles) is
//! [`workos_memberships`](crate::repositories::workos_memberships), and only
//! there.
//!
//! # Lock order
//!
//! Two transaction-scoped advisory locks exist:
//!
//! 1. the **user lock** ([`lock_user`]), keyed on the WorkOS user id. It
//!    serializes everything that creates an operator for the user, records
//!    that the user was deleted, or applies one of the user's memberships;
//! 2. the **membership lock**
//!    ([`lock_member`](crate::repositories::workos_memberships::lock_member)),
//!    keyed on the WorkOS user id and the WorkOS organization id. It
//!    serializes the changes to one member of one organization.
//!
//! A transaction takes the user lock first and only then membership locks of
//! that same user. It never takes the lock of a second user. Both locks can be
//! taken again by the transaction that holds them, so a function that takes
//! the user lock may be called under it.
//!
//! Product code takes the membership lock in one place only, behind
//! [`receive_event`](crate::repositories::workos_memberships::receive_event)
//! and [`apply_stored`](crate::repositories::workos_memberships::apply_stored),
//! and that place takes the user lock first. The webhook receiver and the
//! worker sweep call it once per transaction.
//! [`record_deleted_user_in_tx`](crate::repositories::workspace_provisioning::record_deleted_user_in_tx)
//! takes the user lock alone. Provisioning takes the user lock at the start of
//! its transaction and then calls `receive_event` once per organization, so it
//! can hold several membership locks, all of the one user whose user lock it
//! holds.
//!
//! Every holder of a membership lock of a user therefore holds that user's
//! user lock. Two transactions can only wait for each other on locks of the
//! same user, and the one that holds the user lock never waits for the other.
//! A cycle of waiters is impossible.

use sqlx::{PgExecutor, Postgres, Transaction};

/// Take the user lock for the rest of the transaction.
pub async fn lock_user(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 66006))")
        .bind(workos_user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Whether the WorkOS user was deleted (`workos_deleted_users` holds a
/// tombstone). Final only when read under the user lock.
pub async fn is_deleted_user<'e>(
    executor: impl PgExecutor<'e>,
    workos_user_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workos_deleted_users WHERE workos_user_id = $1)",
    )
    .bind(workos_user_id)
    .fetch_one(executor)
    .await
}
