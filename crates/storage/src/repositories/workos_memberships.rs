//! Story 66.3 — WorkOS membership state and the role derived from it.
//!
//! The webhook receiver and the worker sweep both go through this module, so
//! the rule cannot differ between them:
//!
//! 1. [`record_event`] keeps, per WorkOS membership, the newest event that says
//!    something about the role: a deletion (final), a membership that is not
//!    active, or an active membership with a known role. An active membership
//!    whose role slug is not an Anseo role says nothing about the role. It is
//!    stored only while nothing else is known about that membership, and it
//!    never replaces or outdates an event that does say something.
//! 2. [`apply_role`] sets `operator_org_roles` from the stored rows alone, never
//!    from the event being handled. A deletion also removes the member's brand
//!    grants, once, whatever else is stored.
//!
//! The stored rows, and so the role and the grants, depend on which events were
//! received and not on the order in which they arrived.

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// The WorkOS role slugs that name an Anseo role (`org_role`), from the most
/// to the least privileged. The order only settles two different roles for one
/// membership that carry the same event time: the less privileged one wins.
pub const KNOWN_ROLES: [&str; 5] = ["owner", "admin", "operator", "billing", "viewer"];

pub fn is_known_role(slug: &str) -> bool {
    KNOWN_ROLES.contains(&slug)
}

/// One `organization_membership.*` event.
#[derive(Debug, Clone, Copy)]
pub struct MembershipEvent<'a> {
    pub membership_id: &'a str,
    pub workos_user_id: &'a str,
    pub workos_org_id: &'a str,
    /// As WorkOS sent it.
    pub role_slug: Option<&'a str>,
    /// The membership exists and its status is `active`.
    pub active: bool,
    pub deleted: bool,
    /// When WorkOS created the event.
    pub at: DateTime<Utc>,
}

impl MembershipEvent<'_> {
    /// Whether the event says anything about the member's role. Only an active
    /// membership with an unknown (or missing) role slug does not.
    pub fn informs_role(&self) -> bool {
        self.deleted || !self.active || self.role_slug.is_some_and(is_known_role)
    }
}

/// Serialise every change to one member of one organization for the rest of
/// the transaction.
pub async fn lock_member(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
    workos_org_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 663))")
        .bind(format!("{workos_user_id}:{workos_org_id}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Fold one event into the stored state of its membership.
///
/// - A deletion is final: nothing replaces it.
/// - Among events that inform the role, the newer one wins. At the same event
///   time a membership that is not active wins, then the less privileged role.
/// - An event that does not inform the role is stored only when the row holds
///   no informing event (and then the newer one is kept, for the warning). An
///   informing event replaces such a row whatever the two event times are.
///
/// A row that changes is marked as not applied (`applied_at` is cleared), which
/// is how [`apply_role`] sees a deletion exactly once.
pub async fn record_event(
    tx: &mut Transaction<'_, Postgres>,
    event: &MembershipEvent<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO workos_memberships AS m \
             (membership_id, workos_user_id, workos_org_id, role_slug, active, deleted, last_event_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (membership_id) DO UPDATE SET \
             role_slug = EXCLUDED.role_slug, active = EXCLUDED.active, \
             deleted = EXCLUDED.deleted, last_event_at = EXCLUDED.last_event_at, \
             applied_at = NULL \
         WHERE NOT m.deleted AND (EXCLUDED.deleted OR CASE \
             WHEN m.active AND NOT COALESCE(m.role_slug = ANY ($9::text[]), FALSE) \
                 THEN $8 OR EXCLUDED.last_event_at > m.last_event_at \
             WHEN NOT $8 THEN FALSE \
             WHEN EXCLUDED.last_event_at <> m.last_event_at \
                 THEN EXCLUDED.last_event_at > m.last_event_at \
             WHEN m.active AND EXCLUDED.active \
                 THEN array_position($9::text[], EXCLUDED.role_slug) \
                    > array_position($9::text[], m.role_slug) \
             ELSE NOT EXCLUDED.active END)",
    )
    .bind(event.membership_id)
    .bind(event.workos_user_id)
    .bind(event.workos_org_id)
    .bind(event.role_slug)
    .bind(event.active)
    .bind(event.deleted)
    .bind(event.at)
    .bind(event.informs_role())
    .bind(&KNOWN_ROLES[..])
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// What the stored memberships of one member of one organization say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleDecision {
    /// The newest active membership with a known role.
    Grant(String),
    /// No active membership has a known role, and at least one membership was
    /// deleted or is not active.
    Remove,
    /// Nothing but unknown role slugs is known: no information, so the role
    /// the member has (or does not have) stays as it is.
    Keep,
}

/// A stored membership, as [`decide`] sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMembership {
    pub role_slug: Option<String>,
    pub active: bool,
    pub deleted: bool,
}

impl StoredMembership {
    fn grants(&self) -> Option<&str> {
        let live = self.active && !self.deleted;
        self.role_slug
            .as_deref()
            .filter(|slug| live && is_known_role(slug))
    }

    fn unknown_role(&self) -> bool {
        self.active && !self.deleted && self.grants().is_none()
    }
}

/// The decision for `memberships`, ordered newest event first. An active
/// membership with an unknown role slug takes no part in it.
pub fn decide(memberships: &[StoredMembership]) -> RoleDecision {
    if let Some(role) = memberships.iter().find_map(StoredMembership::grants) {
        return RoleDecision::Grant(role.to_string());
    }
    if memberships.iter().any(|m| m.deleted || !m.active) {
        return RoleDecision::Remove;
    }
    RoleDecision::Keep
}

/// The result of [`apply_role`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleSync {
    pub decision: RoleDecision,
    /// Role slugs of active memberships that are not Anseo roles (empty text
    /// for a membership without a role). They were not applied.
    pub unknown_roles: Vec<String>,
}

/// Set the member's `operator_org_roles` row from the stored memberships, and
/// mark them applied. Scopes `tx` to `org_id`. Call it under [`lock_member`].
///
/// A deleted membership that has not been applied yet also removes the
/// member's brand grants: the member left, so a later re-add starts without
/// them, including when the re-add was delivered first. A suspended membership
/// keeps its grants.
pub async fn apply_role(
    tx: &mut Transaction<'_, Postgres>,
    workos_user_id: &str,
    workos_org_id: &str,
    operator_id: Uuid,
    org_id: Uuid,
) -> Result<RoleSync, sqlx::Error> {
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org_id.to_string())
        .execute(&mut **tx)
        .await?;
    let rows: Vec<(Option<String>, bool, bool)> = sqlx::query_as(
        "SELECT role_slug, active, deleted FROM workos_memberships \
         WHERE workos_user_id = $1 AND workos_org_id = $2 \
         ORDER BY last_event_at DESC, membership_id",
    )
    .bind(workos_user_id)
    .bind(workos_org_id)
    .fetch_all(&mut **tx)
    .await?;
    let memberships: Vec<StoredMembership> = rows
        .into_iter()
        .map(|(role_slug, active, deleted)| StoredMembership {
            role_slug,
            active,
            deleted,
        })
        .collect();
    let decision = decide(&memberships);
    match &decision {
        RoleDecision::Grant(role) => {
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
        }
        RoleDecision::Remove => {
            sqlx::query("DELETE FROM operator_org_roles WHERE operator_id = $1 AND org_id = $2")
                .bind(operator_id)
                .bind(org_id)
                .execute(&mut **tx)
                .await?;
        }
        RoleDecision::Keep => {}
    }
    let member_left: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workos_memberships \
             WHERE workos_user_id = $1 AND workos_org_id = $2 \
               AND deleted AND applied_at IS NULL)",
    )
    .bind(workos_user_id)
    .bind(workos_org_id)
    .fetch_one(&mut **tx)
    .await?;
    if member_left {
        sqlx::query("DELETE FROM brand_grants WHERE operator_id = $1 AND org_id = $2")
            .bind(operator_id)
            .bind(org_id)
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query(
        "UPDATE workos_memberships SET applied_at = now() \
         WHERE workos_user_id = $1 AND workos_org_id = $2",
    )
    .bind(workos_user_id)
    .bind(workos_org_id)
    .execute(&mut **tx)
    .await?;
    let unknown_roles = memberships
        .iter()
        .filter(|m| m.unknown_role())
        .map(|m| m.role_slug.clone().unwrap_or_default())
        .collect();
    Ok(RoleSync {
        decision,
        unknown_roles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: Option<&str>, active: bool, deleted: bool) -> StoredMembership {
        StoredMembership {
            role_slug: role.map(str::to_string),
            active,
            deleted,
        }
    }

    #[test]
    fn an_unknown_role_takes_no_part_in_the_decision() {
        let unknown = row(Some("contractor"), true, false);
        let no_role = row(None, true, false);
        assert_eq!(decide(&[]), RoleDecision::Keep);
        assert_eq!(
            decide(&[unknown.clone(), no_role.clone()]),
            RoleDecision::Keep
        );
        // Wherever the unknown rows sit, the rest decides.
        let owner = row(Some("owner"), true, false);
        let viewer = row(Some("viewer"), true, false);
        let suspended = row(Some("owner"), false, false);
        let deleted = row(Some("owner"), true, true);
        for (rest, expected) in [
            (vec![owner.clone()], RoleDecision::Grant("owner".into())),
            (
                vec![viewer.clone(), owner.clone()],
                RoleDecision::Grant("viewer".into()),
            ),
            (vec![deleted.clone()], RoleDecision::Remove),
            (vec![suspended.clone()], RoleDecision::Remove),
            (
                vec![suspended.clone(), deleted.clone()],
                RoleDecision::Remove,
            ),
            (
                vec![deleted.clone(), viewer.clone()],
                RoleDecision::Grant("viewer".into()),
            ),
        ] {
            assert_eq!(decide(&rest), expected);
            for at in 0..=rest.len() {
                let mut with_unknown = rest.clone();
                with_unknown.insert(at, unknown.clone());
                with_unknown.insert(at, no_role.clone());
                assert_eq!(decide(&with_unknown), expected, "{with_unknown:?}");
            }
        }
    }

    #[test]
    fn only_an_active_unknown_slug_does_not_inform_the_role() {
        let event = |role_slug, active, deleted| MembershipEvent {
            membership_id: "om_1",
            workos_user_id: "user_1",
            workos_org_id: "org_01",
            role_slug,
            active,
            deleted,
            at: Utc::now(),
        };
        assert!(!event(Some("contractor"), true, false).informs_role());
        assert!(!event(None, true, false).informs_role());
        assert!(event(Some("contractor"), false, false).informs_role());
        assert!(event(Some("contractor"), false, true).informs_role());
        for role in KNOWN_ROLES {
            assert!(event(Some(role), true, false).informs_role());
        }
    }
}
