//! Story 66.6 — the one transaction that gives a WorkOS user a workspace.
//!
//! Every write path first takes the user lock (see
//! [`workos_sync`](crate::repositories::workos_sync) for the lock order) and
//! then looks the operator up again, so concurrent calls produce one workspace.
//! Operators are found by `workos_user_id` only, never by email.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::repositories::billing::BillingRepo;
use crate::repositories::org_entitlements::upsert_in_tx;
use crate::repositories::org_scope::is_unique_violation_on;
use crate::repositories::workos_sync;
use crate::Error;

/// The outbox event type written for every self-created workspace.
pub const WORKSPACE_PROVISIONED_EVENT: &str = "workspace.provisioned";

/// The WorkOS user a new operator row is created for.
#[derive(Debug, Clone, Copy)]
pub struct WorkosPerson<'a> {
    pub workos_user_id: &'a str,
    pub email: &'a str,
    pub display_name: Option<&'a str>,
}

/// A workspace to create.
#[derive(Debug, Clone, Copy)]
pub struct NewWorkspace<'a> {
    pub slug: &'a str,
    pub name: &'a str,
    pub workos_org_id: &'a str,
    /// One-time free-trial grant, in quarter credits.
    pub trial_credits_qcr: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionOutcome {
    /// The rows were written and committed.
    Written,
    /// The operator already belongs to an organization; nothing was written.
    AlreadyMember,
    /// The operator is deactivated; nothing was written.
    Deactivated,
    /// The operator lost every membership, or the user's earlier workspace is
    /// no longer theirs; nothing was written.
    Removed,
}

/// One membership of an operator.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WorkspaceMembership {
    pub org_id: Uuid,
    pub slug: String,
    pub workos_org_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceProvisioningRepo<'a> {
    pool: &'a PgPool,
}

/// What recording a WorkOS user deletion changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeletedUserOutcome {
    /// Whether this call wrote the tombstone or found it already there.
    pub tombstone: Tombstone,
    /// The operator mapped to the user, active or not. `None` when no operator
    /// is mapped.
    pub operator: Option<Uuid>,
    /// The operator mapped to the user that this call deactivated. `None` when
    /// no operator is mapped or it was deactivated before.
    pub deactivated_operator: Option<Uuid>,
}

/// Whether a tombstone was written by this call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tombstone {
    /// This call wrote the tombstone.
    Recorded,
    /// An earlier call wrote it; its deletion time is kept.
    AlreadyPresent,
}

/// Lock the WorkOS user for the rest of the transaction, then report why no
/// operator may be created for them, if one already exists or the user was
/// deleted.
async fn lock_user(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
) -> Result<Option<ProvisionOutcome>, Error> {
    workos_sync::lock_user(tx, workos_user_id).await?;
    let existing: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT id, deactivated_at IS NOT NULL FROM operators WHERE workos_user_id = $1",
    )
    .bind(workos_user_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((operator_id, deactivated)) = existing else {
        // A user deleted in WorkOS before any operator was mapped to them.
        let deleted = workos_sync::is_deleted_user(&mut **tx, workos_user_id).await?;
        return Ok(deleted.then_some(ProvisionOutcome::Deactivated));
    };
    if deactivated {
        return Ok(Some(ProvisionOutcome::Deactivated));
    }
    let member: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM operator_member_orgs($1))")
        .bind(operator_id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(Some(if member {
        ProvisionOutcome::AlreadyMember
    } else {
        ProvisionOutcome::Removed
    }))
}

/// `login` is derived from the WorkOS user id, so an operator that shares the
/// email address is neither reused nor collided with.
async fn insert_operator(
    tx: &mut Transaction<'_, Postgres>,
    person: WorkosPerson<'_>,
) -> Result<Uuid, Error> {
    Ok(sqlx::query_scalar(
        "INSERT INTO operators (login, email, display_name, workos_user_id, email_verified_at) \
         VALUES ('workos:' || $1, $2, $3, $1, now()) RETURNING id",
    )
    .bind(person.workos_user_id)
    .bind(person.email)
    .bind(person.display_name)
    .fetch_one(&mut **tx)
    .await?)
}

/// Scope the transaction to `org_id` and add the membership.
async fn insert_membership(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    operator_id: Uuid,
    role: &str,
) -> Result<(), Error> {
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org_id.to_string())
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) \
         VALUES ($1, $2, $3::org_role)",
    )
    .bind(operator_id)
    .bind(org_id)
    .bind(role)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl<'a> WorkspaceProvisioningRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// The operator's membership in `preferred` when they have one, else their
    /// oldest organization.
    pub async fn membership(
        &self,
        operator_id: Uuid,
        preferred_workos_org_id: Option<&str>,
    ) -> Result<Option<WorkspaceMembership>, Error> {
        Ok(sqlx::query_as(
            "SELECT o.id AS org_id, o.slug, o.workos_org_id \
             FROM operator_member_orgs($1) m JOIN organizations o ON o.id = m.org_id \
             ORDER BY (o.workos_org_id IS NOT DISTINCT FROM $2 AND $2 IS NOT NULL) DESC, \
                      o.created_at, o.id \
             LIMIT 1",
        )
        .bind(operator_id)
        .bind(preferred_workos_org_id)
        .fetch_optional(self.pool)
        .await?)
    }

    /// Create the organization, operator, owner membership, Free entitlement,
    /// trial grant and outbox event, or nothing.
    pub async fn create_workspace(
        &self,
        person: WorkosPerson<'_>,
        workspace: NewWorkspace<'_>,
    ) -> Result<ProvisionOutcome, Error> {
        let mut tx = self.pool.begin().await?;
        if let Some(outcome) = lock_user(&mut tx, person.workos_user_id).await? {
            return Ok(outcome);
        }
        let org_id: Uuid = match sqlx::query_scalar(
            "INSERT INTO organizations (slug, name, workos_org_id) VALUES ($1, $2, $3) \
             RETURNING id",
        )
        .bind(workspace.slug)
        .bind(workspace.name)
        .bind(workspace.workos_org_id)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(id) => id,
            // The WorkOS organization already belongs to a workspace this user
            // is not in.
            Err(e) if is_unique_violation_on(&e, "organizations_workos_org_id_key") => {
                return Ok(ProvisionOutcome::Removed)
            }
            Err(e) => return Err(e.into()),
        };
        let operator_id = insert_operator(&mut tx, person).await?;
        insert_membership(&mut tx, org_id, operator_id, "owner").await?;
        upsert_in_tx(&mut tx, org_id, "free", 0, None, None).await?;
        BillingRepo::new(self.pool)
            .grant_trial_credits_in_tx(&mut tx, org_id, workspace.trial_credits_qcr)
            .await?;
        let event = sqlx::query(
            "INSERT INTO workspace_provisioning_events \
             (org_id, operator_id, workos_user_id, event_type) VALUES ($1, $2, $3, $4)",
        )
        .bind(org_id)
        .bind(operator_id)
        .bind(person.workos_user_id)
        .bind(WORKSPACE_PROVISIONED_EVENT)
        .execute(&mut *tx)
        .await;
        match event {
            Ok(_) => {}
            Err(e)
                if is_unique_violation_on(
                    &e,
                    "workspace_provisioning_events_workos_user_id_key",
                ) =>
            {
                return Ok(ProvisionOutcome::Removed)
            }
            Err(e) => return Err(e.into()),
        }
        tx.commit().await?;
        Ok(ProvisionOutcome::Written)
    }

    /// Create the operator and its memberships in inviting organizations.
    /// Roles are Anseo role slugs.
    pub async fn join_organizations(
        &self,
        person: WorkosPerson<'_>,
        memberships: &[(Uuid, String)],
    ) -> Result<ProvisionOutcome, Error> {
        let mut tx = self.pool.begin().await?;
        if let Some(outcome) = lock_user(&mut tx, person.workos_user_id).await? {
            return Ok(outcome);
        }
        let operator_id = insert_operator(&mut tx, person).await?;
        for (org_id, role) in memberships {
            insert_membership(&mut tx, *org_id, operator_id, role).await?;
        }
        tx.commit().await?;
        Ok(ProvisionOutcome::Written)
    }
}

/// Record that a WorkOS user was deleted, inside the caller's transaction.
/// The WorkOS webhook receiver runs this for every `user.deleted`, whether or
/// not an operator is mapped to the user id. It is the only code that
/// deactivates an operator because its WorkOS user was deleted.
///
/// It takes the user lock, so it must be the first lock the transaction takes
/// (see [`workos_sync`]). It then writes the tombstone
/// (`workos_deleted_users`: the WorkOS user id and the time of the first
/// recording) and sets `deactivated_at` on an operator mapped to the user id
/// that is still active. Memberships and roles are left as they are, and an
/// earlier deactivation time is kept.
///
/// Because of the lock, a concurrent provisioning either commits first and has
/// its operator deactivated here, or waits and then finds the tombstone and
/// writes nothing. Idempotent: a repeat reports [`Tombstone::AlreadyPresent`]
/// and deactivates nothing. Nothing is final until the caller commits.
pub async fn record_deleted_user_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
) -> Result<DeletedUserOutcome, Error> {
    workos_sync::lock_user(tx, workos_user_id).await?;
    let recorded = sqlx::query(
        "INSERT INTO workos_deleted_users (workos_user_id) VALUES ($1) \
         ON CONFLICT (workos_user_id) DO NOTHING",
    )
    .bind(workos_user_id)
    .execute(&mut **tx)
    .await?
    .rows_affected()
        > 0;
    let deactivated_operator: Option<Uuid> = sqlx::query_scalar(
        "UPDATE operators SET deactivated_at = now() \
         WHERE workos_user_id = $1 AND deactivated_at IS NULL RETURNING id",
    )
    .bind(workos_user_id)
    .fetch_optional(&mut **tx)
    .await?;
    let operator = match deactivated_operator {
        Some(id) => Some(id),
        None => {
            sqlx::query_scalar("SELECT id FROM operators WHERE workos_user_id = $1")
                .bind(workos_user_id)
                .fetch_optional(&mut **tx)
                .await?
        }
    };
    Ok(DeletedUserOutcome {
        tombstone: if recorded {
            Tombstone::Recorded
        } else {
            Tombstone::AlreadyPresent
        },
        operator,
        deactivated_operator,
    })
}

impl WorkspaceProvisioningRepo<'_> {
    /// [`record_deleted_user_in_tx`] in a transaction of its own.
    pub async fn record_deleted_user(
        &self,
        workos_user_id: &str,
    ) -> Result<DeletedUserOutcome, Error> {
        let mut tx = self.pool.begin().await?;
        let outcome = record_deleted_user_in_tx(&mut tx, workos_user_id).await?;
        tx.commit().await?;
        Ok(outcome)
    }
}
