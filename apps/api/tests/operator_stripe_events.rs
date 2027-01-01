//! Story 65.3 — Stripe event log, inspector and replay over HTTP.
//!
//! In every test the app runs on `restricted`, a NOSUPERUSER NOBYPASSRLS role;
//! `admin` seeds and inspects. Events are signed locally with a made-up secret
//! and no test reaches Stripe.

#[path = "support/operator_console.rs"]
mod console;

use axum::http::StatusCode;
use axum::Router;
use console::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const GLOBAL: &str = "/v1/webhooks/stripe";
const EVENTS: &str = "/v1/operator/stripe/events";

async fn detail(app: &Router, id: &str) -> Value {
    let (status, body) = operator(app, "GET", &format!("{EVENTS}/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{id}: {body}");
    body
}

async fn replay(app: &Router, id: &str) -> Value {
    let uri = format!("{EVENTS}/{id}/replay");
    let (status, body) = operator(app, "POST", &uri, Some(json!({ "reason": "fixed it" }))).await;
    assert_eq!(status, StatusCode::OK, "{id}: {body}");
    body
}

/// `(outcome, failure_reason, org_id, replayable)` of a logged event.
fn summary(detail: &Value) -> (String, Option<String>, Value, bool) {
    let event = &detail["event"];
    (
        event["outcome"].as_str().expect("outcome").to_string(),
        event["failure_reason"].as_str().map(str::to_string),
        event["org_id"].clone(),
        event["replayable"].as_bool().expect("replayable"),
    )
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn only_the_operator_key_with_an_actor_is_accepted(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let (status, _) = webhook(&app, GLOBAL, &topup_event("evt_1", org_id, "pi_1")).await;
    assert_eq!(status, StatusCode::OK);
    for (method, uri) in [
        ("GET", EVENTS.to_string()),
        ("GET", format!("{EVENTS}/evt_1")),
        ("POST", format!("{EVENTS}/evt_1/replay")),
    ] {
        assert_operator_only(&admin, &app, method, &uri, r#"{"reason":"x"}"#).await;
    }
    assert_eq!(detail(&app, "evt_1").await["event"]["replay_count"], 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn every_outcome_is_logged(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, Some(PRO_PRICE));
    let (a, b) = (org(&admin, "org-a").await, org(&admin, "org-b").await);

    // Applied, then delivered again.
    let paid = topup_event("evt_paid", a, "pi_1");
    for _ in 0..3 {
        assert_eq!(webhook(&app, GLOBAL, &paid).await.0, StatusCode::OK);
    }
    let shown = detail(&app, "evt_paid").await;
    assert_eq!(summary(&shown), ("processed".into(), None, json!(a), true));
    assert_eq!(shown["event"]["event_type"], "payment_intent.succeeded");
    assert_eq!(shown["event"]["source"], "global");
    assert_eq!(shown["event"]["duplicate_count"], 2);
    let attempts = shown["attempts"].as_array().expect("attempts");
    let outcomes: Vec<_> = attempts.iter().map(|a| a["outcome"].clone()).collect();
    assert_eq!(outcomes, ["duplicate", "duplicate", "processed"]);
    assert!(attempts
        .iter()
        .all(|a| a["kind"] == "delivery" && a["actor"].is_null() && a["finished_at"].is_string()));
    assert_eq!(balance(&admin, a).await, (0, 3_000));

    // Older than the last applied subscription event, and another subscription.
    for (id, event_type, tag, created) in [
        (
            "evt_new",
            "customer.subscription.updated",
            "b",
            1_700_000_900,
        ),
        (
            "evt_old",
            "customer.subscription.updated",
            "b",
            1_700_000_100,
        ),
        (
            "evt_other",
            "customer.subscription.deleted",
            "b",
            1_700_000_950,
        ),
    ] {
        if id == "evt_new" {
            let invoice = invoice_event("evt_invoice", b, "b");
            assert_eq!(webhook(&app, GLOBAL, &invoice).await.0, StatusCode::OK);
            sqlx::query(
                "UPDATE org_entitlements SET stripe_subscription_last_event_at = \
                 to_timestamp(1700000500) WHERE org_id = $1",
            )
            .bind(b)
            .execute(&admin)
            .await
            .expect("last event");
        }
        let mut event = subscription_event(id, event_type, b, tag, created);
        event["data"]["object"]["status"] = json!("active");
        event["data"]["object"]["metadata"]["plan"] = json!("pro");
        if id == "evt_other" {
            event["data"]["object"]["id"] = json!("sub_previous");
        }
        if id == "evt_new" {
            event["data"]["object"]["status"] = json!("past_due");
        }
        let (status, body) = webhook(&app, GLOBAL, &event).await;
        assert_eq!(status, StatusCode::OK, "{id}: {body}");
    }
    assert_eq!(
        summary(&detail(&app, "evt_new").await),
        ("processed".into(), None, json!(b), true)
    );
    assert_eq!(
        summary(&detail(&app, "evt_old").await),
        (
            "ignored_stale".into(),
            Some("newer_event_applied".into()),
            json!(b),
            true
        )
    );
    assert_eq!(
        summary(&detail(&app, "evt_other").await),
        (
            "ignored_stale".into(),
            Some("other_subscription".into()),
            json!(b),
            true
        )
    );

    // No handler for the type; no organization and no customer.
    let mut event = topup_event("evt_unhandled", a, "pi_2");
    event["type"] = json!("payment_intent.canceled");
    assert_eq!(webhook(&app, GLOBAL, &event).await.0, StatusCode::OK);
    assert_eq!(
        summary(&detail(&app, "evt_unhandled").await),
        (
            "ignored_unhandled".into(),
            Some("event_type_not_handled".into()),
            Value::Null,
            false
        )
    );
    let mut event = topup_event("evt_nobody", a, "pi_3");
    event["data"]["object"]["metadata"] = json!({});
    assert_eq!(webhook(&app, GLOBAL, &event).await.0, StatusCode::OK);
    assert_eq!(
        summary(&detail(&app, "evt_nobody").await),
        (
            "ignored_unhandled".into(),
            Some("org_unresolved".into()),
            Value::Null,
            true
        )
    );

    // Failures, each with a fixed code.
    let mut unknown_price = invoice_event("evt_price", a, "a");
    unknown_price["data"]["object"]["lines"]["data"][0]["price"]["id"] = json!("price_other");
    let mut no_price = subscription_event(
        "evt_no_price",
        "customer.subscription.updated",
        a,
        "a",
        1_700_000_000,
    );
    no_price["data"]["object"]["status"] = json!("active");
    let mut amount = topup_event("evt_amount", a, "pi_4");
    amount["data"]["object"]["amount_received"] = json!(1);
    let mut customer = invoice_event("evt_customer", a, "nobody");
    customer["data"]["object"]["metadata"] = json!({});
    for (event, status, reason, org_id) in [
        (
            unknown_price,
            502,
            "subscription_retrieval_failed",
            json!(a),
        ),
        (no_price, 500, "unknown_price_id", json!(a)),
        (amount, 500, "payment_mismatch", json!(a)),
        (customer, 400, "unknown_stripe_customer", Value::Null),
        (
            topup_event("evt_ghost", Uuid::from_u128(1), "pi_5"),
            500,
            "internal_error",
            json!(Uuid::from_u128(1)),
        ),
    ] {
        let (got, body) = webhook(&app, GLOBAL, &event).await;
        assert_eq!(got.as_u16(), status, "{reason}: {body}");
        let shown = detail(&app, event["id"].as_str().expect("id")).await;
        assert_eq!(
            summary(&shown),
            ("failed".into(), Some(reason.into()), org_id, true)
        );
        assert_eq!(shown["attempts"][0]["failure_reason"], reason);
    }

    // Signed, but not an event the library can read.
    let mut event = topup_event("evt_unreadable", a, "pi_6");
    event["data"]["object"]
        .as_object_mut()
        .expect("object")
        .remove("capture_method");
    let (status, body) = webhook(&app, GLOBAL, &event).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        summary(&detail(&app, "evt_unreadable").await),
        (
            "failed".into(),
            Some("unreadable_event".into()),
            Value::Null,
            true
        )
    );

    // Processing does not need the missing field, so this event can be replayed.
    let body = replay(&app, "evt_unreadable").await;
    assert_eq!(body["replay"]["outcome"], "processed");
    assert_eq!(balance(&admin, a).await, (0, 6_000));

    // The per-organization route logs too, under its own rules.
    let path = format!("/v1/orgs/{a}/billing/stripe-webhook");
    let (status, body) = webhook(&app, &path, &topup_event("evt_path", a, "pi_7")).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let shown = detail(&app, "evt_path").await;
    assert_eq!(summary(&shown), ("processed".into(), None, json!(a), true));
    assert_eq!(shown["event"]["source"], "org_path");
    let mut unhandled = topup_event("evt_path_unhandled", a, "pi_8");
    unhandled["type"] = json!("payment_intent.canceled");
    assert_eq!(
        webhook(&app, &path, &unhandled).await.0,
        StatusCode::NO_CONTENT
    );
    let mut unreadable = topup_event("evt_path_unreadable", a, "pi_9");
    unreadable["data"]["object"]["currency"] = json!({});
    assert_eq!(
        webhook(&app, &path, &unreadable).await.0,
        StatusCode::BAD_REQUEST
    );
    for (id, outcome) in [
        ("evt_path_unhandled", "ignored_unhandled"),
        ("evt_path_unreadable", "failed"),
    ] {
        let event = &detail(&app, id).await["event"];
        assert_eq!(event["outcome"], outcome);
        assert_eq!(event["org_id"], json!(a), "the organization of the path");
    }

    // Only what was applied or skipped as stale is in the idempotency table.
    let recorded: Vec<String> =
        sqlx::query_scalar("SELECT event_id FROM stripe_events ORDER BY event_id")
            .fetch_all(&admin)
            .await
            .expect("stripe_events");
    assert_eq!(
        recorded,
        [
            "evt_invoice",
            "evt_new",
            "evt_old",
            "evt_other",
            "evt_paid",
            "evt_path",
            "evt_unreadable"
        ]
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn unverified_deliveries_are_not_logged(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    let payload = topup_event("evt_forged", org_id, "pi_1")
        .to_string()
        .into_bytes();
    let forged = signature(&payload, "whsec_someone_else");
    for headers in [vec![], vec![("stripe-signature", forged.as_str())]] {
        for path in [
            GLOBAL.to_string(),
            format!("/v1/orgs/{org_id}/billing/stripe-webhook"),
        ] {
            let (status, _) = send(&app, "POST", &path, &headers, payload.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }
    // Verified, but its id is not a Stripe event id, so there is no key to log
    // it under. It is still processed.
    let (status, _) = webhook(&app, GLOBAL, &topup_event("a@example.com", org_id, "pi_2")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(balance(&admin, org_id).await, (0, 3_000));
    assert_eq!(
        count(&admin, "SELECT count(*) FROM stripe_event_log").await,
        0
    );
    assert_eq!(
        count(&admin, "SELECT count(*) FROM stripe_event_attempts").await,
        0
    );
}

/// Everything PostgreSQL stored for the log, as text.
async fn stored_bytes(admin: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT (SELECT string_agg(l::text, E'\\n') FROM stripe_event_log l) || E'\\n' || \
                (SELECT string_agg(a::text, E'\\n') FROM stripe_event_attempts a) || E'\\n' || \
                COALESCE((SELECT string_agg(o::text, E'\\n') FROM org_audit_events o), '')",
    )
    .fetch_one(admin)
    .await
    .expect("stored bytes")
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn personal_data_and_secrets_are_never_stored(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    const HIDDEN: [&str; 9] = [
        "customer@example.com",
        "Jo Hidden",
        "4242424242424242",
        "fingerprintXt5EWLLDS7FJjR1c",
        "sk_live_51HiddenHiddenHidden",
        "whsec_hiddenhiddenhidden",
        "rk_live_hiddenhidden",
        "+15555550123",
        "5257a869e7ecebeda32affa62cdca3fa51cad7e77a0e56ff536d0ce8e108d8bd",
    ];
    let everywhere = || {
        let mut map = serde_json::Map::new();
        for (n, hidden) in HIDDEN.iter().enumerate() {
            map.insert(format!("unknown_{n}"), json!(hidden));
            map.insert(hidden.to_string(), json!({ "deep": [{ "er": hidden }] }));
        }
        map
    };
    let pollute = |mut event: Value| {
        event.as_object_mut().expect("event").extend(everywhere());
        event["request"] = json!({ "id": null, "idempotency_key": HIDDEN[0] });
        let data = event["data"].as_object_mut().expect("data");
        data.insert("previous_attributes".into(), Value::Object(everywhere()));
        let object = data["object"].as_object_mut().expect("object");
        object.extend(everywhere());
        object.insert("receipt_email".into(), json!(HIDDEN[0]));
        object.insert("customer_email".into(), json!(HIDDEN[0]));
        object.insert("description".into(), json!(HIDDEN[4]));
        object.insert("client_secret".into(), json!(HIDDEN[4]));
        object["metadata"]
            .as_object_mut()
            .expect("metadata")
            .extend(
                HIDDEN
                    .iter()
                    .enumerate()
                    .map(|(n, h)| (format!("m{n}"), json!(h))),
            );
        event
    };
    let mut wrong_places = pollute(topup_event("evt_wrong_places", org_id, "pi_2"));
    for (key, hidden) in [
        ("pack_sku", HIDDEN[0]),
        ("plan", HIDDEN[4]),
        ("purchase_type", HIDDEN[5]),
    ] {
        wrong_places["data"]["object"]["metadata"][key] = json!(hidden);
    }
    let mut unhandled = pollute(topup_event("evt_unhandled", org_id, "pi_3"));
    unhandled["type"] = json!("payment_intent.canceled");
    let mut unreadable = pollute(topup_event("evt_unreadable", org_id, "pi_4"));
    unreadable["data"]["object"]["currency"] = json!({});
    for event in [
        pollute(topup_event("evt_topup", org_id, "pi_1")),
        // Fails: no price maps to a plan, and the error text names the price.
        pollute(invoice_event("evt_invoice", org_id, "a")),
        pollute(subscription_event(
            "evt_sub",
            "customer.subscription.updated",
            org_id,
            "a",
            1_700_000_000,
        )),
        wrong_places,
        unhandled,
        unreadable,
    ] {
        webhook(&app, GLOBAL, &event).await;
        let id = event["id"].as_str().expect("id");
        let shown = detail(&app, id).await.to_string();
        for hidden in HIDDEN {
            assert!(!shown.contains(hidden), "{id} shows {hidden}: {shown}");
        }
    }
    assert_eq!(
        count(&admin, "SELECT count(*) FROM stripe_event_log").await,
        6
    );
    replay(&app, "evt_invoice").await;

    let stored = stored_bytes(&admin).await;
    for hidden in HIDDEN
        .iter()
        .chain(&["v1=", "unknown_0", "client_secret", "receipt_email"])
    {
        assert!(!stored.contains(hidden), "stored {hidden}");
    }
    assert!(
        stored.contains("pi_1") && stored.contains("2500"),
        "{stored}"
    );
    // What was needed is complete: the clean parts of the event replay.
    assert_eq!(
        detail(&app, "evt_topup").await["payload"],
        json!({
            "id": "evt_topup", "type": "payment_intent.succeeded", "created": 1_700_000_000,
            "data": { "object": {
                "id": "pi_1", "status": "succeeded", "currency": "usd",
                "amount": 2500, "amount_received": 2500,
                "metadata": { "org_id": org_id, "auto_topup": "true",
                              "purchase_type": "credit_pack", "pack_sku": "boost_750" }
            } }
        })
    );
}

/// The log cannot change what Stripe sees or what is applied.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_failing_log_does_not_change_the_webhook(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let orgs = [org(&admin, "with-log").await, org(&admin, "no-log").await];
    let mut responses = Vec::new();
    for (n, org_id) in orgs.into_iter().enumerate() {
        if n == 1 {
            sqlx::query(&format!(
                "REVOKE ALL ON stripe_event_log, stripe_event_attempts FROM {ROLE}"
            ))
            .execute(&admin)
            .await
            .expect("revoke");
        }
        let paid = topup_event(&format!("evt_paid_{n}"), org_id, &format!("pi_{n}"));
        let mut unhandled = paid.clone();
        unhandled["id"] = json!(format!("evt_unhandled_{n}"));
        unhandled["type"] = json!("payment_intent.canceled");
        let mut unreadable = paid.clone();
        unreadable["id"] = json!(format!("evt_unreadable_{n}"));
        unreadable["data"]["object"]["currency"] = json!({});
        let failing = invoice_event(&format!("evt_failing_{n}"), org_id, "t");
        let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
        let mut seen = Vec::new();
        for (path, event) in [
            (GLOBAL, &paid),
            (GLOBAL, &paid),
            (GLOBAL, &unhandled),
            (GLOBAL, &unreadable),
            (GLOBAL, &failing),
            (path.as_str(), &failing),
            (path.as_str(), &paid),
        ] {
            seen.push(webhook(&app, path, event).await);
        }
        assert_eq!(balance(&admin, org_id).await, (0, 3_000));
        responses.push(seen);
    }
    assert_eq!(responses[0], responses[1]);
    let statuses: Vec<_> = responses[0].iter().map(|(s, _)| s.as_u16()).collect();
    assert_eq!(statuses, [200, 200, 200, 400, 502, 502, 204]);
    assert_eq!(
        count(&admin, "SELECT count(*) FROM stripe_event_log").await,
        4
    );
    assert_eq!(
        count(&admin, "SELECT count(*) FROM stripe_events").await,
        2,
        "both payments were applied"
    );

    // The inspector itself reports a plain 500 then.
    let (status, body) = operator(&app, "GET", EVENTS, None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"], "storage_error");
    assert!(!body.to_string().contains("permission"), "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_applied_event_is_never_granted_again(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, Some(PRO_PRICE));
    let (a, b) = (org(&admin, "org-a").await, org(&admin, "org-b").await);
    webhook(&app, GLOBAL, &topup_event("evt_topup", a, "pi_1")).await;
    webhook(&app, GLOBAL, &invoice_event("evt_invoice", b, "b")).await;
    assert_eq!(balance(&admin, a).await, (0, 3_000));
    assert_eq!(balance(&admin, b).await, (16_800, 0));
    let ledger = count(&admin, "SELECT count(*) FROM credit_ledger").await;

    for (id, org_id) in [("evt_topup", a), ("evt_invoice", b)] {
        for n in 1..=2 {
            let body = replay(&app, id).await;
            assert_eq!(body["replay"]["outcome"], "duplicate");
            assert_eq!(body["replay"]["failure_reason"], Value::Null);
            assert_eq!(body["replay"]["actor"], ACTOR);
            assert_eq!(body["replay"]["reason"], "fixed it");
            // The event itself stays "processed".
            assert_eq!(body["event"]["outcome"], "processed");
            assert_eq!(body["event"]["replay_count"], n);
            assert_eq!(body["event"]["duplicate_count"], 0);
        }
        let replayed = (
            ACTOR.into(),
            "operator.stripe_event.replayed".into(),
            Some(id.into()),
        );
        assert_eq!(audits(&admin, org_id).await, [replayed.clone(), replayed]);
    }
    // Even if the event record were lost, the payment is granted only once.
    sqlx::query("DELETE FROM stripe_events")
        .execute(&admin)
        .await
        .expect("lose the records");
    for id in ["evt_topup", "evt_invoice"] {
        assert_eq!(replay(&app, id).await["replay"]["outcome"], "processed");
    }
    assert_eq!(balance(&admin, a).await, (0, 3_000));
    assert_eq!(balance(&admin, b).await, (16_800, 0));
    assert_eq!(
        count(&admin, "SELECT count(*) FROM credit_ledger").await,
        ledger
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_failed_event_replays_exactly_once(admin: PgPool) {
    let pool = restricted(&admin).await;
    let broken = app_on(&pool, None);
    let fixed = app_on(&pool, Some(PRO_PRICE));
    let org_id = org(&admin, "acme").await;
    let event = invoice_event("evt_1", org_id, "a");
    let (status, _) = webhook(&broken, GLOBAL, &event).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);

    // Replayed before the cause is fixed: it ran, failed, and is on record.
    let body = replay(&broken, "evt_1").await;
    assert_eq!(body["replay"]["outcome"], "failed");
    assert_eq!(
        body["replay"]["failure_reason"],
        "subscription_retrieval_failed"
    );
    assert_eq!(body["event"]["replay_count"], 1);
    assert_eq!(balance(&admin, org_id).await, (0, 0));

    let body = replay(&fixed, "evt_1").await;
    assert_eq!(body["replay"]["outcome"], "processed");
    assert_eq!(body["event"]["outcome"], "processed");
    assert_eq!(body["event"]["failure_reason"], Value::Null);
    assert_eq!(body["event"]["replay_count"], 2);
    assert_eq!(balance(&admin, org_id).await, (16_800, 0));

    // Another replay, and Stripe's own retry, change nothing.
    assert_eq!(
        replay(&fixed, "evt_1").await["replay"]["outcome"],
        "duplicate"
    );
    assert_eq!(webhook(&fixed, GLOBAL, &event).await.0, StatusCode::OK);
    assert_eq!(balance(&admin, org_id).await, (16_800, 0));
    assert_eq!(count(&admin, "SELECT count(*) FROM credit_ledger").await, 1);

    // The history is complete, newest first, and each replay is audited.
    let shown = detail(&fixed, "evt_1").await;
    let history: Vec<_> = shown["attempts"]
        .as_array()
        .expect("attempts")
        .iter()
        .map(|a| {
            let text = |key: &str| a[key].as_str().unwrap_or("-").to_string();
            [text("kind"), text("actor"), text("reason"), text("outcome")].join(" ")
        })
        .collect();
    assert_eq!(
        history,
        [
            "delivery - - duplicate",
            "replay ops@console fixed it duplicate",
            "replay ops@console fixed it processed",
            "replay ops@console fixed it failed",
            "delivery - - failed",
        ]
    );
    assert_eq!(shown["attempts_truncated"], false);
    let audited: Vec<(String, Value)> = sqlx::query_as(
        "SELECT actor_login, metadata - 'attempt_id' FROM org_audit_events \
         WHERE org_id = $1 AND action = 'operator.stripe_event.replayed' ORDER BY id",
    )
    .bind(org_id)
    .fetch_all(&admin)
    .await
    .expect("audits");
    let entry = |outcome: &str, failure: Option<&str>| {
        (
            ACTOR.to_string(),
            json!({ "event_id": "evt_1", "reason": "fixed it", "outcome": outcome,
                    "failure_reason": failure }),
        )
    };
    assert_eq!(
        audited,
        [
            entry("failed", Some("subscription_retrieval_failed")),
            entry("processed", None),
            entry("duplicate", None),
        ]
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn simultaneous_replays_of_a_failed_event_apply_once(admin: PgPool) {
    let pool = restricted(&admin).await;
    let org_id = org(&admin, "acme").await;
    webhook(
        &app_on(&pool, None),
        GLOBAL,
        &invoice_event("evt_1", org_id, "a"),
    )
    .await;
    let fixed = app_on(&pool, Some(PRO_PRICE));
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(4));
    let tasks: Vec<_> = (0..4)
        .map(|_| {
            let (app, barrier) = (fixed.clone(), barrier.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                replay(&app, "evt_1").await["replay"]["outcome"].clone()
            })
        })
        .collect();
    let mut outcomes = Vec::new();
    for task in tasks {
        outcomes.push(
            task.await
                .expect("task")
                .as_str()
                .expect("text")
                .to_string(),
        );
    }
    outcomes.sort();
    assert_eq!(
        outcomes,
        ["duplicate", "duplicate", "duplicate", "processed"]
    );
    assert_eq!(balance(&admin, org_id).await, (16_800, 0));
    assert_eq!(count(&admin, "SELECT count(*) FROM credit_ledger").await, 1);
    let shown = detail(&fixed, "evt_1").await;
    assert_eq!(shown["event"]["outcome"], "processed");
    assert_eq!(shown["event"]["replay_count"], 4);
}

/// The tables an event can change, without generated ids and clock times.
async fn effects(admin: &PgPool, org_id: Uuid) -> Vec<Option<String>> {
    let mut out = Vec::new();
    for sql in [
        "SELECT string_agg(concat_ws(',', plan, stripe_customer_id, stripe_subscription_id, \
         billing_interval, current_period_end, period_granted_allowance_qcr, \
         stripe_subscription_last_event_at), ';') FROM org_entitlements WHERE org_id = $1",
        "SELECT string_agg(concat_ws(',', monthly_remaining_qcr, topup_remaining_qcr), ';') \
         FROM org_credit_balances WHERE org_id = $1",
        "SELECT string_agg(concat_ws(',', delta_qcr, bucket, reason), ';' ORDER BY delta_qcr, reason) \
         FROM credit_ledger WHERE org_id = $1",
        "SELECT string_agg(concat_ws(',', sku, credits_qcr, remaining_qcr), ';') \
         FROM topup_allocations WHERE org_id = $1",
        "SELECT string_agg(purchase_type, ';') FROM stripe_payment_dedup WHERE org_id = $1",
    ] {
        let text: Option<String> = sqlx::query_scalar(sql)
            .bind(org_id)
            .fetch_one(admin)
            .await
            .expect(sql);
        out.push(text.map(|t| t.replace("_second", "").replace("_first", "")));
    }
    out
}

/// A replay does what the delivery would have done, on both webhook routes.
/// For the second organization, each event is first rejected by a database that
/// refuses `stripe_events`, and then replayed.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_replay_has_the_same_effect_as_a_delivery(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, Some(PRO_PRICE));
    let orgs = [
        org(&admin, "delivered").await,
        org(&admin, "replayed").await,
    ];
    for (n, org_id) in orgs.into_iter().enumerate() {
        let tag = ["first", "second"][n];
        let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
        for (path, event) in [
            (GLOBAL, invoice_event(&format!("evt_a{n}"), org_id, tag)),
            (
                GLOBAL,
                topup_event(&format!("evt_b{n}"), org_id, &format!("pi_b{n}")),
            ),
            (
                path.as_str(),
                topup_event(&format!("evt_c{n}"), org_id, &format!("pi_c{n}")),
            ),
            (
                path.as_str(),
                subscription_event(
                    &format!("evt_d{n}"),
                    "customer.subscription.deleted",
                    org_id,
                    tag,
                    1_700_000_900,
                ),
            ),
        ] {
            if n == 0 {
                let (status, body) = webhook(&app, path, &event).await;
                assert!(status.is_success(), "{status} {body}");
                continue;
            }
            for privilege in [
                "REVOKE INSERT ON stripe_events FROM",
                "GRANT INSERT ON stripe_events TO",
            ] {
                sqlx::query(&format!("{privilege} {ROLE}"))
                    .execute(&admin)
                    .await
                    .expect(privilege);
                if privilege.starts_with("REVOKE") {
                    let (status, _) = webhook(&app, path, &event).await;
                    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
                }
            }
            let id = event["id"].as_str().expect("id");
            assert_eq!(
                detail(&app, id).await["event"]["failure_reason"],
                "internal_error"
            );
            assert_eq!(
                replay(&app, id).await["replay"]["outcome"],
                "processed",
                "{id}"
            );
        }
    }
    let delivered = effects(&admin, orgs[0]).await;
    assert_eq!(delivered, effects(&admin, orgs[1]).await);
    assert!(delivered[3]
        .as_deref()
        .is_some_and(|t| t.matches("boost_750").count() == 2));
}

/// Delivery and replay share the code, not only the behaviour: the two event
/// processors have one caller each, and the replay route uses neither directly.
#[test]
fn replay_and_webhook_share_one_processing_function() {
    fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("source");
                out.push((
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    text,
                ));
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let uses = |needle: &str| {
        files
            .iter()
            .flat_map(|(name, text)| text.matches(needle).map(move |_| name.as_str()))
            .collect::<Vec<_>>()
    };
    for processor in ["process_global_event(", "process_org_path_event("] {
        let mut found = uses(processor);
        found.sort_unstable();
        assert_eq!(found, ["billing.rs", "stripe_processing.rs"], "{processor}");
    }
    // `deliver` and `replay` each call the one function that calls those two.
    assert_eq!(uses("= process(state, source, parsed).await;").len(), 2);
    // Only the processors dispatch on the event data.
    for handler in ["handle_invoice_paid(", "handle_checkout_completed("] {
        assert!(
            uses(handler).iter().all(|name| *name == "billing.rs"),
            "{handler}"
        );
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn refused_replays_run_nothing(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let org_id = org(&admin, "acme").await;
    webhook(&app, GLOBAL, &topup_event("evt_ok", org_id, "pi_1")).await;
    let mut unhandled = topup_event("evt_unhandled", org_id, "pi_2");
    unhandled["type"] = json!("payment_intent.canceled");
    webhook(&app, GLOBAL, &unhandled).await;
    // The pack is not one this version knows, so its value is not stored.
    let mut incomplete = topup_event("evt_incomplete", org_id, "pi_3");
    incomplete["data"]["object"]["metadata"]["pack_sku"] = json!("mega_pack");
    webhook(&app, GLOBAL, &incomplete).await;
    // The library has a reader for this type, which fails, and the API has no
    // handler for it. So the event is `failed`, not `ignored_unhandled`.
    let mut unreadable = topup_event("evt_no_handler", org_id, "pi_4");
    unreadable["type"] = json!("customer.created");
    unreadable["data"]["object"] = json!({ "id": "cus_1" });
    let (status, body) = webhook(&app, GLOBAL, &unreadable).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        summary(&detail(&app, "evt_no_handler").await),
        (
            "failed".into(),
            Some("unreadable_event".into()),
            Value::Null,
            false
        )
    );

    let uri = |id: &str| format!("{EVENTS}/{id}/replay");
    for body in [
        json!({}),
        json!({ "reason": "" }),
        json!({ "reason": "  " }),
        json!({ "reason": null }),
        json!({ "reason": "x".repeat(1_001) }),
    ] {
        let refused = refusal(&app, "POST", &uri("evt_ok"), Some(body)).await;
        assert_eq!(refused, (400, "invalid_reason".into()));
    }
    let reason = || Some(json!({ "reason": "why" }));
    for (id, body, expected) in [
        (
            "evt_ok",
            Some(json!({ "reason": "why", "force": true })),
            (400, "invalid_body"),
        ),
        ("evt_ok", None, (400, "invalid_body")),
        (
            "evt_ok",
            Some(json!({ "reason": "x".repeat(3 << 20) })),
            (413, "invalid_body"),
        ),
        ("evt_none", reason(), (404, "stripe_event_not_found")),
        ("%00", reason(), (404, "stripe_event_not_found")),
        ("evt_unhandled", reason(), (409, "event_not_replayable")),
        (
            "evt_incomplete",
            reason(),
            (422, "stored_payload_incomplete"),
        ),
        (
            "evt_no_handler",
            reason(),
            (422, "stored_payload_incomplete"),
        ),
    ] {
        let refused = refusal(&app, "POST", &uri(id), body).await;
        assert_eq!(refused, (expected.0, expected.1.to_string()), "{id}");
    }
    assert_eq!(
        refusal(&app, "GET", &format!("{EVENTS}/evt_none"), None).await,
        (404, "stripe_event_not_found".into())
    );
    // Not valid UTF-8: refused before the route, as plain text.
    let (status, body) = operator(&app, "POST", &uri("%FF"), reason()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.is_string(), "{body}");
    assert_eq!(
        count(&admin, "SELECT sum(replay_count) FROM stripe_event_log").await,
        0
    );
    assert_eq!(audits(&admin, org_id).await, []);
}

/// The replay runs only if it is recorded, and a lost result is a 500 after
/// which repeating is safe.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_replay_that_cannot_be_recorded_is_an_error(admin: PgPool) {
    let pool = restricted(&admin).await;
    let org_id = org(&admin, "acme").await;
    webhook(
        &app_on(&pool, None),
        GLOBAL,
        &invoice_event("evt_1", org_id, "a"),
    )
    .await;
    let app = app_on(&pool, Some(PRO_PRICE));
    let reason = || Some(json!({ "reason": "why" }));
    let uri = format!("{EVENTS}/evt_1/replay");
    let run = |sql: String| {
        let admin = admin.clone();
        async move {
            sqlx::query(&sql).execute(&admin).await.expect("privilege");
        }
    };

    run(format!(
        "REVOKE INSERT ON stripe_event_attempts FROM {ROLE}"
    ))
    .await;
    assert_eq!(
        refusal(&app, "POST", &uri, reason()).await,
        (500, "storage_error".into())
    );
    assert_eq!(balance(&admin, org_id).await, (0, 0), "nothing ran");
    run(format!("GRANT INSERT ON stripe_event_attempts TO {ROLE}")).await;

    run(format!("REVOKE INSERT ON org_audit_events FROM {ROLE}")).await;
    assert_eq!(
        refusal(&app, "POST", &uri, reason()).await,
        (500, "storage_error".into())
    );
    assert_eq!(balance(&admin, org_id).await, (16_800, 0), "it ran");
    let shown = detail(&app, "evt_1").await;
    assert_eq!(shown["event"]["replay_count"], 1);
    assert_eq!(shown["attempts"][0]["outcome"], "received");
    assert_eq!(shown["attempts"][0]["finished_at"], Value::Null);
    run(format!("GRANT INSERT ON org_audit_events TO {ROLE}")).await;

    assert_eq!(
        replay(&app, "evt_1").await["replay"]["outcome"],
        "duplicate"
    );
    assert_eq!(balance(&admin, org_id).await, (16_800, 0));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_event_list_filters_and_pages(admin: PgPool) {
    let app = app_on(&restricted(&admin).await, None);
    let (a, b) = (org(&admin, "org-a").await, org(&admin, "org-b").await);
    webhook(&app, GLOBAL, &topup_event("evt_1", a, "pi_1")).await;
    webhook(&app, GLOBAL, &topup_event("evt_2", b, "pi_2")).await;
    webhook(&app, GLOBAL, &invoice_event("evt_3", b, "b")).await;
    webhook(&app, GLOBAL, &topup_event("evt_1", a, "pi_1")).await;
    let list = |query: String| {
        let (app, uri) = (&app, format!("{EVENTS}?{query}"));
        async move {
            let (status, body) = operator(app, "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            let ids: Vec<String> = body["events"]
                .as_array()
                .expect("events")
                .iter()
                .map(|e| e["event_id"].as_str().expect("id").to_string())
                .collect();
            (ids, body["next_cursor"].as_str().map(str::to_string))
        }
    };
    for (query, expected) in [
        (String::new(), vec!["evt_3", "evt_2", "evt_1"]),
        ("type=invoice.paid".into(), vec!["evt_3"]),
        ("outcome=failed".into(), vec!["evt_3"]),
        ("outcome=processed".into(), vec!["evt_2", "evt_1"]),
        ("outcome=duplicate".into(), vec!["evt_1"]),
        (format!("org_id={b}"), vec!["evt_3", "evt_2"]),
        (format!("org_id={b}&outcome=processed"), vec!["evt_2"]),
        ("from=2100-01-01T00:00:00Z".into(), vec![]),
        (
            "to=2100-01-01T00:00:00Z".into(),
            vec!["evt_3", "evt_2", "evt_1"],
        ),
    ] {
        assert_eq!(list(query.clone()).await, (ids(&expected), None), "{query}");
    }
    let (first, cursor) = list("limit=2".into()).await;
    assert_eq!(first, ["evt_3", "evt_2"]);
    let cursor = cursor.expect("another page");
    assert_eq!(
        list(format!("limit=2&cursor={cursor}")).await,
        (ids(&["evt_1"]), None)
    );

    for (query, code) in [
        ("outcome=lost", "invalid_outcome"),
        ("org_id=acme", "invalid_org_id"),
        ("limit=201", "invalid_limit"),
        ("cursor=zzz", "invalid_cursor"),
        ("from=now", "invalid_range"),
        ("typ=invoice.paid", "invalid_parameter"),
    ] {
        let refused = refusal(&app, "GET", &format!("{EVENTS}?{query}"), None).await;
        assert_eq!(refused, (400, code.into()), "{query}");
    }
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| id.to_string()).collect()
}
