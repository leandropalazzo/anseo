//! Story 66.3 AC3–AC5 — `POST /v1/webhooks/workos` against local WorkOS and
//! Resend mocks. Database tests run on a pool of ONE connection acting as a
//! NOSUPERUSER NOBYPASSRLS role.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anseo_api::routes::workos_webhooks::WorkOsWebhookConfig;
use anseo_api::{router, AppState};
use anseo_comms::resend::ResendTransport;
use anseo_comms::transactional::{FooterConfig, Mailer};
use anseo_core::ProjectId;
use anseo_storage::Storage;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration as TimeDelta, Utc};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const APP_ROLE: &str = "rls_workos_webhook_app";
const SECRET: &str = "whsec_test_SECRET";
const API_KEY: &str = "sk_test_APIKEY";
const CODE: &str = "918273";
const RESET_URL: &str = "https://auth.example.test/reset?token=RESETTOKEN";
const INVITE_URL: &str = "https://auth.example.test/invite?token=INVITETOKEN";
const SECRETS: &[&str] = &[SECRET, API_KEY, CODE, "RESETTOKEN", "INVITETOKEN"];

fn state(pool: PgPool) -> AppState {
    anseo_core::forbid_keyring();
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    AppState::new(
        Arc::new(Storage::from_pool(pool)),
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    )
}

struct App {
    router: Router,
    workos: MockServer,
    resend: MockServer,
}

async fn app_on(pool: PgPool) -> App {
    let workos = MockServer::start().await;
    let resend = MockServer::start().await;
    let transport = ResendTransport::new(
        "re_test_key",
        "sender@mail.example.test",
        "support@mail.example.test",
        resend.uri(),
    )
    .unwrap()
    .with_base_backoff(Duration::from_millis(1));
    let mailer = Mailer::new(
        Box::new(transport),
        "sender@mail.example.test",
        FooterConfig::new("Example Entity Ltd", "1 Example Street"),
        Some("https://app.example.test".into()),
    );
    let config = WorkOsWebhookConfig::new(SECRET, Some(API_KEY), Some(&workos.uri()));
    let router = router(
        state(pool)
            .with_workos_webhooks(config.map(Arc::new))
            .with_mailer(Some(Arc::new(mailer))),
    );
    App {
        router,
        workos,
        resend,
    }
}

async fn restricted_pool(admin: &PgPool) -> PgPool {
    admin
        .execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$"
            )
            .as_str(),
        )
        .await
        .expect("create role");
    admin
        .execute(
            format!(
                "GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
            )
            .as_str(),
        )
        .await
        .expect("grant");
    PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("restricted pool")
}

async fn app(admin: &PgPool) -> App {
    app_on(restricted_pool(admin).await).await
}

fn event(id: &str, kind: &str, data: Value) -> Value {
    json!({ "id": id, "event": kind, "created_at": Utc::now().to_rfc3339(), "data": data })
}

fn sign(secret: &str, millis: i64, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{millis}.{body}").as_bytes());
    format!(
        "t={millis}, v1={}",
        hex::encode(mac.finalize().into_bytes())
    )
}

async fn post_raw(router: &Router, signature: Option<&str>, body: &str) -> (StatusCode, String) {
    let mut request =
        Request::post("/v1/webhooks/workos").header("content-type", "application/json");
    if let Some(signature) = signature {
        request = request.header("WorkOS-Signature", signature);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Deliver `event` correctly signed, and check the response leaks nothing.
async fn deliver(app: &App, event: &Value) -> (StatusCode, String) {
    let body = event.to_string();
    let signature = sign(SECRET, Utc::now().timestamp_millis(), &body);
    let (status, response) = post_raw(&app.router, Some(&signature), &body).await;
    for secret in SECRETS {
        assert!(!response.contains(secret), "response leaks: {response}");
    }
    (status, response)
}

async fn get_mock(server: &MockServer, route: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn accept_mail(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/emails"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "m1" })))
        .mount(server)
        .await;
}

async fn mail(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.body_json().unwrap())
        .collect()
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn verification_mocks(app: &App) {
    get_mock(
        &app.workos,
        "/user_management/email_verification/email_verification_1",
        json!({
            "id": "email_verification_1",
            "user_id": "user_1",
            "email": "new@acme.test",
            "code": CODE,
            "expires_at": (Utc::now() + TimeDelta::minutes(10)).to_rfc3339(),
        }),
    )
    .await;
    get_mock(
        &app.workos,
        "/user_management/users/user_1",
        json!({ "id": "user_1", "first_name": "Ada", "last_name": "Lovelace" }),
    )
    .await;
}

fn verification_event(id: &str) -> Value {
    event(
        id,
        "email_verification.created",
        json!({ "id": "email_verification_1" }),
    )
}

// ---------------------------------------------------------------------------
// Signature and configuration
// ---------------------------------------------------------------------------

/// A request that fails authentication never reaches the database, so these
/// run without one.
fn offline_pool() -> PgPool {
    PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap()
}

#[tokio::test]
async fn unset_secret_processes_nothing() {
    // `AppState::new` is the legacy, unconfigured default.
    let router = router(state(offline_pool()));
    let body = verification_event("event_1").to_string();
    let signature = sign("", Utc::now().timestamp_millis(), &body);
    let (status, _) = post_raw(&router, Some(&signature), &body).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(WorkOsWebhookConfig::new("", Some(API_KEY), None).is_none());
}

#[tokio::test]
async fn missing_invalid_and_stale_signatures_are_refused() {
    let app = app_on(offline_pool()).await;
    let body = verification_event("event_1").to_string();
    let now = Utc::now().timestamp_millis();
    for signature in [
        None,
        Some("garbage".to_string()),
        Some(sign("whsec_other", now, &body)),
        Some(sign(SECRET, now, "{}")),
        Some(sign(SECRET, now - 600_000, &body)),
    ] {
        let (status, _) = post_raw(&app.router, signature.as_deref(), &body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{signature:?}");
    }
    assert!(app.workos.received_requests().await.unwrap().is_empty());
    assert!(mail(&app.resend).await.is_empty());
}

// ---------------------------------------------------------------------------
// Auth emails
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything this test binary logs. One global subscriber, installed once:
/// a per-thread one misses call sites that another test registered first.
fn logs() -> &'static Logs {
    static LOGS: std::sync::OnceLock<Logs> = std::sync::OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Logs::default();
        let sink = logs.clone();
        tracing_subscriber::fmt()
            // The mock server dumps the requests it receives, headers and
            // all; those are the test's own lines, not the application's.
            .with_env_filter("trace,wiremock=off")
            .with_writer(move || sink.clone())
            .init();
        logs
    })
}

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_three_auth_emails_are_sent_once_without_leaking_secrets(admin: PgPool) {
    let logs = logs();
    let app = app(&admin).await;
    accept_mail(&app.resend).await;
    verification_mocks(&app).await;
    let expires = (Utc::now() + TimeDelta::hours(1)).to_rfc3339();
    get_mock(
        &app.workos,
        "/user_management/password_reset/password_reset_1",
        json!({
            "id": "password_reset_1",
            "user_id": "user_1",
            "email": "reset@acme.test",
            "password_reset_url": RESET_URL,
            "expires_at": expires,
        }),
    )
    .await;
    get_mock(
        &app.workos,
        "/user_management/invitations/invitation_1",
        json!({
            "id": "invitation_1",
            "state": "pending",
            "email": "guest@acme.test",
            "organization_id": "org_01new",
            "inviter_user_id": "user_1",
            "role_slug": "viewer",
            "accept_invitation_url": INVITE_URL,
            "expires_at": expires,
        }),
    )
    .await;
    get_mock(
        &app.workos,
        "/organizations/org_01new",
        json!({ "id": "org_01new", "name": "Acme" }),
    )
    .await;

    let events = [
        verification_event("event_v"),
        event(
            "event_p",
            "password_reset.created",
            json!({ "id": "password_reset_1" }),
        ),
        event(
            "event_i",
            "invitation.created",
            json!({ "id": "invitation_1" }),
        ),
    ];
    for event in &events {
        assert_eq!(deliver(&app, event).await.0, StatusCode::OK);
    }
    let sent = mail(&app.resend).await;
    assert_eq!(sent.len(), 3);
    for (message, to, secret) in [
        (&sent[0], "new@acme.test", CODE),
        (&sent[1], "reset@acme.test", "RESETTOKEN"),
        (&sent[2], "guest@acme.test", "INVITETOKEN"),
    ] {
        assert_eq!(message["to"][0], to);
        assert!(message["text"].as_str().unwrap().contains(secret));
    }
    assert!(sent[2]["subject"].as_str().unwrap().contains("Acme"));

    // A repeat delivery succeeds and sends nothing.
    for event in &events {
        let (status, response) = deliver(&app, event).await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.contains("duplicate"));
    }
    assert_eq!(mail(&app.resend).await.len(), 3);
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM comms_send_log WHERE outcome = 'sent'"
        )
        .await,
        3
    );
    let text = logs.text();
    assert!(text.contains("workos_webhook.handled"), "logs not captured");
    for secret in SECRETS {
        // The values are fakes, so the offending line can be shown.
        let lines: Vec<&str> = text.lines().collect();
        let leak = lines
            .iter()
            .position(|line| line.contains(secret))
            .map(|i| lines[i.saturating_sub(8)..=i].join("\n"));
        assert!(leak.is_none(), "logs leak {secret}: {leak:?}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_failed_api_call_or_send_is_retried(admin: PgPool) {
    let app = app(&admin).await;
    let event = verification_event("event_retry");
    let unprocessed = "SELECT count(*) FROM workos_webhook_events WHERE processed_at IS NULL";

    // WorkOS answers with an error. (An unmatched request would make the mock
    // server log the request, Authorization header included.)
    let unavailable = Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount_as_scoped(&app.workos)
        .await;
    let (status, _) = deliver(&app, &event).await;
    drop(unavailable);
    assert!(status.is_server_error(), "{status}");
    assert_eq!(count(&admin, unprocessed).await, 1);
    assert!(mail(&app.resend).await.is_empty());

    // Resend rejects the message.
    verification_mocks(&app).await;
    let rejecting = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(422))
        .mount_as_scoped(&app.resend)
        .await;
    assert!(deliver(&app, &event).await.0.is_server_error());
    assert_eq!(count(&admin, unprocessed).await, 1);
    drop(rejecting);

    accept_mail(&app.resend).await;
    assert_eq!(deliver(&app, &event).await.0, StatusCode::OK);
    assert_eq!(count(&admin, unprocessed).await, 0);
}

// ---------------------------------------------------------------------------
// Sync
// ---------------------------------------------------------------------------

/// An organization and a user that are already mapped to WorkOS ids.
async fn member_fixture(admin: &PgPool) -> (Uuid, Uuid) {
    let org = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    let operator = sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id) \
         VALUES ('ada', 'ada@acme.test', 'user_1') RETURNING id",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    (org, operator)
}

async fn role(admin: &PgPool, operator: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT role::text FROM operator_org_roles WHERE operator_id = $1")
        .bind(operator)
        .fetch_optional(admin)
        .await
        .unwrap()
}

/// The recorded outcome of a processed event.
async fn outcome(admin: &PgPool, event_id: &str) -> String {
    sqlx::query_scalar(
        "SELECT outcome FROM workos_webhook_events \
         WHERE event_id = $1 AND processed_at IS NOT NULL",
    )
    .bind(event_id)
    .fetch_one(admin)
    .await
    .unwrap()
}

fn membership(id: &str, kind: &str, role: &str, status: &str, age_secs: i64) -> Value {
    let mut event = event(
        id,
        &format!("organization_membership.{kind}"),
        json!({
            "id": "om_1",
            "user_id": "user_1",
            "organization_id": "org_01",
            "role": { "slug": role },
            "status": status,
        }),
    );
    event["created_at"] = json!((Utc::now() - TimeDelta::seconds(age_secs)).to_rfc3339());
    event
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn memberships_follow_workos_and_removal_is_final(admin: PgPool) {
    let (_, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let ok = |event: Value| {
        let app = &app;
        async move { assert_eq!(deliver(app, &event).await.0, StatusCode::OK) }
    };

    ok(membership("e1", "created", "viewer", "active", 100)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));
    ok(membership("e2", "updated", "admin", "active", 50)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("admin"));
    // An older update arriving late changes nothing.
    ok(membership("e3", "updated", "owner", "active", 80)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("admin"));
    // A suspended or pending membership grants nothing.
    ok(membership("e4", "updated", "admin", "inactive", 40)).await;
    assert_eq!(role(&admin, operator).await, None);
    // An unrecognised role grants nothing either.
    ok(membership("e5", "updated", "superadmin", "active", 30)).await;
    assert_eq!(role(&admin, operator).await, None);
    assert_eq!(outcome(&admin, "e5").await, "membership_role_unknown");
    ok(membership("e6", "updated", "operator", "active", 20)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("operator"));

    ok(membership("e7", "deleted", "operator", "active", 10)).await;
    assert_eq!(role(&admin, operator).await, None);
    // Neither an older nor a newer event revives a deleted membership.
    ok(membership("e8", "created", "owner", "active", 60)).await;
    ok(membership("e9", "updated", "owner", "active", 0)).await;
    assert_eq!(role(&admin, operator).await, None);
}

/// Story 66.6 AC5a — an unknown role slug is logged and not applied, and never
/// removes or changes the role the member already has.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_keeps_the_existing_role(admin: PgPool) {
    let logs = logs();
    let (_, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let ok = |event: Value| {
        let app = &app;
        async move { assert_eq!(deliver(app, &event).await.0, StatusCode::OK) }
    };
    let roles = "SELECT count(*) FROM operator_org_roles";

    ok(membership("k1", "created", "operator", "active", 100)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("operator"));
    assert_eq!(outcome(&admin, "k1").await, "membership_synced");

    let unknown = membership("k2", "updated", "keeps_role_slug", "active", 80);
    ok(unknown.clone()).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("operator"));
    assert_eq!(count(&admin, roles).await, 1);
    assert_eq!(outcome(&admin, "k2").await, "membership_role_unknown");
    let text = logs.text();
    let warning = text
        .lines()
        // The slug is this test's own; the log is shared by the whole binary.
        .find(|line| line.contains("keeps_role_slug"))
        .unwrap_or_else(|| panic!("no warning names the unknown slug"));
    assert!(warning.contains("WARN"), "{warning}");
    assert!(warning.contains("workos_webhook.unknown_role"), "{warning}");
    assert!(warning.contains("user_1"), "{warning}");
    assert!(warning.contains("org_01"), "{warning}");
    assert!(!warning.contains("ada@acme.test"), "{warning}");
    // The event is processed: a repeat delivery is a duplicate.
    let (status, response) = deliver(&app, &unknown).await;
    assert_eq!(status, StatusCode::OK);
    assert!(response.contains("duplicate"), "{response}");
    assert_eq!(role(&admin, operator).await.as_deref(), Some("operator"));

    // A later known role applies as usual.
    ok(membership("k3", "updated", "admin", "active", 60)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("admin"));
    // Unknown again, then suspended in WorkOS: the role is removed.
    ok(membership("k4", "updated", "keeps_role_slug", "active", 40)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("admin"));
    ok(membership(
        "k5",
        "updated",
        "keeps_role_slug",
        "inactive",
        30,
    ))
    .await;
    assert_eq!(role(&admin, operator).await, None);
    assert_eq!(outcome(&admin, "k5").await, "membership_removed");

    ok(membership("k6", "updated", "viewer", "active", 20)).await;
    ok(membership("k7", "updated", "keeps_role_slug", "active", 10)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));
    // Deleted in WorkOS: the role is removed, and stays removed.
    ok(membership("k8", "deleted", "keeps_role_slug", "active", 5)).await;
    assert_eq!(role(&admin, operator).await, None);
    assert_eq!(outcome(&admin, "k8").await, "membership_removed");
    ok(membership("k9", "updated", "owner", "active", 0)).await;
    assert_eq!(role(&admin, operator).await, None);
    assert_eq!(count(&admin, roles).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_creates_no_role(admin: PgPool) {
    let (_, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let roles = "SELECT count(*) FROM operator_org_roles";

    for (id, kind) in [("n1", "created"), ("n2", "updated")] {
        let event = membership(id, kind, "creates_no_role_slug", "active", 50);
        assert_eq!(deliver(&app, &event).await.0, StatusCode::OK);
        assert_eq!(role(&admin, operator).await, None);
        assert_eq!(count(&admin, roles).await, 0);
        assert_eq!(outcome(&admin, id).await, "membership_role_unknown");
    }
    // A membership with no role at all is handled the same way.
    let mut without = membership("n3", "updated", "viewer", "active", 40);
    without["data"]
        .as_object_mut()
        .unwrap()
        .remove("role")
        .unwrap();
    assert_eq!(deliver(&app, &without).await.0, StatusCode::OK);
    assert_eq!(count(&admin, roles).await, 0);
    assert_eq!(outcome(&admin, "n3").await, "membership_role_unknown");

    // A known role then applies as usual.
    let known = membership("n4", "updated", "viewer", "active", 10);
    assert_eq!(deliver(&app, &known).await.0, StatusCode::OK);
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn user_deletion_session_revocation_and_unknown_events(admin: PgPool) {
    let (_, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    for (token, sid) in [("t1", "session_01"), ("t2", "session_02")] {
        sqlx::query(
            "INSERT INTO operator_sessions (operator_id, token_hash, expires_at) \
             VALUES ($1, $2, now() + interval '1 hour')",
        )
        .bind(operator)
        .bind(hex::encode(Sha256::digest(sid.as_bytes())))
        .execute(&admin)
        .await
        .unwrap_or_else(|e| panic!("{token}: {e}"));
    }
    let revoked = "SELECT count(*) FROM operator_sessions WHERE revoked_at IS NOT NULL";

    let session = event("e_s", "session.revoked", json!({ "id": "session_01" }));
    assert_eq!(deliver(&app, &session).await.0, StatusCode::OK);
    assert_eq!(count(&admin, revoked).await, 1);

    let deleted = event("e_u", "user.deleted", json!({ "id": "user_1" }));
    assert_eq!(deliver(&app, &deleted).await.0, StatusCode::OK);
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM operators WHERE deactivated_at IS NOT NULL"
        )
        .await,
        1
    );
    assert_eq!(count(&admin, revoked).await, 2);
    // Story 66.6 AC5a — the deletion is recorded as a tombstone as well.
    assert_eq!(outcome(&admin, "e_u").await, "operator_deactivated");
    let tombstones = "SELECT count(*) FROM workos_deleted_users";
    assert_eq!(count(&admin, tombstones).await, 1);
    // A user no operator is mapped to gets a tombstone and nothing else.
    let unmapped = event("e_n", "user.deleted", json!({ "id": "user_unmapped" }));
    assert_eq!(deliver(&app, &unmapped).await.0, StatusCode::OK);
    assert_eq!(outcome(&admin, "e_n").await, "user_tombstoned_unmapped");
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM workos_deleted_users WHERE workos_user_id = 'user_unmapped'"
        )
        .await,
        1
    );
    assert_eq!(count(&admin, "SELECT count(*) FROM operators").await, 1);
    // A redelivery is a duplicate; another event for the same user says the
    // tombstone was there.
    let (status, response) = deliver(&app, &unmapped).await;
    assert_eq!(status, StatusCode::OK);
    assert!(response.contains("duplicate"), "{response}");
    let again = event("e_n2", "user.deleted", json!({ "id": "user_unmapped" }));
    assert_eq!(deliver(&app, &again).await.0, StatusCode::OK);
    assert_eq!(outcome(&admin, "e_n2").await, "user_already_tombstoned");
    let again = event("e_u2", "user.deleted", json!({ "id": "user_1" }));
    assert_eq!(deliver(&app, &again).await.0, StatusCode::OK);
    assert_eq!(
        outcome(&admin, "e_u2").await,
        "operator_already_deactivated"
    );
    assert_eq!(count(&admin, tombstones).await, 2);

    let unknown = event("e_x", "organization.updated", json!({ "id": "org_01" }));
    assert_eq!(deliver(&app, &unknown).await.0, StatusCode::OK);
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM workos_webhook_events \
             WHERE event_id = 'e_x' AND processed_at IS NOT NULL AND outcome = 'ignored'"
        )
        .await,
        1
    );
    assert!(mail(&app.resend).await.is_empty());
}

// ---------------------------------------------------------------------------
// Story 66.6 AC5a — user.deleted is recorded as a tombstone
// ---------------------------------------------------------------------------

/// The tombstone, the deactivation and the event's idempotency record are one
/// transaction: when the record cannot be written, nothing of the deletion
/// stays, the event is not processed, and a redelivery does all of it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deletion_and_its_event_record_commit_together_or_not_at_all(admin: PgPool) {
    member_fixture(&admin).await;
    let app = app(&admin).await;
    // Refuse to mark any event processed, as a crash at that point would.
    admin
        .execute(
            "CREATE FUNCTION refuse_processed() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN \
                 IF NEW.processed_at IS NOT NULL THEN RAISE EXCEPTION 'not recorded'; END IF; \
                 RETURN NEW; \
             END $$; \
             CREATE TRIGGER refuse_processed BEFORE UPDATE ON workos_webhook_events \
                 FOR EACH ROW EXECUTE FUNCTION refuse_processed()",
        )
        .await
        .unwrap();
    let mapped = event("a_m", "user.deleted", json!({ "id": "user_1" }));
    let unmapped = event("a_u", "user.deleted", json!({ "id": "user_unmapped" }));
    let tombstones = "SELECT count(*) FROM workos_deleted_users";
    let deactivated = "SELECT count(*) FROM operators WHERE deactivated_at IS NOT NULL";
    let processed = "SELECT count(*) FROM workos_webhook_events WHERE processed_at IS NOT NULL";

    for event in [&mapped, &unmapped] {
        let (status, _) = deliver(&app, event).await;
        assert!(status.is_server_error(), "{status}");
    }
    assert_eq!(count(&admin, tombstones).await, 0);
    assert_eq!(count(&admin, deactivated).await, 0);
    assert_eq!(count(&admin, processed).await, 0);

    admin
        .execute("DROP TRIGGER refuse_processed ON workos_webhook_events")
        .await
        .unwrap();
    for event in [&mapped, &unmapped] {
        let (status, response) = deliver(&app, event).await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.contains("processed"), "{response}");
    }
    assert_eq!(count(&admin, tombstones).await, 2);
    assert_eq!(count(&admin, deactivated).await, 1);
    assert_eq!(count(&admin, processed).await, 2);
    assert_eq!(outcome(&admin, "a_m").await, "operator_deactivated");
    assert_eq!(outcome(&admin, "a_u").await, "user_tombstoned_unmapped");
}

/// A membership of a deleted user grants nothing and changes no role. Its
/// removal still applies.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_membership_event_for_a_deleted_user_grants_nothing(admin: PgPool) {
    let (_, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let ok = |event: Value| {
        let app = &app;
        async move { assert_eq!(deliver(app, &event).await.0, StatusCode::OK) }
    };

    ok(membership("d1", "created", "viewer", "active", 100)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));
    ok(event("d2", "user.deleted", json!({ "id": "user_1" }))).await;
    assert_eq!(outcome(&admin, "d2").await, "operator_deactivated");
    // The deletion itself leaves memberships and roles as they are.
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));

    ok(membership("d3", "updated", "owner", "active", 50)).await;
    assert_eq!(
        outcome(&admin, "d3").await,
        "membership_not_applied_user_deleted"
    );
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));

    ok(membership("d4", "deleted", "owner", "active", 10)).await;
    assert_eq!(outcome(&admin, "d4").await, "membership_removed");
    assert_eq!(role(&admin, operator).await, None);
}

const RUNBOOK_ROLE: &str = "rls_workos_webhook_runbook_app";

/// The merged migrations apply in order on an empty database, and a runtime
/// role set up as the runbook says (section 1.1, role created before the
/// migrations: schema usage and default privileges only) can do everything the
/// receiver does for `user.deleted` and membership events.
#[sqlx::test(migrations = false)]
async fn the_receiver_runs_under_a_runtime_role_granted_as_the_runbook_says(admin: PgPool) {
    admin
        .execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {RUNBOOK_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$; \
                 GRANT USAGE ON SCHEMA public TO {RUNBOOK_ROLE}; \
                 ALTER DEFAULT PRIVILEGES IN SCHEMA public \
                     GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO {RUNBOOK_ROLE}; \
                 ALTER DEFAULT PRIVILEGES IN SCHEMA public \
                     GRANT USAGE, SELECT ON SEQUENCES TO {RUNBOOK_ROLE}"
            )
            .as_str(),
        )
        .await
        .expect("create the runtime role");
    let migrator = sqlx::migrate!("../../crates/storage/migrations");
    let versions: Vec<i64> = migrator.migrations.iter().map(|m| m.version).collect();
    let at = |version: i64| versions.iter().position(|v| *v == version).unwrap();
    assert!(versions.windows(2).all(|pair| pair[0] < pair[1]));
    // Provisioning (66.6), the receiver's tables (66.3), then tombstones (66.6).
    assert_eq!(at(20261229038000), at(20261229037000) + 1);
    assert_eq!(at(20261229039000), at(20261229038000) + 1);
    migrator
        .run(&admin)
        .await
        .expect("every migration applies on an empty database");

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {RUNBOOK_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("runtime pool");
    let acting: (String, bool, bool) = sqlx::query_as(
        "SELECT rolname::text, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(acting, (RUNBOOK_ROLE.to_string(), false, false));

    let (_, operator) = member_fixture(&admin).await;
    let app = app_on(pool).await;
    for (id, kind, data, expected) in [
        (
            "r1",
            "organization_membership.created",
            json!({
                "id": "om_1", "user_id": "user_1", "organization_id": "org_01",
                "role": { "slug": "viewer" }, "status": "active",
            }),
            "membership_synced",
        ),
        (
            "r2",
            "user.deleted",
            json!({ "id": "user_1" }),
            "operator_deactivated",
        ),
        (
            "r3",
            "user.deleted",
            json!({ "id": "user_unmapped" }),
            "user_tombstoned_unmapped",
        ),
    ] {
        let (status, response) = deliver(&app, &event(id, kind, data)).await;
        assert_eq!(status, StatusCode::OK, "{id}: {response}");
        assert_eq!(outcome(&admin, id).await, expected);
    }
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));
    assert_eq!(
        count(&admin, "SELECT count(*) FROM workos_deleted_users").await,
        2
    );
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM operators WHERE deactivated_at IS NOT NULL"
        )
        .await,
        1
    );
}
