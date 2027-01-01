//! Story 66.6 — the one transaction that gives a WorkOS user a workspace.
//!
//! Every write path first takes the user lock (see
//! [`workos_sync`](crate::repositories::workos_sync) for the lock order) and
//! then looks the operator up again, so concurrent calls produce one workspace.
//! Operators are found by `workos_user_id` only, never by email.
//!
//! ## Roles come from the shared membership rule
//!
//! Provisioning never writes `operator_org_roles` itself. It hands each WorkOS
//! membership it read from the WorkOS API to
//! [`workos_memberships::receive_event`], exactly as the webhook receiver hands
//! over an event, and the role is then whatever the stored memberships say
//! ([`record_membership`]). So a membership event that was stored before the
//! workspace existed, one that arrives later and the worker sweep all meet the
//! same stored rows, and no order of them gives a different role.
//!
//! The time of that state is [`NewWorkspace::seen_at`] minus
//! [`SEEN_AT_SAFETY_MARGIN_SECS`]. `seen_at` is the API clock, read before the
//! WorkOS API was read. This code takes it that whatever WorkOS answers after
//! that moment includes every change made before it. So an event created
//! before the state time is older than the state and loses against it. An
//! event created after it is kept as newer. That is the safe side: the
//! current time would make a real change that WorkOS made during the request
//! look old, and it would be lost for good.
//!
//! The price: a stale event created after the state time (during the request,
//! or within the margin before it) wins against the state, although WorkOS
//! had already changed the membership again before the read. For a user who
//! joins an organization, the role of that stale event is written. It can be
//! a HIGHER role than the one WorkOS shows now (WorkOS lowered `admin` to
//! `viewer` 10 seconds before the join, the `admin` event has arrived and the
//! `viewer` event has not: the user gets `admin`). The later event replaces
//! the stale one when it arrives. If WorkOS never sends it, the stale role
//! stays until the membership changes in WorkOS again. For the creator of a
//! workspace, a stale event that is already stored stops the write
//! ([`ProvisionOutcome::Superseded`]). A stale event that arrives after the
//! commit, for a creator or for a joined user, is applied like any newer
//! event, until the later event arrives.
//!
//! Assumptions of this rule that are NOT verified against the real WorkOS
//! API: an answer of the API includes every change made before the request;
//! an event shows the membership as it was at the event's `created_at`; and
//! WorkOS sends a later event for every later change of a membership.
//!
//! ## Two clocks
//!
//! `seen_at` comes from the clock of the API host. Event times come from the
//! clock of WorkOS. The rule above compares the two, so it is only as good as
//! their agreement. The API host must run a synchronized clock (for example
//! NTP).
//!
//! - **API clock ahead of WorkOS.** The state gets a time that is too late. A
//!   real change that WorkOS makes shortly after the read (a suspension, a
//!   lower role) then looks older than the state and is ignored. If WorkOS
//!   sends no later event for that membership, the user keeps the old role.
//!   The margin covers a difference up to its own size; a larger one is not
//!   covered. A deletion is never affected: it wins at any time.
//! - **API clock behind WorkOS.** The state gets a time that is too early. A
//!   stale event can win until the later event arrives, or a request answers
//!   503 ([`ProvisionOutcome::Superseded`]) for as long as its state time is
//!   not later than the stored event: until the API clock is more than the
//!   margin (30 seconds) past the time of that event. No change is lost.
//!
//! A workspace is committed only with its creator as `owner`, and an operator
//! is created only with at least one role. When the stored memberships say
//! otherwise (an event newer than the state time, which is `seen_at` minus
//! the margin, changed or removed the membership), nothing is written
//! ([`ProvisionOutcome::Superseded`]) and the next request reads WorkOS
//! again.

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::repositories::billing::BillingRepo;
use crate::repositories::org_entitlements::upsert_in_tx;
use crate::repositories::org_scope::is_unique_violation_on;
use crate::repositories::workos_memberships::{self, MembershipEvent, RoleWrite};
use crate::repositories::workos_sync;
use crate::Error;

/// The role of the user who creates a workspace.
const OWNER: &str = "owner";

/// Seconds subtracted from [`NewWorkspace::seen_at`] to get the time of the
/// membership state that provisioning stores (the module doc has the rule).
///
/// It is a chosen margin, not a measured one: this repository knows nothing
/// about how far the clock of WorkOS and the clock of an API host differ in
/// practice. Both effects of its size:
///
/// - **Larger.** An event that WorkOS created up to this many seconds before
///   the read counts as newer than the state. If it is stale (WorkOS changed
///   the membership again before the read), it wins until the later event
///   arrives: a joining user gets its role, also when that role is higher
///   than the one WorkOS shows now, and a request to create a workspace that
///   meets it stored answers 503 until the API clock is more than this many
///   seconds past the time of the event.
/// - **Smaller.** A real change made in WorkOS just after the read is lost
///   when the API clock is ahead of the WorkOS clock by more than this.
///
/// 30 seconds: half of the 60 seconds of clock difference the access-token
/// check already accepts (`CLOCK_SKEW_SECS` in `anseo-authn`), and less than
/// the minute in which the per-user attempt limit gives one attempt back, so
/// a retry after a 503 caused by the margin can succeed.
pub const SEEN_AT_SAFETY_MARGIN_SECS: i64 = 30;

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
    /// The id of the user's WorkOS membership in that organization. The
    /// caller passes it only when an answer of the WorkOS API showed it as an
    /// active membership of this user in this organization with the role
    /// `owner`.
    pub owner_membership_id: &'a str,
    /// The API clock before the WorkOS API was read for that membership. The
    /// state is stored with this time minus [`SEEN_AT_SAFETY_MARGIN_SECS`]
    /// (the module doc says why it is not the current time).
    pub seen_at: DateTime<Utc>,
    /// One-time free-trial grant, in quarter credits.
    pub trial_credits_qcr: i32,
}

/// An active WorkOS membership of the user, as the WorkOS API reported it.
#[derive(Debug, Clone, Copy)]
pub struct SeenMembership<'a> {
    pub membership_id: &'a str,
    pub workos_org_id: &'a str,
    /// The role slug WorkOS reported. Only an Anseo role gives a role.
    pub role: &'a str,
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
    /// The membership events stored for the user are newer than what this
    /// request read from WorkOS and do not give the role it was about to
    /// write; nothing was written. A new request reads WorkOS again.
    Superseded,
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

/// Hand one membership read from the WorkOS API to the shared membership rule,
/// as an event of the time `seen_at` minus [`SEEN_AT_SAFETY_MARGIN_SECS`], and
/// return the role the member has afterwards. This is the only place that
/// applies the margin, for a new workspace and for a join alike. `None`: the
/// stored memberships give no role (a newer event removed the membership, or
/// the organization is not mapped).
///
/// The caller holds the user lock and has written the operator and, for a new
/// workspace, the organization. [`workos_memberships::receive_event`] takes
/// the membership lock under it, stores the state, applies every stored
/// membership of the member and leaves the transaction scoped to the
/// organization. A user with a tombstone never gets here: [`lock_user`]
/// refuses them first.
async fn record_membership(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
    seen: SeenMembership<'_>,
    seen_at: DateTime<Utc>,
) -> Result<Option<String>, Error> {
    let event = MembershipEvent {
        membership_id: seen.membership_id,
        workos_user_id,
        workos_org_id: seen.workos_org_id,
        role_slug: Some(seen.role),
        active: true,
        deleted: false,
        at: seen_at - Duration::seconds(SEEN_AT_SAFETY_MARGIN_SECS),
    };
    let member = workos_memberships::receive_event(tx, &event).await?;
    Ok(member.and_then(|member| match member.role.write {
        RoleWrite::Set(role) => Some(role),
        RoleWrite::Delete | RoleWrite::Leave => None,
    }))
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
    /// trial grant and outbox event, or nothing. The owner role is written by
    /// the shared membership rule ([`record_membership`]); when that rule does
    /// not give `owner`, nothing is written.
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
        let owner = SeenMembership {
            membership_id: workspace.owner_membership_id,
            workos_org_id: workspace.workos_org_id,
            role: OWNER,
        };
        let role =
            record_membership(&mut tx, person.workos_user_id, owner, workspace.seen_at).await?;
        if role.as_deref() != Some(OWNER) {
            return Ok(ProvisionOutcome::Superseded);
        }
        // The transaction is scoped to the new organization from here on.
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

    /// Create the operator and its roles in the inviting organizations, from
    /// the active WorkOS memberships the WorkOS API reported after `seen_at`
    /// (the API clock before the read).
    /// Each role is written by the shared membership rule
    /// ([`record_membership`]). When no membership gives a role, nothing is
    /// written.
    pub async fn join_organizations(
        &self,
        person: WorkosPerson<'_>,
        memberships: &[SeenMembership<'_>],
        seen_at: DateTime<Utc>,
    ) -> Result<ProvisionOutcome, Error> {
        let mut tx = self.pool.begin().await?;
        if let Some(outcome) = lock_user(&mut tx, person.workos_user_id).await? {
            return Ok(outcome);
        }
        insert_operator(&mut tx, person).await?;
        let mut joined = false;
        for seen in memberships {
            // Each call scopes the transaction to its own organization.
            joined |= record_membership(&mut tx, person.workos_user_id, *seen, seen_at)
                .await?
                .is_some();
        }
        if !joined {
            return Ok(ProvisionOutcome::Superseded);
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
    /// Why no workspace can be written for the user, read under the user lock:
    /// what [`Self::create_workspace`] answers before it writes anything. A
    /// user with no operator and no tombstone is [`ProvisionOutcome::Removed`]
    /// here. The route asks in two cases. A workspace is bound to the user's
    /// WorkOS organization already: it answers from the outcome. Or the
    /// request stops before the locked write: it then looks only for
    /// [`ProvisionOutcome::Deactivated`].
    pub async fn standing(&self, workos_user_id: &str) -> Result<ProvisionOutcome, Error> {
        let mut tx = self.pool.begin().await?;
        let standing = lock_user(&mut tx, workos_user_id).await?;
        Ok(standing.unwrap_or(ProvisionOutcome::Removed))
    }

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
