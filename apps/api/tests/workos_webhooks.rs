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
use anseo_storage::repositories::workos_memberships::{self, RoleDecision};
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
// Not six digits like a real code: plain digits can appear by chance in
// captured log text (a timestamp, a duration), and the leak check below
// would then report a leak that is not one. The receiver treats the code
// as text.
const CODE: &str = "CODE-FOR-TEST-918273";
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
            // No timestamps: no test reads a time, and digits that change on
            // every run make text searches less exact (a six-digit fake code
            // once matched the microseconds of another test's line).
            .without_time()
            // No colour codes: the assertions search for plain `name=value`
            // text. Without this the output depends on `NO_COLOR` in the
            // environment of the test run.
            .with_ansi(false)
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

// ---------------------------------------------------------------------------
// Delivery order (AC5): the final role is a function of the events received
// ---------------------------------------------------------------------------

/// One membership event of a scenario: the membership, the event kind, the
/// role slug, the status, and the event time in seconds after the scenario
/// starts.
type Step = (&'static str, &'static str, &'static str, &'static str, i64);

const CUSTOM_ROLE: &str = "contractor";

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

/// A member of `org` that no other delivery order touches, holding one brand
/// grant and, when given, a role that no stored event accounts for.
async fn scenario_member(admin: &PgPool, org: Uuid, run: &str, held: Option<&str>) -> Uuid {
    let operator: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(run)
    .bind(format!("{run}@acme.test"))
    .bind(format!("user_{run}"))
    .fetch_one(admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(operator)
        .bind(Uuid::new_v4())
        .bind(org)
        .execute(admin)
        .await
        .unwrap();
    if let Some(held) = held {
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, $3::org_role)",
        )
        .bind(operator)
        .bind(org)
        .bind(held)
        .execute(admin)
        .await
        .unwrap();
    }
    operator
}

fn step_event(run: &str, event_id: &str, step: &Step, start: chrono::DateTime<Utc>) -> Value {
    let (membership, kind, role, status, at) = *step;
    json!({
        "id": event_id,
        "event": format!("organization_membership.{kind}"),
        "created_at": (start + TimeDelta::seconds(at)).to_rfc3339(),
        "data": {
            "id": format!("{run}_{membership}"),
            "user_id": format!("user_{run}"),
            "organization_id": "org_01",
            "role": { "slug": role },
            "status": status,
        },
    })
}

/// `(role, number of brand grants)`.
async fn access(admin: &PgPool, operator: Uuid) -> (Option<String>, i64) {
    let grants = sqlx::query_scalar("SELECT count(*) FROM brand_grants WHERE operator_id = $1")
        .bind(operator)
        .fetch_one(admin)
        .await
        .unwrap();
    (role(admin, operator).await, grants)
}

/// Deliver `steps` in every order, each order to a member of its own, and
/// require the same final role and brand grants. With `replay`, also deliver
/// every event again, as the same event and as a new event with the same
/// content, and require that nothing changes.
#[allow(clippy::too_many_arguments)]
async fn assert_every_order(
    app: &App,
    admin: &PgPool,
    org: Uuid,
    name: &str,
    held: Option<&str>,
    steps: &[Step],
    expected: (Option<&str>, i64),
    replay: bool,
) {
    let start = Utc::now() - TimeDelta::hours(1);
    let expected = (expected.0.map(str::to_string), expected.1);
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let run = format!("{name}{n}");
        let operator = scenario_member(admin, org, &run, held).await;
        for &i in &order {
            let event = step_event(&run, &format!("{run}_e{i}"), &steps[i], start);
            assert_eq!(deliver(app, &event).await.0, StatusCode::OK);
        }
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: delivery order {order:?}"
        );
        if !replay {
            continue;
        }
        for &i in order.iter().rev() {
            let same = step_event(&run, &format!("{run}_e{i}"), &steps[i], start);
            let (status, response) = deliver(app, &same).await;
            assert_eq!(status, StatusCode::OK);
            assert!(response.contains("duplicate"), "{response}");
            let again = step_event(&run, &format!("{run}_again{i}"), &steps[i], start);
            assert_eq!(deliver(app, &again).await.0, StatusCode::OK);
            assert_eq!(
                access(admin, operator).await,
                expected,
                "{name}: order {order:?}, then event {i} again"
            );
        }
    }
}

/// Audit round 6, D1, scenario A — the member is removed and then added again
/// with a custom role. The removal counts whenever it arrives.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_removal_counts_in_any_order_around_an_unknown_role(admin: PgPool) {
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let removed: [Step; 2] = [
        ("om_1", "deleted", "owner", "active", 20),
        ("om_2", "created", CUSTOM_ROLE, "active", 30),
    ];
    // `owner` is already held; the event that granted it is not replayed.
    assert_every_order(
        &app,
        &admin,
        org,
        "held",
        Some("owner"),
        &removed,
        (None, 0),
        true,
    )
    .await;
    // The same with the event that granted `owner` in the set.
    let all: [Step; 3] = [
        ("om_1", "created", "owner", "active", 10),
        removed[0],
        removed[1],
    ];
    assert_every_order(&app, &admin, org, "full", None, &all, (None, 0), true).await;
    // The removal is recorded as a removal, not as an unknown role.
    assert_eq!(outcome(&admin, "held1_e0").await, "membership_removed");
    assert_eq!(outcome(&admin, "held1_e1").await, "membership_role_unknown");
}

/// Audit round 6, D1, scenario B — one membership is suspended and then made
/// active again with a custom role. The suspension counts whenever it arrives,
/// and a suspension keeps the brand grants.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_suspension_counts_in_any_order_around_an_unknown_role(admin: PgPool) {
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let steps: [Step; 3] = [
        ("om_1", "created", "owner", "active", 10),
        ("om_1", "updated", "owner", "inactive", 20),
        ("om_1", "updated", CUSTOM_ROLE, "active", 30),
    ];
    assert_every_order(&app, &admin, org, "susp", None, &steps, (None, 1), true).await;
}

/// Audit round 6, D1 — a downgrade to a known role counts whenever it arrives.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_downgrade_counts_in_any_order_around_an_unknown_role(admin: PgPool) {
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let steps: [Step; 3] = [
        ("om_1", "created", "owner", "active", 10),
        ("om_1", "updated", "viewer", "active", 20),
        ("om_1", "updated", CUSTOM_ROLE, "active", 30),
    ];
    assert_every_order(
        &app,
        &admin,
        org,
        "down",
        None,
        &steps,
        (Some("viewer"), 1),
        true,
    )
    .await;
}

/// Story 66.6 AC5a — with nothing else known, an unknown role leaves a role the
/// member already holds exactly as it is, and says so in a warning.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_alone_keeps_a_role_held_before(admin: PgPool) {
    let logs = logs();
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let steps: [Step; 2] = [
        ("om_1", "created", "held_before_slug", "active", 10),
        ("om_1", "updated", "held_before_slug", "active", 20),
    ];
    assert_every_order(
        &app,
        &admin,
        org,
        "alone",
        Some("owner"),
        &steps,
        (Some("owner"), 1),
        true,
    )
    .await;
    assert_eq!(
        outcome(&admin, "alone0_e0").await,
        "membership_role_unknown"
    );
    let text = logs.text();
    let warning = text
        .lines()
        .find(|line| line.contains("held_before_slug"))
        .unwrap_or_else(|| panic!("no warning names the unknown slug"));
    assert!(warning.contains("WARN"), "{warning}");
    assert!(warning.contains("workos_webhook.unknown_role"), "{warning}");
    assert!(warning.contains("user_alone0"), "{warning}");
    assert!(!warning.contains("@acme.test"), "{warning}");
}

/// Two memberships and five events, in all 120 orders: one final state.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn every_delivery_order_of_one_set_of_events_gives_one_role(admin: PgPool) {
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let steps: [Step; 5] = [
        ("om_1", "created", "owner", "active", 10),
        ("om_1", "updated", CUSTOM_ROLE, "active", 20),
        ("om_1", "updated", "owner", "inactive", 30),
        ("om_2", "created", "admin", "active", 40),
        ("om_2", "updated", CUSTOM_ROLE, "active", 50),
    ];
    assert_every_order(
        &app,
        &admin,
        org,
        "set",
        None,
        &steps,
        (Some("admin"), 1),
        false,
    )
    .await;
    // The same set with the second membership deleted instead of promoted. A
    // deletion removes the brand grants in every order.
    let steps: [Step; 5] = [
        steps[0],
        steps[1],
        steps[2],
        ("om_2", "deleted", "admin", "active", 40),
        steps[4],
    ];
    assert_every_order(&app, &admin, org, "gone", None, &steps, (None, 0), false).await;
}

/// Two events for one membership with the same event time: the result does not
/// depend on which arrives first, and it is the one that grants less.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn events_with_the_same_time_give_the_same_role_in_either_order(admin: PgPool) {
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let roles: [Step; 2] = [
        ("om_1", "updated", "owner", "active", 10),
        ("om_1", "updated", "viewer", "active", 10),
    ];
    assert_every_order(
        &app,
        &admin,
        org,
        "tie",
        None,
        &roles,
        (Some("viewer"), 1),
        true,
    )
    .await;
    let suspended: [Step; 2] = [
        ("om_1", "updated", "owner", "active", 10),
        ("om_1", "updated", "owner", "inactive", 10),
    ];
    assert_every_order(&app, &admin, org, "off", None, &suspended, (None, 1), true).await;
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

// ---------------------------------------------------------------------------
// Delivery order, tie cases (audit round 7, D1): the stored rows too
// ---------------------------------------------------------------------------

/// A stored membership: the membership (without the run prefix), role slug,
/// active, deleted, and the event time in seconds after the scenario starts.
type StoredRow = (String, Option<String>, bool, bool, i64);

async fn stored_rows(admin: &PgPool, run: &str, start: chrono::DateTime<Utc>) -> Vec<StoredRow> {
    let rows: Vec<StoredRow> = sqlx::query_as(
        "SELECT membership_id, role_slug, active, deleted, \
                round(extract(epoch FROM last_event_at - $2))::bigint \
         FROM workos_memberships WHERE workos_user_id = $1 ORDER BY membership_id",
    )
    .bind(format!("user_{run}"))
    .bind(start)
    .fetch_all(admin)
    .await
    .unwrap();
    let prefix = format!("{run}_");
    rows.into_iter()
        .map(|(id, role, active, deleted, at)| {
            let membership = id.strip_prefix(&prefix).unwrap().to_string();
            (membership, role, active, deleted, at)
        })
        .collect()
}

/// Deliver `steps` in every order, each order to a member of its own. Every
/// order must give the `expected` role and brand grants and the same stored
/// rows (role slug, active, deleted, event time). Each event delivered again
/// under a new event id must change neither. Returns the rows.
async fn assert_every_order_stores_one_state(
    app: &App,
    admin: &PgPool,
    org: Uuid,
    name: &str,
    steps: &[Step],
    expected: (Option<&str>, i64),
) -> Vec<StoredRow> {
    let start = Utc::now() - TimeDelta::hours(1);
    let expected = (expected.0.map(str::to_string), expected.1);
    let mut first: Option<Vec<StoredRow>> = None;
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let run = format!("{name}{n}");
        let operator = scenario_member(admin, org, &run, None).await;
        for &i in &order {
            let event = step_event(&run, &format!("{run}_e{i}"), &steps[i], start);
            assert_eq!(deliver(app, &event).await.0, StatusCode::OK);
        }
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: delivery order {order:?}"
        );
        let rows = stored_rows(admin, &run, start).await;
        for &i in order.iter().rev() {
            let again = step_event(&run, &format!("{run}_again{i}"), &steps[i], start);
            assert_eq!(deliver(app, &again).await.0, StatusCode::OK);
            assert_eq!(
                access(admin, operator).await,
                expected,
                "{name}: order {order:?}, then event {i} again"
            );
            assert_eq!(
                stored_rows(admin, &run, start).await,
                rows,
                "{name}: order {order:?}, then event {i} again"
            );
        }
        match &first {
            None => first = Some(rows),
            Some(first) => assert_eq!(&rows, first, "{name}: delivery order {order:?}"),
        }
    }
    first.expect("a set has at least one order")
}

fn stored_row(membership: &str, role: &str, active: bool, deleted: bool, at: i64) -> StoredRow {
    let role = Some(role.to_string());
    (membership.to_string(), role, active, deleted, at)
}

/// Audit round 7, D1 — events of one membership that tie on the event time,
/// and deletions that differ, leave the same stored row, role and brand grants
/// in every delivery order.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn tied_events_store_the_same_state_in_every_order(admin: PgPool) {
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let owner: Step = ("om_1", "created", "owner", "active", 10);
    let suspended_owner: Step = ("om_1", "updated", "owner", "inactive", 20);
    let suspended_viewer: Step = ("om_1", "updated", "viewer", "inactive", 20);
    let custom: Step = ("om_1", "updated", CUSTOM_ROLE, "active", 30);
    let agency: Step = ("om_1", "updated", "agency", "active", 30);

    // Two suspensions with the same time: the role later in the list is kept.
    let steps = [owner, suspended_owner, suspended_viewer];
    let rows =
        assert_every_order_stores_one_state(&app, &admin, org, "tsus", &steps, (None, 1)).await;
    assert_eq!(rows, vec![stored_row("om_1", "viewer", false, false, 20)]);

    // Two unknown slugs with the same time, and nothing else known about that
    // membership: the greater slug is kept, and neither touches the role.
    let steps = [custom, agency, ("om_2", "created", "billing", "active", 5)];
    let expected = (Some("billing"), 1);
    let rows =
        assert_every_order_stores_one_state(&app, &admin, org, "tunk", &steps, expected).await;
    assert_eq!(
        rows,
        vec![
            stored_row("om_1", CUSTOM_ROLE, true, false, 30),
            stored_row("om_2", "billing", true, false, 5),
        ]
    );

    // Two deletions with different times and slugs: the earliest is kept, and
    // the brand grants are gone in every order.
    let steps = [
        owner,
        ("om_1", "deleted", "owner", "active", 50),
        ("om_1", "deleted", "viewer", "active", 40),
    ];
    let rows =
        assert_every_order_stores_one_state(&app, &admin, org, "tdel", &steps, (None, 0)).await;
    assert_eq!(rows, vec![stored_row("om_1", "viewer", false, true, 40)]);

    // All the same-time ties together, around a known role: 120 orders.
    let steps = [owner, suspended_owner, suspended_viewer, custom, agency];
    let rows =
        assert_every_order_stores_one_state(&app, &admin, org, "tmix", &steps, (None, 1)).await;
    assert_eq!(rows, vec![stored_row("om_1", "viewer", false, false, 20)]);
}

/// Audit round 7, D1 — a deletion removes the brand grants once per membership
/// id. A second, different deletion event for the same membership id replaces
/// the stored row when it is the earlier one, and removes nothing: grants
/// given after the first deletion was applied survive it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_second_deletion_keeps_grants_given_after_the_first(admin: PgPool) {
    let (org, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let ok = |event: Value| {
        let app = &app;
        async move { assert_eq!(deliver(app, &event).await.0, StatusCode::OK) }
    };
    let grant = || async {
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(operator)
        .bind(Uuid::new_v4())
        .bind(org)
        .execute(&admin)
        .await
        .unwrap();
    };
    let deleted_slug = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT role_slug FROM workos_memberships WHERE membership_id = 'om_1' AND deleted",
        )
        .fetch_one(&admin)
        .await
        .unwrap()
    };

    grant().await;
    ok(membership("g1", "created", "owner", "active", 100)).await;
    let owner = (Some("owner".to_string()), 1);
    assert_eq!(access(&admin, operator).await, owner);
    ok(membership("g2", "deleted", "owner", "active", 50)).await;
    assert_eq!(access(&admin, operator).await, (None, 0));

    // The member is added again (a new membership id) and is given a grant.
    let mut readded = membership("g3", "created", "viewer", "active", 30);
    readded["data"]["id"] = json!("om_2");
    ok(readded).await;
    grant().await;
    let after = (Some("viewer".to_string()), 1);
    assert_eq!(access(&admin, operator).await, after);

    // An earlier deletion of the first membership arrives late. It is the one
    // that is kept, and the grant survives.
    ok(membership("g4", "deleted", "admin", "active", 60)).await;
    assert_eq!(deleted_slug().await.as_deref(), Some("admin"));
    assert_eq!(access(&admin, operator).await, after);
    // Later deletions change nothing.
    ok(membership("g5", "deleted", "billing", "active", 40)).await;
    ok(membership("g6", "deleted", "admin", "active", 55)).await;
    assert_eq!(deleted_slug().await.as_deref(), Some("admin"));
    assert_eq!(access(&admin, operator).await, after);
}

// ---------------------------------------------------------------------------
// The unknown-role warning (audit round 8, D1): from the event, on every path
// ---------------------------------------------------------------------------

/// The `workos_webhook.unknown_role` lines logged for one event id. The log is
/// shared by the whole binary, so the event ids used here are this test's own.
fn unknown_role_warnings(logs: &Logs, event_id: &str) -> Vec<String> {
    logs.text()
        .lines()
        .filter(|line| line.contains("workos_webhook.unknown_role") && line.contains(event_id))
        .map(str::to_string)
        .collect()
}

/// The one warning for `event_id`, with every field an operator needs to find
/// the membership in WorkOS, and nothing else about the member.
fn assert_unknown_role_warning(logs: &Logs, event_id: &str, run: &str, slug: &str) {
    let warnings = unknown_role_warnings(logs, event_id);
    assert_eq!(warnings.len(), 1, "{event_id}: {warnings:?}");
    let warning = &warnings[0];
    assert!(warning.contains("WARN"), "{warning}");
    for field in [
        format!("event_id={event_id} "),
        format!("membership_id={run}_om_1 "),
        format!("workos_user_id=user_{run} "),
        "workos_org_id=org_01 ".to_string(),
        // The slug is quoted, so an empty one shows.
        format!("role_slug=\"{slug}\""),
    ] {
        assert!(warning.contains(&field), "no {field}: {warning}");
    }
    assert!(!warning.contains("@acme.test"), "{warning}");
    for secret in SECRETS {
        assert!(!warning.contains(secret), "{warning}");
    }
}

/// Audit round 8, D1 — an unknown role slug is logged when the member is not
/// mapped yet, in both delivery orders around a known role, although the
/// final stored row does not hold the slug. Once the member is mapped, the
/// last known role is granted.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_is_logged_before_the_member_is_mapped(admin: PgPool) {
    const SLUG: &str = "unmapped_warned_slug";
    let logs = logs();
    let app = app(&admin).await;
    let start = Utc::now() - TimeDelta::hours(1);
    let steps: [Step; 2] = [
        ("om_1", "created", "owner", "active", 10),
        ("om_1", "updated", SLUG, "active", 20),
    ];
    // Neither the organization nor the users exist yet.
    let runs = [("d1fwd", [0, 1]), ("d1rev", [1, 0])];
    for (run, order) in runs {
        for i in order {
            let id = format!("{run}_e{i}");
            let event = step_event(run, &id, &steps[i], start);
            assert_eq!(deliver(&app, &event).await.0, StatusCode::OK);
            assert_eq!(outcome(&admin, &id).await, "membership_recorded_unmapped");
        }
        assert_unknown_role_warning(logs, &format!("{run}_e1"), run, SLUG);
        // The known role logs no such warning.
        assert!(unknown_role_warnings(logs, &format!("{run}_e0")).is_empty());
        // The stored row holds the known role in both orders, not the slug.
        assert_eq!(
            stored_rows(&admin, run, start).await,
            vec![stored_row("om_1", "owner", true, false, 10)],
            "{run}"
        );
    }
    assert_eq!(
        count(&admin, "SELECT count(*) FROM operator_org_roles").await,
        0
    );

    // The member is mapped, and the stored state is applied by the function
    // the worker sweep calls for a member mapped after the events arrived.
    let (org, _) = member_fixture(&admin).await;
    for (run, _) in runs {
        let operator = scenario_member(&admin, org, run, None).await;
        let user = format!("user_{run}");
        let mut tx = admin.begin().await.unwrap();
        workos_memberships::lock_member(&mut tx, &user, "org_01")
            .await
            .unwrap();
        let sync = workos_memberships::apply_role(&mut tx, &user, "org_01", operator, org)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(sync.decision, RoleDecision::Grant("owner".into()), "{run}");
        // The slug is not stored, so only the receiver could have logged it.
        assert!(sync.unknown_roles.is_empty(), "{run}: {sync:?}");
        assert_eq!(role(&admin, operator).await.as_deref(), Some("owner"));
    }
}

/// Audit round 8, D1 — the warning for a mapped member is the same line, with
/// the same fields, and the outcome is unchanged.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_is_logged_for_a_mapped_member(admin: PgPool) {
    const SLUG: &str = "mapped_warned_slug";
    let logs = logs();
    let (org, _) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let start = Utc::now() - TimeDelta::hours(1);
    let steps: [Step; 2] = [
        ("om_1", "created", "owner", "active", 10),
        ("om_1", "updated", SLUG, "active", 20),
    ];
    for (run, order) in [("d1mfwd", [0, 1]), ("d1mrev", [1, 0])] {
        let operator = scenario_member(&admin, org, run, None).await;
        for i in order {
            let event = step_event(run, &format!("{run}_e{i}"), &steps[i], start);
            assert_eq!(deliver(&app, &event).await.0, StatusCode::OK);
        }
        assert_eq!(
            outcome(&admin, &format!("{run}_e0")).await,
            "membership_synced"
        );
        assert_eq!(
            outcome(&admin, &format!("{run}_e1")).await,
            "membership_role_unknown"
        );
        assert_unknown_role_warning(logs, &format!("{run}_e1"), run, SLUG);
        assert!(unknown_role_warnings(logs, &format!("{run}_e0")).is_empty());
        assert_eq!(role(&admin, operator).await.as_deref(), Some("owner"));
    }

    // A membership without a role is warned about too, with an empty slug.
    let operator = scenario_member(&admin, org, "d1mnone", None).await;
    let mut without = step_event("d1mnone", "d1mnone_e0", &steps[1], start);
    without["data"]
        .as_object_mut()
        .unwrap()
        .remove("role")
        .unwrap();
    assert_eq!(deliver(&app, &without).await.0, StatusCode::OK);
    assert_unknown_role_warning(logs, "d1mnone_e0", "d1mnone", "");
    assert_eq!(role(&admin, operator).await, None);

    // Suspended or deleted with the same slug: that informs the role, so it
    // is not an unknown-role warning.
    let operator = scenario_member(&admin, org, "d1moff", None).await;
    let informing: [Step; 2] = [
        ("om_1", "updated", SLUG, "inactive", 30),
        ("om_1", "deleted", SLUG, "active", 40),
    ];
    for (i, step) in informing.iter().enumerate() {
        let id = format!("d1moff_e{i}");
        let event = step_event("d1moff", &id, step, start);
        assert_eq!(deliver(&app, &event).await.0, StatusCode::OK);
        assert_eq!(outcome(&admin, &id).await, "membership_removed");
        assert!(unknown_role_warnings(logs, &id).is_empty());
    }
    assert_eq!(role(&admin, operator).await, None);
}

/// Audit round 8, D1 — the warning is written when an event is handled. A
/// repeat delivery of a processed event id is answered as a duplicate and
/// warns nothing more; the same content under a new event id is a new event
/// and has its own warning. Mapped or not makes no difference.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_repeat_delivery_does_not_repeat_the_unknown_role_warning(admin: PgPool) {
    const SLUG: &str = "repeat_warned_slug";
    let logs = logs();
    let app = app(&admin).await;
    let start = Utc::now() - TimeDelta::hours(1);
    let step: Step = ("om_1", "updated", SLUG, "active", 20);
    let deliver_twice_then_again = |run: &'static str| {
        let app = &app;
        async move {
            let first = format!("{run}_first");
            let event = step_event(run, &first, &step, start);
            assert_eq!(deliver(app, &event).await.0, StatusCode::OK);
            assert_unknown_role_warning(logs, &first, run, SLUG);
            for _ in 0..2 {
                let (status, response) = deliver(app, &event).await;
                assert_eq!(status, StatusCode::OK);
                assert!(response.contains("duplicate"), "{response}");
            }
            assert_unknown_role_warning(logs, &first, run, SLUG);

            // The same content as a new event: nothing is written to the
            // stored row, and the event is still warned about.
            let second = format!("{run}_second");
            let again = step_event(run, &second, &step, start);
            assert_eq!(deliver(app, &again).await.0, StatusCode::OK);
            assert_unknown_role_warning(logs, &second, run, SLUG);
            assert_unknown_role_warning(logs, &first, run, SLUG);
        }
    };

    // Not mapped yet.
    deliver_twice_then_again("d1dupu").await;
    assert_eq!(
        outcome(&admin, "d1dupu_second").await,
        "membership_recorded_unmapped"
    );
    // Mapped.
    let (org, _) = member_fixture(&admin).await;
    scenario_member(&admin, org, "d1dupm", None).await;
    deliver_twice_then_again("d1dupm").await;
    assert_eq!(
        outcome(&admin, "d1dupm_second").await,
        "membership_role_unknown"
    );
}

// ---------------------------------------------------------------------------
// Story 66.6 — membership events for a WorkOS user who was deleted (a
// tombstone): the rule lives in the shared module, and the receiver reports it
// ---------------------------------------------------------------------------

/// A membership event of `user` in `org_01`, created `age_secs` ago.
fn member_event(
    id: &str,
    kind: &str,
    membership_id: &str,
    user: &str,
    role: &str,
    status: &str,
    age_secs: i64,
) -> Value {
    let mut event = event(
        id,
        &format!("organization_membership.{kind}"),
        json!({
            "id": membership_id,
            "user_id": user,
            "organization_id": "org_01",
            "role": { "slug": role },
            "status": status,
        }),
    );
    event["created_at"] = json!((Utc::now() - TimeDelta::seconds(age_secs)).to_rfc3339());
    event
}

/// A second operator in the organization of `member_fixture`.
async fn another_member(admin: &PgPool, user: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id) VALUES ($1, $2, $1) RETURNING id",
    )
    .bind(user)
    .bind(format!("{user}@acme.test"))
    .fetch_one(admin)
    .await
    .unwrap()
}

async fn brand_grant(admin: &PgPool, operator: Uuid, org: Uuid) {
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(operator)
        .bind(Uuid::new_v4())
        .bind(org)
        .execute(admin)
        .await
        .unwrap();
}

/// `(role, number of brand grants)` of one operator.
async fn role_and_grants(admin: &PgPool, operator: Uuid) -> (Option<String>, i64) {
    let grants = sqlx::query_scalar("SELECT count(*) FROM brand_grants WHERE operator_id = $1")
        .bind(operator)
        .fetch_one(admin)
        .await
        .unwrap();
    (role(admin, operator).await, grants)
}

/// Decision of Story 66.6, phase B — an event with a role slug that is not an
/// Anseo role says nothing about the role, for a deleted user as for anyone:
/// the outcome is `membership_role_unknown`, the warning of Story 66.3 is
/// logged from the event, and nothing changes. This holds with an operator
/// mapped to the deleted user and without one.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_event_for_a_deleted_user_is_logged_and_changes_nothing(admin: PgPool) {
    const SLUG: &str = "slug_for_a_deleted_user";
    let logs = logs();
    let (_, operator) = member_fixture(&admin).await;
    let app = app(&admin).await;
    let ok = |event: Value| {
        let app = &app;
        async move { assert_eq!(deliver(app, &event).await.0, StatusCode::OK) }
    };

    ok(membership("tu1", "created", "viewer", "active", 100)).await;
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));
    ok(event("tu2", "user.deleted", json!({ "id": "user_1" }))).await;

    // The same membership, now with an unknown slug.
    ok(membership(
        "tu3_unknown_deleted",
        "updated",
        SLUG,
        "active",
        50,
    ))
    .await;
    assert_eq!(
        outcome(&admin, "tu3_unknown_deleted").await,
        "membership_role_unknown"
    );
    // A second membership of the deleted user with nothing but that slug.
    ok(member_event(
        "tu4_unknown_deleted",
        "created",
        "om_other",
        "user_1",
        SLUG,
        "active",
        40,
    ))
    .await;
    assert_eq!(
        outcome(&admin, "tu4_unknown_deleted").await,
        "membership_role_unknown"
    );
    assert_eq!(role(&admin, operator).await.as_deref(), Some("viewer"));

    // A deleted user that no operator is mapped to.
    ok(event(
        "tu5",
        "user.deleted",
        json!({ "id": "user_never_mapped" }),
    ))
    .await;
    assert_eq!(outcome(&admin, "tu5").await, "user_tombstoned_unmapped");
    ok(member_event(
        "tu6_unknown_deleted",
        "created",
        "om_never",
        "user_never_mapped",
        SLUG,
        "active",
        30,
    ))
    .await;
    assert_eq!(
        outcome(&admin, "tu6_unknown_deleted").await,
        "membership_recorded_unmapped"
    );

    for (event_id, user, membership_id) in [
        ("tu3_unknown_deleted", "user_1", "om_1"),
        ("tu4_unknown_deleted", "user_1", "om_other"),
        ("tu6_unknown_deleted", "user_never_mapped", "om_never"),
    ] {
        let warnings = unknown_role_warnings(logs, event_id);
        assert_eq!(warnings.len(), 1, "{event_id}: {warnings:?}");
        let warning = &warnings[0];
        assert!(warning.contains("WARN"), "{warning}");
        for field in [
            format!("event_id={event_id} "),
            format!("membership_id={membership_id} "),
            format!("workos_user_id={user} "),
            format!("role_slug=\"{SLUG}\""),
        ] {
            assert!(warning.contains(&field), "no {field}: {warning}");
        }
    }
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM operator_org_roles r JOIN operators o ON o.id = r.operator_id \
             WHERE o.workos_user_id = 'user_never_mapped'"
        )
        .await,
        0
    );
}

/// Decision of Story 66.6, phase B — a deleted user is never given a role,
/// and every removal still reaches them. With one membership deleted and
/// another one active, the stored memberships name a role. It is not written;
/// the role the user held and their brand grants are removed, in either
/// delivery order.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_removal_reaches_a_deleted_user_who_also_has_an_active_membership(admin: PgPool) {
    let (org, first) = member_fixture(&admin).await;
    let second = another_member(&admin, "user_2").await;
    let app = app(&admin).await;
    let ok = |event: Value| {
        let app = &app;
        async move { assert_eq!(deliver(app, &event).await.0, StatusCode::OK) }
    };
    let owner = (Some("owner".to_string()), 1);

    for (operator, user, n) in [(first, "user_1", 1), (second, "user_2", 2)] {
        ok(member_event(
            &format!("tr{n}_owner"),
            "created",
            &format!("om_{n}_old"),
            user,
            "owner",
            "active",
            100,
        ))
        .await;
        brand_grant(&admin, operator, org).await;
        ok(event(
            &format!("tr{n}_gone"),
            "user.deleted",
            json!({ "id": user }),
        ))
        .await;
        assert_eq!(role_and_grants(&admin, operator).await, owner);
    }
    let active = |n: i64, user: &str| {
        member_event(
            &format!("tr{n}_active"),
            "created",
            &format!("om_{n}_new"),
            user,
            "viewer",
            "active",
            50,
        )
    };
    let deleted = |n: i64, user: &str| {
        member_event(
            &format!("tr{n}_deleted"),
            "deleted",
            &format!("om_{n}_old"),
            user,
            "owner",
            "active",
            10,
        )
    };

    // The active membership first: it grants nothing and changes nothing.
    ok(active(1, "user_1")).await;
    assert_eq!(
        outcome(&admin, "tr1_active").await,
        "membership_not_applied_user_deleted"
    );
    assert_eq!(role_and_grants(&admin, first).await, owner);
    // Then the deletion: the stored memberships still name `viewer`, and the
    // removal applies all the same.
    ok(deleted(1, "user_1")).await;
    assert_eq!(outcome(&admin, "tr1_deleted").await, "membership_removed");
    assert_eq!(role_and_grants(&admin, first).await, (None, 0));

    // The deletion first, then the active membership.
    ok(deleted(2, "user_2")).await;
    assert_eq!(outcome(&admin, "tr2_deleted").await, "membership_removed");
    assert_eq!(role_and_grants(&admin, second).await, (None, 0));
    ok(active(2, "user_2")).await;
    assert_eq!(
        outcome(&admin, "tr2_active").await,
        "membership_not_applied_user_deleted"
    );
    assert_eq!(role_and_grants(&admin, second).await, (None, 0));

    // Both users end with the same stored memberships, all applied.
    for n in [1, 2] {
        let rows: Vec<(String, Option<String>, bool, bool, bool)> = sqlx::query_as(
            "SELECT membership_id, role_slug, active, deleted, applied_at IS NOT NULL \
             FROM workos_memberships WHERE workos_user_id = $1 ORDER BY membership_id",
        )
        .bind(format!("user_{n}"))
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                (
                    format!("om_{n}_new"),
                    Some("viewer".to_string()),
                    true,
                    false,
                    true
                ),
                (
                    format!("om_{n}_old"),
                    Some("owner".to_string()),
                    false,
                    true,
                    true
                ),
            ]
        );
    }
}
