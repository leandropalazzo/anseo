//! Rules shared by every path that brings WorkOS users and memberships into
//! Anseo: workspace provisioning, the WorkOS webhook receiver and the worker's
//! membership sweep.
//!
//! # Lock order
//!
//! Two transaction-scoped advisory locks exist:
//!
//! 1. the **user lock**, keyed on the WorkOS user id. It serializes everything
//!    that creates an operator for the user, records that the user was deleted,
//!    or applies one of the user's memberships;
//! 2. the **membership lock**, keyed on the WorkOS user id and the WorkOS
//!    organization id. It serializes the deliveries of one membership.
//!
//! A transaction that needs both takes the user lock first, then the
//! membership lock. The membership lock is only reachable through
//! [`lock_user_then_membership`], so no transaction can take them the other way
//! round, and none takes two user locks or two membership locks. A cycle of
//! waiters is therefore impossible.

use sqlx::{PgExecutor, Postgres, Transaction};
use uuid::Uuid;

/// The Anseo organization roles: the values of the `org_role` database type.
/// The only definition of a "known role" for a WorkOS role slug.
pub const ORG_ROLES: [&str; 5] = ["owner", "admin", "billing", "operator", "viewer"];

/// Whether `slug` names an Anseo organization role.
pub fn is_known_org_role(slug: &str) -> bool {
    ORG_ROLES.contains(&slug)
}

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

/// Take the user lock and then the membership lock, in that order, for the rest
/// of the transaction.
pub async fn lock_user_then_membership(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
    workos_org_id: &str,
) -> Result<(), sqlx::Error> {
    lock_user(tx, workos_user_id).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 663))")
        .bind(format!("{workos_user_id}:{workos_org_id}"))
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

/// What applying the stored memberships of one user in one organization did to
/// the operator's role there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipEffect {
    /// The role of the newest active membership was set.
    RoleSet,
    /// No active membership is left: the role was removed.
    RoleRemoved,
    /// The newest active membership has this slug, which is not an Anseo role
    /// (or it has none). Nothing was written: the member keeps the role they
    /// have, if any.
    UnknownRole(Option<String>),
    /// The WorkOS user was deleted. An active membership grants nothing and
    /// changes nothing.
    UserDeleted,
}

/// Set the operator's role in the organization from every membership state
/// stored for this user and organization.
///
/// The caller holds both locks ([`lock_user_then_membership`]) and has resolved
/// `operator_id` and `org_id` in this transaction. The transaction is scoped to
/// `org_id` from here on.
pub async fn apply_stored_membership(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
    workos_org_id: &str,
    operator_id: Uuid,
    org_id: Uuid,
) -> Result<MembershipEffect, sqlx::Error> {
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org_id.to_string())
        .execute(&mut **tx)
        .await?;
    // The newest active membership decides; `None` means there is none.
    let effective: Option<Option<String>> = sqlx::query_scalar(
        "SELECT role_slug FROM workos_memberships \
         WHERE workos_user_id = $1 AND workos_org_id = $2 AND active AND NOT deleted \
         ORDER BY last_event_at DESC, membership_id LIMIT 1",
    )
    .bind(workos_user_id)
    .bind(workos_org_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(role) = effective else {
        sqlx::query("DELETE FROM operator_org_roles WHERE operator_id = $1 AND org_id = $2")
            .bind(operator_id)
            .bind(org_id)
            .execute(&mut **tx)
            .await?;
        // Once the member is gone, a later re-add starts without the old brand
        // grants. A suspended membership keeps them.
        sqlx::query(
            "DELETE FROM brand_grants WHERE operator_id = $1 AND org_id = $2 \
             AND NOT EXISTS (SELECT 1 FROM workos_memberships \
                 WHERE workos_user_id = $3 AND workos_org_id = $4 AND NOT deleted)",
        )
        .bind(operator_id)
        .bind(org_id)
        .bind(workos_user_id)
        .bind(workos_org_id)
        .execute(&mut **tx)
        .await?;
        return Ok(MembershipEffect::RoleRemoved);
    };
    if is_deleted_user(&mut **tx, workos_user_id).await? {
        return Ok(MembershipEffect::UserDeleted);
    }
    if !role.as_deref().is_some_and(is_known_org_role) {
        return Ok(MembershipEffect::UnknownRole(role));
    }
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) \
         VALUES ($1, $2, $3::org_role) \
         ON CONFLICT (operator_id, org_id) DO UPDATE SET role = EXCLUDED.role",
    )
    .bind(operator_id)
    .bind(org_id)
    .bind(role)
    .execute(&mut **tx)
    .await?;
    Ok(MembershipEffect::RoleSet)
}
