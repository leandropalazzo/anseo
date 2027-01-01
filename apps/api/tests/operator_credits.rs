//! Story 65.3 — operator credit balances, ledger and adjustments over HTTP.
//!
//! In every test the app runs on `restricted`, a NOSUPERUSER NOBYPASSRLS role;
//! `admin` seeds and inspects.

#[path = "support/operator_console.rs"]
mod console;

use axum::http::StatusCode;
use console::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

fn adjustment(delta_qcr: i64, bucket: &str, key: &str) -> Value {
    json!({ "delta_qcr": delta_qcr, "bucket": bucket, "reason": "incident 12", "idempotency_key": key })
}

async fn plan(admin: &PgPool, org_id: Uuid, plan: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, $2, 1, now())",
    )
    .bind(org_id)
    .bind(plan)
    .execute(admin)
    .await
    .expect("plan");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn only_the_operator_key_with_an_actor_is_accepted(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let body = adjustment(5, "monthly", "k").to_string();
    for (method, uri) in [
        ("GET", "/v1/operator/credits/orgs".to_string()),
        ("GET", format!("/v1/operator/credits/orgs/{org_id}/ledger")),
        (
            "POST",
            format!("/v1/operator/credits/orgs/{org_id}/adjustments"),
        ),
    ] {
        assert_operator_only(&admin, &app, method, &uri, &body).await;
    }
    assert_eq!(audits(&admin, org_id).await, []);
    assert_eq!(count(&admin, "SELECT count(*) FROM credit_ledger").await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn balances_show_plan_allowance_and_live_buckets(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let pro = org(&admin, "pro-org").await;
    plan(&admin, pro, "pro").await;
    let enterprise = org(&admin, "enterprise-org").await;
    plan(&admin, enterprise, "enterprise").await;
    let bare = org(&admin, "bare-org").await;
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) \
         VALUES ($1, 101, 2510, '2027-03-01T00:00:00Z')",
    )
    .bind(pro)
    .execute(&admin)
    .await
    .expect("balance");
    // Live, used up but live, and expired without being swept.
    for (remaining, days) in [(2_500, 30), (0, 10), (10, -1)] {
        sqlx::query(
            "INSERT INTO topup_allocations (org_id, sku, credits_qcr, remaining_qcr, expires_at) \
             VALUES ($1, 'boost_750', 3000, $2, now() + make_interval(days => $3))",
        )
        .bind(pro)
        .bind(remaining)
        .bind(days)
        .execute(&admin)
        .await
        .expect("allocation");
    }

    let (status, body) = operator(&app, "GET", "/v1/operator/credits/orgs", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["next_cursor"], Value::Null);
    let find = |id: Uuid| {
        body["organizations"]
            .as_array()
            .expect("list")
            .iter()
            .find(|o| o["org_id"] == json!(id))
            .unwrap_or_else(|| panic!("{id} in {body}"))
            .clone()
    };
    let mut shown = find(pro);
    let buckets = shown
        .as_object_mut()
        .expect("object")
        .remove("topup_buckets")
        .expect("buckets");
    let allowance = anseo_billing::plan_limits(anseo_billing::Plan::Pro)
        .monthly_credits_qcr
        .expect("pro is limited");
    assert_eq!(allowance, 16_800);
    assert_eq!(
        shown,
        json!({
            "org_id": pro, "slug": "pro-org", "name": "Name of pro-org", "plan": "pro",
            "monthly_allowance_qcr": 16_800, "monthly_allowance_credits": "4200.00",
            "monthly_remaining_qcr": 101, "monthly_remaining_credits": "25.25",
            "monthly_reset_at": "2027-03-01T00:00:00.000000Z",
            "topup_remaining_qcr": 2_500, "topup_remaining_credits": "625.00",
        })
    );
    let buckets = buckets.as_array().expect("array");
    let remaining: Vec<_> = buckets.iter().map(|b| b["remaining_qcr"].clone()).collect();
    assert_eq!(
        remaining,
        [0, 2_500],
        "soonest expiry first, no expired one"
    );
    assert_eq!(buckets[1]["sku"], "boost_750");
    assert_eq!(buckets[1]["purchased_credits"], "750.00");
    assert_eq!(buckets[1]["remaining_credits"], "625.00");
    assert!(buckets[1]["expires_at"].as_str() > buckets[0]["expires_at"].as_str());

    // Unlimited is null, not a number; an organization without rows is Free.
    let shown = find(enterprise);
    assert_eq!(shown["plan"], "enterprise");
    assert_eq!(shown["monthly_allowance_qcr"], Value::Null);
    assert_eq!(shown["monthly_allowance_credits"], Value::Null);
    let shown = find(bare);
    assert_eq!(shown["plan"], "free");
    assert_eq!(
        shown["monthly_allowance_qcr"],
        json!(anseo_billing::plan_limits(anseo_billing::Plan::Free).monthly_credits_qcr)
    );
    assert_eq!(shown["monthly_remaining_qcr"], 0);
    assert_eq!(shown["monthly_reset_at"], Value::Null);

    // Reading swept nothing, and is on record for each organization shown.
    assert_eq!(balance(&admin, pro).await, (101, 2_510));
    for id in [pro, enterprise, bare] {
        assert_eq!(
            audits(&admin, id).await,
            [(ACTOR.into(), "operator.credits.balances_read".into(), None)]
        );
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn balance_pages_are_stable_and_audit_only_what_they_return(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    for n in 0..5 {
        org(&admin, &format!("org-{n}")).await;
    }
    // Equal timestamps: the id alone decides the order.
    sqlx::query("UPDATE organizations SET created_at = '2026-01-01T00:00:00Z'")
        .execute(&admin)
        .await
        .expect("timestamps");
    let expected: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM organizations ORDER BY id DESC")
        .fetch_all(&admin)
        .await
        .expect("orgs");

    let mut seen: Vec<Uuid> = Vec::new();
    let mut uri = "/v1/operator/credits/orgs?limit=2".to_string();
    loop {
        let (status, body) = operator(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let page = body["organizations"].as_array().expect("list");
        assert!(page.len() <= 2);
        seen.extend(
            page.iter()
                .map(|o| Uuid::parse_str(o["org_id"].as_str().expect("id")).expect("uuid")),
        );
        let audited = count(&admin, "SELECT count(*) FROM org_audit_events").await;
        assert_eq!(audited as usize, seen.len());
        // An organization created between two pages does not shift them.
        if seen.len() == 2 {
            org(&admin, "late").await;
        }
        match body["next_cursor"].as_str() {
            Some(cursor) => uri = format!("/v1/operator/credits/orgs?limit=2&cursor={cursor}"),
            None => break,
        }
    }
    assert_eq!(seen, expected);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_ledger_filters_and_pages_within_one_organization(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let (a, b) = (org(&admin, "org-a").await, org(&admin, "org-b").await);
    for (org_id, delta, bucket, reason, at) in [
        (a, 100, "monthly", "monthly_grant", 1),
        (a, -3, "monthly", "debit", 2),
        (a, -1, "topup", "debit", 2),
        (a, 7, "monthly", "manual_adjustment", 3),
        (b, 55, "monthly", "monthly_grant", 2),
    ] {
        sqlx::query(
            "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id, created_at) \
             VALUES ($1, $2, $3, $4, 'ref', to_timestamp($5))",
        )
        .bind(org_id)
        .bind(delta)
        .bind(bucket)
        .bind(reason)
        .bind(f64::from(at))
        .execute(&admin)
        .await
        .expect("ledger");
    }
    let base = format!("/v1/operator/credits/orgs/{a}/ledger");
    let read = |query: String| {
        let (app, uri) = (&app, format!("{base}?{query}"));
        async move {
            let (status, body) = operator(app, "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let deltas = |body: &Value| {
        body["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|e| e["delta_qcr"].as_i64().expect("delta"))
            .collect::<Vec<_>>()
    };
    let sorted = |mut v: Vec<i64>| {
        v.sort_unstable();
        v
    };
    let all = read(String::new()).await;
    assert_eq!(all["org_id"], json!(a));
    assert_eq!(sorted(deltas(&all)), [-3, -1, 7, 100]);
    assert_eq!((deltas(&all)[0], deltas(&all)[3]), (7, 100));
    let first = &all["entries"][0];
    assert_eq!(first["delta_credits"], "1.75");
    assert_eq!(first["reason"], "manual_adjustment");
    assert_eq!(first["ref_id"], "ref");
    assert_eq!(first["created_at"], "1970-01-01T00:00:03.000000Z");

    for (query, expected) in [
        ("bucket=topup", vec![-1]),
        ("reason=debit", vec![-3, -1]),
        ("reason=debit&bucket=monthly", vec![-3]),
        // `from` is inclusive, `to` is not.
        (
            "from=1970-01-01T00:00:02Z&to=1970-01-01T00:00:03Z",
            vec![-3, -1],
        ),
        ("from=1970-01-01T01:00:03%2B01:00", vec![7]),
        ("reason=nothing", vec![]),
        ("bucket=&reason=", vec![-3, -1, 7, 100]),
    ] {
        assert_eq!(
            sorted(deltas(&read(query.into()).await)),
            expected,
            "{query}"
        );
    }

    // Two rows share a timestamp; paging by one neither repeats nor skips.
    let mut paged = Vec::new();
    let mut cursor = String::new();
    loop {
        let body = read(format!("limit=1{cursor}")).await;
        paged.extend(deltas(&body));
        match body["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    assert_eq!(paged, deltas(&all));

    // One audit event per page: 1 unfiltered, 7 filtered, 4 single rows.
    let audits = audits(&admin, a).await;
    assert_eq!(audits.len(), 12);
    assert!(audits
        .iter()
        .all(|(actor, action, _)| actor == ACTOR && action == "operator.credits.ledger_read"));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn invalid_list_requests_are_refused(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let orgs = "/v1/operator/credits/orgs".to_string();
    let ledger = format!("{orgs}/{org_id}/ledger");
    for uri in [&orgs, &ledger] {
        for (query, code) in [
            ("limit=0", "invalid_limit"),
            ("limit=201", "invalid_limit"),
            ("limit=-1", "invalid_limit"),
            ("limit=ten", "invalid_limit"),
            ("cursor=nonsense", "invalid_cursor"),
            // A well-formed cursor whose key is not a UUID: "1|evt_1".
            ("cursor=MXxldnRfMQ", "invalid_cursor"),
            ("offset=5", "invalid_parameter"),
            ("limit=5&limit=6", "invalid_parameter"),
        ] {
            let uri = format!("{uri}?{query}");
            assert_eq!(
                refusal(&app, "GET", &uri, None).await,
                (400, code.into()),
                "{uri}"
            );
        }
        let (status, _) = operator(&app, "GET", &format!("{uri}?limit=200"), None).await;
        assert_eq!(status, StatusCode::OK);
    }
    for (query, code) in [
        ("bucket=weekly", "invalid_bucket"),
        ("from=yesterday", "invalid_range"),
        (
            "from=2026-01-02T00:00:00Z&to=2026-01-02T00:00:00Z",
            "invalid_range",
        ),
        ("reason=%00", "invalid_parameter"),
    ] {
        let uri = format!("{ledger}?{query}");
        assert_eq!(
            refusal(&app, "GET", &uri, None).await,
            (400, code.into()),
            "{uri}"
        );
    }
    assert_eq!(
        refusal(&app, "GET", &format!("{orgs}/not-a-uuid/ledger"), None).await,
        (400, "invalid_org_id".into())
    );
    assert_eq!(
        refusal(
            &app,
            "GET",
            &format!("{orgs}/{}/ledger", Uuid::new_v4()),
            None
        )
        .await,
        (404, "org_not_found".into())
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_adjustment_applies_once_and_is_audited(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let uri = format!("/v1/operator/credits/orgs/{org_id}/adjustments");

    let (status, first) = operator(&app, "POST", &uri, Some(adjustment(6, "monthly", "k1"))).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["replayed"], false);
    let result = &first["adjustment"];
    for (field, expected) in [
        ("org_id", json!(org_id)),
        ("delta_qcr", json!(6)),
        ("delta_credits", json!("1.50")),
        ("bucket", json!("monthly")),
        ("reason", json!("incident 12")),
        ("idempotency_key", json!("k1")),
        ("actor", json!(ACTOR)),
        ("monthly_remaining_qcr", json!(6)),
        ("monthly_remaining_credits", json!("1.50")),
        ("topup_remaining_qcr", json!(0)),
        ("topup_remaining_credits", json!("0.00")),
    ] {
        assert_eq!(result[field], expected, "{field}");
    }
    let (status, _) = operator(&app, "POST", &uri, Some(adjustment(-5, "monthly", "k2"))).await;
    assert_eq!(status, StatusCode::CREATED);

    // The repeat returns the first result although the balance moved on.
    let (status, again) = operator(&app, "POST", &uri, Some(adjustment(6, "monthly", "k1"))).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["replayed"], true);
    assert_eq!(again["adjustment"], first["adjustment"]);

    let written = |admin: PgPool| async move {
        (
            balance(&admin, org_id).await,
            count(&admin, "SELECT count(*) FROM credit_ledger").await,
            audits(&admin, org_id).await.len(),
        )
    };
    assert_eq!(written(admin.clone()).await, ((1, 0), 2, 2));
    for (body, expected) in [
        (
            adjustment(7, "monthly", "k1"),
            (409, "idempotency_key_conflict"),
        ),
        (
            adjustment(-2, "monthly", "k3"),
            (409, "insufficient_credits"),
        ),
        (adjustment(-1, "topup", "k3"), (409, "insufficient_credits")),
        // Invalid input and a positive top-up delta are refused before the used
        // key is looked up; the balance is checked after it.
        (
            adjustment(i64::from(i32::MIN), "monthly", "k1"),
            (400, "invalid_delta_qcr"),
        ),
        (
            adjustment(1, "topup", "k1"),
            (422, "topup_credit_not_supported"),
        ),
        (
            adjustment(i64::from(i32::MAX), "monthly", "k1"),
            (409, "idempotency_key_conflict"),
        ),
        (
            adjustment(1, "topup", "k3"),
            (422, "topup_credit_not_supported"),
        ),
        (
            adjustment(i64::from(i32::MAX), "monthly", "k3"),
            (422, "balance_out_of_range"),
        ),
    ] {
        let refused = refusal(&app, "POST", &uri, Some(body)).await;
        assert_eq!(refused, (expected.0, expected.1.to_string()));
    }
    let nobody = format!("/v1/operator/credits/orgs/{}/adjustments", Uuid::new_v4());
    assert_eq!(
        refusal(&app, "POST", &nobody, Some(adjustment(1, "monthly", "k"))).await,
        (404, "org_not_found".into())
    );
    assert_eq!(written(admin.clone()).await, ((1, 0), 2, 2));
    // A refused key was not used up.
    let (status, _) = operator(&app, "POST", &uri, Some(adjustment(2, "monthly", "k3"))).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_invalid_adjustment_writes_nothing(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let uri = format!("/v1/operator/credits/orgs/{org_id}/adjustments");
    let with = |field: &str, value: Option<Value>| {
        let mut body = adjustment(5, "monthly", "k");
        let map = body.as_object_mut().expect("object");
        match value {
            Some(value) => map.insert(field.into(), value),
            None => map.remove(field),
        };
        body
    };
    let mut cases = vec![
        (json!([1]), "invalid_body"),
        (with("note", Some(json!("x"))), "invalid_body"),
    ];
    for bad in [
        None,
        Some(json!(0)),
        Some(json!(1.5)),
        Some(json!("5")),
        Some(json!(2_147_483_648_i64)),
        Some(json!(i32::MIN)),
        Some(json!(i64::from(i32::MIN) - 1)),
    ] {
        cases.push((with("delta_qcr", bad), "invalid_delta_qcr"));
    }
    cases.push((
        adjustment(i64::from(i32::MIN), "topup", "k"),
        "invalid_delta_qcr",
    ));
    for bad in [None, Some(json!("weekly")), Some(json!(1))] {
        cases.push((with("bucket", bad), "invalid_bucket"));
    }
    for (field, code, max) in [
        ("reason", "invalid_reason", 1_000),
        ("idempotency_key", "invalid_idempotency_key", 200),
    ] {
        for bad in [
            None,
            Some(Value::Null),
            Some(json!("")),
            Some(json!(" \n\t")),
            Some(json!(7)),
            Some(json!("a\0b")),
            Some(json!("x".repeat(max + 1))),
        ] {
            cases.push((with(field, bad), code));
        }
    }
    for (body, code) in cases {
        let refused = refusal(&app, "POST", &uri, Some(body.clone())).await;
        assert_eq!(refused, (400, code.to_string()), "{body}");
    }
    assert_eq!(
        refusal(
            &app,
            "POST",
            "/v1/operator/credits/orgs/x/adjustments",
            Some(json!({}))
        )
        .await,
        (400, "invalid_org_id".into())
    );
    let headers = [
        ("x-anseo-api-key", OPERATOR_KEY),
        ("x-anseo-operator-actor", ACTOR),
    ];
    let (status, text) = send(&app, "POST", &uri, &headers, b"{}".to_vec()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{text}");
    // The smallest accepted delta gets as far as the balance.
    for bucket in ["monthly", "topup"] {
        let smallest = adjustment(i64::from(-i32::MAX), bucket, "k");
        let (status, body) = operator(&app, "POST", &uri, Some(smallest)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(
            body["message"],
            "the bucket holds 0 qcr; the adjustment needs 2147483647 qcr"
        );
    }
    let huge = adjustment(5, "monthly", &"k".repeat(3 << 20));
    assert_eq!(
        refusal(&app, "POST", &uri, Some(huge)).await,
        (413, "invalid_body".into())
    );

    for table in ["credit_ledger", "org_credit_balances", "org_audit_events"] {
        assert_eq!(
            count(&admin, &format!("SELECT count(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn parallel_requests_with_one_key_apply_once(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let uri = format!("/v1/operator/credits/orgs/{org_id}/adjustments");
    let tasks: Vec<_> = (0..16)
        .map(|_| {
            let (app, uri) = (app.clone(), uri.clone());
            tokio::spawn(async move {
                operator(&app, "POST", &uri, Some(adjustment(9, "monthly", "once"))).await
            })
        })
        .collect();
    let mut created = 0;
    let mut results = Vec::new();
    for task in tasks {
        let (status, body) = task.await.expect("task");
        assert!(status.is_success(), "{status} {body}");
        created += i32::from(status == StatusCode::CREATED);
        results.push(body["adjustment"].clone());
    }
    assert_eq!(created, 1);
    assert!(results.iter().all(|r| *r == results[0]));
    assert_eq!(balance(&admin, org_id).await, (9, 0));
    assert_eq!(count(&admin, "SELECT count(*) FROM credit_ledger").await, 1);
}

/// What cannot be audited does not happen, and the caller sees no SQL.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_failed_audit_write_fails_the_request(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    sqlx::query(&format!("REVOKE INSERT ON org_audit_events FROM {ROLE}"))
        .execute(&admin)
        .await
        .expect("revoke");
    let base = "/v1/operator/credits/orgs";
    for (method, uri, body) in [
        ("GET", base.to_string(), None),
        ("GET", format!("{base}/{org_id}/ledger"), None),
        (
            "POST",
            format!("{base}/{org_id}/adjustments"),
            Some(adjustment(5, "monthly", "k")),
        ),
    ] {
        let (status, body) = operator(&app, method, &uri, body).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {body}");
        assert_eq!(
            body,
            json!({ "error": "storage_error", "message": "the request could not be completed" })
        );
    }
    assert_eq!(count(&admin, "SELECT count(*) FROM credit_ledger").await, 0);
    assert_eq!(balance(&admin, org_id).await, (0, 0));
}
