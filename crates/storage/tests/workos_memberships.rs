//! Story 66.3 AC5 — the stored state of a WorkOS membership, and the decision
//! taken from it, depend on which events were received and not on their order.

use anseo_storage::repositories::workos_memberships::{
    decide, record_event, MembershipEvent, RoleDecision, StoredMembership, KNOWN_ROLES,
};
use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

/// The membership, the role slug, active, deleted, and the event time in
/// seconds after the scenario starts.
type Step = (&'static str, Option<&'static str>, bool, bool, i64);

/// Every order of `0..n`.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn extend(prefix: &mut Vec<usize>, n: usize, all: &mut Vec<Vec<usize>>) {
        if prefix.len() == n {
            all.push(prefix.clone());
            return;
        }
        for next in 0..n {
            if !prefix.contains(&next) {
                prefix.push(next);
                extend(prefix, n, all);
                prefix.pop();
            }
        }
    }
    let mut all = Vec::new();
    extend(&mut Vec::new(), n, &mut all);
    all
}

async fn store(pool: &PgPool, user: &str, step: &Step, start: DateTime<Utc>) {
    let (membership, role_slug, active, deleted, at) = *step;
    let mut tx = pool.begin().await.unwrap();
    record_event(
        &mut tx,
        &MembershipEvent {
            membership_id: &format!("{user}_{membership}"),
            workos_user_id: user,
            workos_org_id: "org_01",
            role_slug,
            active,
            deleted,
            at: start + Duration::seconds(at),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// A stored row: membership (without the user prefix), role slug, active,
/// deleted, and the event time.
type Row<T> = (String, Option<String>, bool, bool, T);

/// The stored rows of `user`, newest event first, with the event time in
/// seconds after `start`.
async fn stored(pool: &PgPool, user: &str, start: DateTime<Utc>) -> Vec<Row<i64>> {
    let rows: Vec<Row<DateTime<Utc>>> = sqlx::query_as(
        "SELECT membership_id, role_slug, active, deleted, last_event_at \
         FROM workos_memberships WHERE workos_user_id = $1 \
         ORDER BY last_event_at DESC, membership_id",
    )
    .bind(user)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(id, role, active, deleted, at)| {
            let membership = id.strip_prefix(&format!("{user}_")).unwrap().to_string();
            // Postgres keeps microseconds; the offsets are whole seconds.
            let secs = (at - start).num_milliseconds() as f64 / 1000.0;
            (membership, role, active, deleted, secs.round() as i64)
        })
        .collect()
}

fn decision(rows: &[Row<i64>]) -> RoleDecision {
    let memberships: Vec<StoredMembership> = rows
        .iter()
        .map(|(_, role_slug, active, deleted, _)| StoredMembership {
            role_slug: role_slug.clone(),
            active: *active,
            deleted: *deleted,
        })
        .collect();
    decide(&memberships)
}

#[sqlx::test(migrations = "./migrations")]
async fn the_known_roles_are_the_org_role_values(pool: PgPool) {
    let mut values: Vec<String> =
        sqlx::query_scalar("SELECT unnest(enum_range(NULL::org_role))::text")
            .fetch_all(&pool)
            .await
            .unwrap();
    values.sort();
    let mut known = KNOWN_ROLES.map(str::to_string).to_vec();
    known.sort();
    assert_eq!(known, values);
}

/// Each set is stored in every order; the rows and the decision must match
/// what the set says, whatever the order.
#[sqlx::test(migrations = "./migrations")]
async fn every_order_of_a_set_of_events_stores_the_same_state(pool: PgPool) {
    let start = Utc::now() - Duration::hours(1);
    let owner: Step = ("om_1", Some("owner"), true, false, 10);
    let custom_1: Step = ("om_1", Some("contractor"), true, false, 30);
    let custom_2: Step = ("om_2", Some("contractor"), true, false, 30);
    let no_role_2: Step = ("om_2", None, true, false, 35);
    let sets: Vec<(&str, Vec<Step>, RoleDecision)> = vec![
        (
            "removed_then_readded_with_a_custom_role",
            vec![owner, ("om_1", Some("owner"), false, true, 20), custom_2],
            RoleDecision::Remove,
        ),
        (
            "suspended_then_active_with_a_custom_role",
            vec![owner, ("om_1", Some("owner"), false, false, 20), custom_1],
            RoleDecision::Remove,
        ),
        (
            "downgraded_then_a_custom_role",
            vec![owner, ("om_1", Some("viewer"), true, false, 20), custom_1],
            RoleDecision::Grant("viewer".into()),
        ),
        (
            "custom_roles_only",
            vec![custom_1, custom_2, no_role_2],
            RoleDecision::Keep,
        ),
        (
            "same_time_two_roles",
            vec![owner, ("om_1", Some("billing"), true, false, 10)],
            RoleDecision::Grant("billing".into()),
        ),
        (
            "same_time_role_and_suspension",
            vec![owner, ("om_1", Some("owner"), false, false, 10)],
            RoleDecision::Remove,
        ),
        (
            "deleted_first_in_time",
            vec![
                ("om_1", Some("owner"), false, true, 5),
                owner,
                ("om_1", Some("admin"), true, false, 40),
                custom_1,
            ],
            RoleDecision::Remove,
        ),
        (
            "two_memberships_six_events",
            vec![
                owner,
                custom_1,
                ("om_1", Some("owner"), false, false, 40),
                ("om_2", Some("admin"), true, false, 50),
                ("om_2", Some("contractor"), true, false, 60),
                ("om_2", Some("operator"), true, false, 45),
            ],
            RoleDecision::Grant("admin".into()),
        ),
    ];
    for (name, steps, expected) in sets {
        let mut first = None;
        for (n, order) in permutations(steps.len()).into_iter().enumerate() {
            let user = format!("{name}_{n}");
            for &i in &order {
                store(&pool, &user, &steps[i], start).await;
            }
            let rows = stored(&pool, &user, start).await;
            assert_eq!(decision(&rows), expected, "{name}: order {order:?}");
            // Storing everything again changes nothing.
            for &i in order.iter().rev() {
                store(&pool, &user, &steps[i], start).await;
            }
            assert_eq!(stored(&pool, &user, start).await, rows, "{name}: replay");
            match &first {
                None => first = Some(rows),
                Some(first) => assert_eq!(&rows, first, "{name}: order {order:?}"),
            }
        }
    }
}

/// A changed row is marked as not applied; an event that changes nothing
/// leaves the mark alone. `apply_role` relies on this to act on a deletion
/// once.
#[sqlx::test(migrations = "./migrations")]
async fn a_changed_membership_is_marked_as_not_applied(pool: PgPool) {
    let start = Utc::now() - Duration::hours(1);
    let unapplied = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM workos_memberships WHERE applied_at IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let mark_applied = || async {
        sqlx::query("UPDATE workos_memberships SET applied_at = now()")
            .execute(&pool)
            .await
            .unwrap();
    };
    let owner: Step = ("om_1", Some("owner"), true, false, 10);
    let deleted: Step = ("om_1", Some("owner"), false, true, 20);

    store(&pool, "user_1", &owner, start).await;
    assert_eq!(unapplied().await, 1);
    mark_applied().await;
    // Older, and an unknown role: neither changes the row.
    store(
        &pool,
        "user_1",
        &("om_1", Some("viewer"), true, false, 5),
        start,
    )
    .await;
    store(
        &pool,
        "user_1",
        &("om_1", Some("contractor"), true, false, 15),
        start,
    )
    .await;
    assert_eq!(unapplied().await, 0);
    store(&pool, "user_1", &deleted, start).await;
    assert_eq!(unapplied().await, 1);
    mark_applied().await;
    // A deletion is final: nothing after it changes the row.
    store(&pool, "user_1", &deleted, start).await;
    store(
        &pool,
        "user_1",
        &("om_1", Some("owner"), true, false, 30),
        start,
    )
    .await;
    assert_eq!(unapplied().await, 0);
}
