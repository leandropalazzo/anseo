//! Story 66.3 — WorkOS membership state and the role derived from it.
//!
//! The webhook receiver and the worker sweep both go through this module, so
//! the rule cannot differ between them:
//!
//! 1. [`record_event`] keeps one row per WorkOS membership id: the event that
//!    ranks highest among those received for that id. The ranking is a total
//!    order on the stored values (`role_slug`, `active`, `deleted`,
//!    `last_event_at`), compared in this sequence:
//!
//!    | Step | Compared | The higher one |
//!    |---|---|---|
//!    | 1 | Class | A deletion, then an event that informs the role (not active, or active with a known role), then one that does not (active with an unknown or missing role slug) |
//!    | 2 | Event time | The later one. Between two deletions, the earlier one |
//!    | 3 | Status | Not active |
//!    | 4 | Role | The one later in [`KNOWN_ROLES`]. A slug that is not in the list, or a missing one, is below all of them |
//!    | 5 | Slug text | A slug over a missing one, then the greater in byte order |
//!
//!    So a deletion is final for its membership id, and an event that does not
//!    inform the role is stored only while nothing else is known about that
//!    membership: it never replaces or outdates an event that does. An event
//!    that is equal to the stored row in all four values writes nothing.
//!    Event times are compared as Postgres stores them, in microseconds.
//! 2. [`apply_role`] sets `operator_org_roles` from the stored rows alone, never
//!    from the event being handled. A deleted membership also removes the
//!    member's brand grants, once per membership id, whatever else is stored.
//!
//! The four stored values of a membership id, and so the role and the grants,
//! depend on which events were received for it and not on the order in which
//! they arrived. The other columns are outside this statement:
//! `workos_user_id` and `workos_org_id` are written by the first event of a
//! membership id and never change (in WorkOS a membership belongs to one user
//! and one organization), and `received_at` and `applied_at` are bookkeeping
//! for the worker sweep.
//!
//! The table comment in migration `20261229038000` is older than this rule.
//! What holds: the row is the highest-ranked event, which is not always the
//! latest one (a later event with an unknown slug does not replace an event
//! that informs the role, and the earliest deletion is kept); the receiver
//! sets `received_at` on every row of the member, not only on the event's own
//! row; and `applied_at` is written here, by the receiver and by the worker
//! alike, when the rows were last applied to `operator_org_roles`.

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// The WorkOS role slugs that name an Anseo role (`org_role`).
///
/// The order is a chosen one and is used only to break ties in
/// [`record_event`] (step 4 of the ranking): the slug later in the list wins.
/// Between two of the five, `owner` loses every such tie and `viewer` wins
/// every one, but the list is not a ranking by privilege: `operator` and
/// `billing` have different rights, and neither includes the other.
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
    /// Whether the event says anything about the member's role. Only an event
    /// that is not a deletion, for an active membership with an unknown (or
    /// missing) role slug, does not.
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

/// The sort key of a membership row, as an SQL row value over the columns of
/// `row` (`m`, the stored row, or `EXCLUDED`, the event). `$8` is
/// [`KNOWN_ROLES`]. Every element is non-null, and two rows have the same key
/// only when `role_slug`, `active`, `deleted` and `last_event_at` are all
/// equal, so the comparison is a total order. The module doc describes it.
/// `EXTRACT(EPOCH ...)` is exact here: it is `numeric` with microseconds on
/// Postgres 14 and later, and the deployments are pinned to Postgres 16.
fn sort_key(row: &str) -> String {
    format!(
        "ROW(CASE WHEN {row}.deleted THEN 2 \
                  WHEN NOT {row}.active \
                       OR array_position($8::text[], {row}.role_slug) IS NOT NULL THEN 1 \
                  ELSE 0 END, \
             CASE WHEN {row}.deleted THEN -EXTRACT(EPOCH FROM {row}.last_event_at) \
                  ELSE EXTRACT(EPOCH FROM {row}.last_event_at) END, \
             NOT {row}.active, \
             COALESCE(array_position($8::text[], {row}.role_slug), 0), \
             {row}.role_slug IS NOT NULL, \
             COALESCE({row}.role_slug, '') COLLATE \"C\")"
    )
}

/// Fold one event into the stored row of its membership id: the event replaces
/// the row when it ranks strictly higher, and writes nothing otherwise. The
/// ranking, in this sequence (the module doc has the table):
///
/// 1. A deletion is above an event that informs the role
///    ([`MembershipEvent::informs_role`]), which is above one that does not.
///    So nothing but another deletion replaces a deletion, and an informing
///    event replaces a non-informing one whatever the two event times are.
/// 2. The later event time wins. Between two deletions the earlier one wins:
///    a membership id is deleted once, so the first deletion is kept and a
///    later one adds nothing.
/// 3. At the same event time, not active wins over active.
/// 4. Then the role later in [`KNOWN_ROLES`] wins; a slug that is not in the
///    list, or a missing one, is below all of them.
/// 5. Then a slug wins over a missing one, and the greater slug in byte order.
///
/// An event equal to the stored row in role slug, status, deletion and event
/// time changes nothing, whatever its event id is.
///
/// A row that changes is marked as not applied (`applied_at` is cleared), with
/// one exception: when a deletion replaces a deletion, `applied_at` stays as
/// it is. [`apply_role`] removes the brand grants for a deleted row that is
/// not applied, so this is how a membership id removes them exactly once, and
/// the role does not depend on which deletion is stored.
pub async fn record_event(
    tx: &mut Transaction<'_, Postgres>,
    event: &MembershipEvent<'_>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        "INSERT INTO workos_memberships AS m \
             (membership_id, workos_user_id, workos_org_id, role_slug, active, deleted, last_event_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (membership_id) DO UPDATE SET \
             role_slug = EXCLUDED.role_slug, active = EXCLUDED.active, \
             deleted = EXCLUDED.deleted, last_event_at = EXCLUDED.last_event_at, \
             applied_at = CASE WHEN m.deleted THEN m.applied_at END \
         WHERE {new} > {stored}",
        new = sort_key("EXCLUDED"),
        stored = sort_key("m"),
    );
    sqlx::query(&sql)
        .bind(event.membership_id)
        .bind(event.workos_user_id)
        .bind(event.workos_org_id)
        .bind(event.role_slug)
        .bind(event.active)
        .bind(event.deleted)
        .bind(event.at)
        .bind(&KNOWN_ROLES[..])
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// What the stored memberships of one member of one organization say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleDecision {
    /// The role of the first active membership with a known role, in the
    /// order [`apply_role`] reads them: newest event first, and at the same
    /// event time the lower membership id first.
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

/// The decision for `memberships`, in the order they are given ([`apply_role`]
/// gives them newest event first). An active membership with an unknown role
/// slug takes no part in it.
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
/// them, including when the re-add was delivered first. This happens once per
/// membership id: [`record_event`] does not mark a deleted row as not applied
/// again. A suspended membership keeps its grants.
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
