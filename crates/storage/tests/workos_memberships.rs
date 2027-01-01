//! Story 66.3 AC5 — the stored row of a WorkOS membership id (`role_slug`,
//! `active`, `deleted`, `last_event_at`), and the decision taken from the rows,
//! depend on which events were received and not on their order: the row is the
//! highest event in the ranking of `record_event`, which is a total order, and
//! an event equal to the stored row writes nothing.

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
        assert_every_order(&pool, name, &steps, &expected, start).await;
    }
}

/// Store `steps` in every order, each order under a user of its own. Every
/// order must give the same rows and the `expected` decision, and storing
/// every event again must change nothing. Returns the rows.
async fn assert_every_order(
    pool: &PgPool,
    name: &str,
    steps: &[Step],
    expected: &RoleDecision,
    start: DateTime<Utc>,
) -> Vec<Row<i64>> {
    let mut first: Option<Vec<Row<i64>>> = None;
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let user = format!("{name}_{n}");
        for &i in &order {
            store(pool, &user, &steps[i], start).await;
        }
        let rows = stored(pool, &user, start).await;
        assert_eq!(&decision(&rows), expected, "{name}: order {order:?}");
        // Storing everything again changes nothing.
        for &i in order.iter().rev() {
            store(pool, &user, &steps[i], start).await;
        }
        assert_eq!(stored(pool, &user, start).await, rows, "{name}: replay");
        match &first {
            None => first = Some(rows),
            Some(first) => assert_eq!(&rows, first, "{name}: order {order:?}"),
        }
    }
    first.expect("a set has at least one order")
}

/// The stored values of one membership: role slug, active, deleted, and the
/// event time in seconds after the scenario starts.
type Winner = (Option<&'static str>, bool, bool, i64);

/// Audit round 7, D1 — events that tie on the class and the event time, and
/// deletions that differ, also store one row in every order: the one the
/// ranking of `record_event` puts highest. Each set names that row for `om_1`.
#[sqlx::test(migrations = "./migrations")]
async fn every_order_of_tied_events_stores_the_same_row(pool: PgPool) {
    let start = Utc::now() - Duration::hours(1);
    let owner: Step = ("om_1", Some("owner"), true, false, 10);
    let suspended_owner: Step = ("om_1", Some("owner"), false, false, 20);
    let suspended_viewer: Step = ("om_1", Some("viewer"), false, false, 20);
    let custom: Step = ("om_1", Some("contractor"), true, false, 30);
    let agency: Step = ("om_1", Some("agency"), true, false, 30);
    let deleted_owner: Step = ("om_1", Some("owner"), false, true, 40);
    let deleted_admin_later: Step = ("om_1", Some("admin"), false, true, 50);
    let sets: Vec<(&str, Vec<Step>, Winner, RoleDecision)> = vec![
        (
            // Not active, same time: the role later in KNOWN_ROLES, and a
            // known role over an unknown or missing slug.
            "tie_not_active_known_slugs",
            vec![
                suspended_owner,
                suspended_viewer,
                ("om_1", Some("contractor"), false, false, 20),
                ("om_1", None, false, false, 20),
            ],
            (Some("viewer"), false, false, 20),
            RoleDecision::Remove,
        ),
        (
            // Not active, same time, no known role: a slug over a missing
            // one, then the greater slug in byte order.
            "tie_not_active_unknown_slugs",
            vec![
                ("om_1", Some("contractor"), false, false, 20),
                ("om_1", Some("agency"), false, false, 20),
                ("om_1", Some(""), false, false, 20),
                ("om_1", None, false, false, 20),
            ],
            (Some("contractor"), false, false, 20),
            RoleDecision::Remove,
        ),
        (
            // Active with unknown or missing slugs, same time.
            "tie_active_unknown_slugs",
            vec![
                custom,
                agency,
                ("om_1", Some(""), true, false, 30),
                ("om_1", None, true, false, 30),
            ],
            (Some("contractor"), true, false, 30),
            RoleDecision::Keep,
        ),
        (
            "tie_active_empty_and_missing_slug",
            vec![
                ("om_1", Some(""), true, false, 30),
                ("om_1", None, true, false, 30),
            ],
            (Some(""), true, false, 30),
            RoleDecision::Keep,
        ),
        (
            // Deletions with different times: the earliest one is kept.
            "tie_deletions_different_times",
            vec![
                deleted_admin_later,
                deleted_owner,
                ("om_1", Some("viewer"), false, true, 60),
            ],
            (Some("owner"), false, true, 40),
            RoleDecision::Remove,
        ),
        (
            // Deletions with the same time and different slugs.
            "tie_deletions_different_slugs",
            vec![
                deleted_owner,
                ("om_1", Some("billing"), false, true, 40),
                ("om_1", Some("contractor"), false, true, 40),
                ("om_1", None, false, true, 40),
            ],
            (Some("billing"), false, true, 40),
            RoleDecision::Remove,
        ),
        (
            // The same event twice (equal content) beside a different one.
            "tie_duplicates_with_equal_content",
            vec![
                suspended_owner,
                suspended_owner,
                suspended_viewer,
                suspended_viewer,
            ],
            (Some("viewer"), false, false, 20),
            RoleDecision::Remove,
        ),
        (
            // Tied suspensions and tied unknown slugs around a known role.
            "tie_mixed_without_a_deletion",
            vec![
                owner,
                suspended_owner,
                suspended_viewer,
                custom,
                agency,
                suspended_owner,
            ],
            (Some("viewer"), false, false, 20),
            RoleDecision::Remove,
        ),
        (
            // Two deletions among tied and untied events of every class.
            "tie_mixed_with_deletions",
            vec![
                owner,
                suspended_viewer,
                custom,
                deleted_admin_later,
                deleted_owner,
                deleted_owner,
            ],
            (Some("owner"), false, true, 40),
            RoleDecision::Remove,
        ),
        (
            // A second membership with a known role decides; the tied rows of
            // the first one are still the same in every order.
            "tie_mixed_two_memberships",
            vec![
                suspended_owner,
                suspended_viewer,
                custom,
                agency,
                ("om_2", Some("operator"), true, false, 25),
                ("om_2", Some("billing"), true, false, 25),
            ],
            (Some("viewer"), false, false, 20),
            RoleDecision::Grant("billing".into()),
        ),
    ];
    for (name, steps, winner, expected) in sets {
        let rows = assert_every_order(&pool, name, &steps, &expected, start).await;
        let om_1: Vec<(Option<&str>, bool, bool, i64)> = rows
            .iter()
            .filter(|row| row.0 == "om_1")
            .map(|(_, role, active, deleted, at)| (role.as_deref(), *active, *deleted, *at))
            .collect();
        assert_eq!(om_1, vec![winner], "{name}");
    }
}

/// A changed row is marked as not applied; an event that does not rank above
/// the stored row writes nothing and leaves the mark alone. `apply_role`
/// relies on this to act on a deletion once.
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

/// The stored values of one membership (role slug, active, deleted, event
/// time) and its `applied_at`.
type Marked = (
    Option<String>,
    bool,
    bool,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

async fn marked(pool: &PgPool, membership_id: &str) -> Marked {
    sqlx::query_as(
        "SELECT role_slug, active, deleted, last_event_at, applied_at \
         FROM workos_memberships WHERE membership_id = $1",
    )
    .bind(membership_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn mark_applied_a_minute_ago(pool: &PgPool) {
    sqlx::query("UPDATE workos_memberships SET applied_at = now() - interval '1 minute'")
        .execute(pool)
        .await
        .unwrap();
}

/// Audit round 7, D1 — an event equal to the stored row writes nothing, also
/// when the row is a suspension and the event comes under a new event id (the
/// stored state does not know event ids). `applied_at` stays exactly as it was.
#[sqlx::test(migrations = "./migrations")]
async fn an_equal_event_changes_nothing_and_stays_applied(pool: PgPool) {
    let start = Utc::now() - Duration::hours(1);
    let cases: [(&str, Step); 4] = [
        ("suspended", ("om_1", Some("owner"), false, false, 20)),
        ("known", ("om_1", Some("owner"), true, false, 20)),
        ("unknown", ("om_1", Some("contractor"), true, false, 20)),
        ("deleted", ("om_1", None, false, true, 20)),
    ];
    for (user, step) in cases {
        let id = format!("{user}_om_1");
        store(&pool, user, &step, start).await;
        mark_applied_a_minute_ago(&pool).await;
        let before = marked(&pool, &id).await;
        assert!(before.4.is_some());
        store(&pool, user, &step, start).await;
        assert_eq!(marked(&pool, &id).await, before, "{user}");
    }
}

/// Audit round 7, D1 — of two deletions of one membership id the earliest is
/// kept, whichever arrives first. A deletion that replaces a deletion does not
/// mark the row as not applied again, so `apply_role` removes the brand grants
/// once per membership id.
#[sqlx::test(migrations = "./migrations")]
async fn a_second_deletion_does_not_mark_the_row_as_not_applied(pool: PgPool) {
    let start = Utc::now() - Duration::hours(1);
    let later: Step = ("om_1", Some("owner"), false, true, 30);
    let earlier: Step = ("om_1", Some("viewer"), false, true, 20);

    store(&pool, "user_1", &later, start).await;
    assert_eq!(marked(&pool, "user_1_om_1").await.4, None);
    mark_applied_a_minute_ago(&pool).await;
    let before = marked(&pool, "user_1_om_1").await.4;
    assert!(before.is_some());
    // The earlier deletion ranks higher and replaces the row.
    store(&pool, "user_1", &earlier, start).await;
    assert_eq!(
        stored(&pool, "user_1", start).await,
        vec![(
            "om_1".to_string(),
            Some("viewer".to_string()),
            false,
            true,
            20
        )]
    );
    assert_eq!(marked(&pool, "user_1_om_1").await.4, before);

    // A deletion that was never applied stays not applied when it is replaced.
    store(&pool, "user_2", &later, start).await;
    store(&pool, "user_2", &earlier, start).await;
    assert_eq!(marked(&pool, "user_2_om_1").await.4, None);
}
