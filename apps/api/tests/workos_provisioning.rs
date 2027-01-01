//! Story 66.6 — self-serve workspace provisioning for new WorkOS sign-ups.
//!
//! WorkOS and Turnstile are local stateful fakes. The API's pool acts as a
//! NOSUPERUSER NOBYPASSRLS role.
#![cfg(feature = "workos")]

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anseo_api::provisioning::{ClientIpPolicy, Provisioning, ProvisioningConfig};
use anseo_api::routes::workos_webhooks::WorkOsWebhookConfig;
use anseo_api::{router, AppState, AuthProvider};
use anseo_authn::{WorkOsConfig, WorkOsTokenVerifier};
use anseo_core::ProjectId;
use anseo_storage::repositories::workspace_provisioning::{
    DeletedUserOutcome, NewWorkspace, ProvisionOutcome, SeenMembership, Tombstone, WorkosPerson,
    WorkspaceProvisioningRepo, SEEN_AT_SAFETY_MARGIN_SECS,
};
use anseo_storage::Storage;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;
use uuid::Uuid;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

const APP_ROLE: &str = "rls_provisioning_app";
const ISSUER: &str = "https://auth.example.test";
const CLIENT_ID: &str = "client_test";
const API_KEY: &str = "sk_test_workos_api_key_value";
const TURNSTILE_SECRET: &str = "turnstile_test_secret_value";
const WEBHOOK_SECRET: &str = "whsec_test_webhook_secret_value";

// ── Fake WorkOS and Siteverify ───────────────────────────────────────────────

#[derive(Clone)]
struct FakeUser {
    id: String,
    email: String,
    verified: bool,
    first_name: Option<String>,
}

#[derive(Clone)]
struct FakeOrg {
    id: String,
    external_id: Option<String>,
}

#[derive(Clone)]
struct FakeMembership {
    id: String,
    user: String,
    org: String,
    status: String,
    role: String,
}

#[derive(Clone)]
struct FakeInvitation {
    email: String,
    state: String,
    org: String,
    accepted_user_id: Option<String>,
}

#[derive(Default)]
struct World {
    users: Vec<FakeUser>,
    orgs: Vec<FakeOrg>,
    memberships: Vec<FakeMembership>,
    invitations: Vec<FakeInvitation>,
    used_tokens: HashSet<String>,
    workos_down: bool,
    turnstile_down: bool,
    turnstile_bad_secret: bool,
    fail_membership_creates: u32,
    /// The status and role slug the fake gives a membership it creates,
    /// instead of `active` and the role that was asked for.
    create_memberships_as: Option<(&'static str, &'static str)>,
    fail_organization_deletes: bool,
    garble_invitations: bool,
    /// Reading a user fails with a 500.
    fail_user_reads: bool,
    /// The fake creates the organization and then answers 500, as when the
    /// answer to the creation is lost.
    lose_organization_create_answers: bool,
    /// The status the fake answers when an organization that exists is
    /// looked up by its external id, instead of 200 with the organization.
    lookups_of_existing_organizations: Option<u16>,
    /// What the fake does with a role change.
    role_changes: RoleChange,
    /// One kind of answer that is about something other than what was asked.
    wrong: Option<Wrong>,
    /// The call, by the name the API logs for it, that the fake answers with
    /// 404 whatever it holds, as when the path of that call is wrong.
    not_found: Option<&'static str>,
    /// Every request to the fake, as `METHOD /path`.
    calls: Vec<String>,
}

/// What the fake does with `PUT` on a membership.
#[derive(Clone, Copy, Default, PartialEq)]
enum RoleChange {
    /// The role is changed and the answer shows it.
    #[default]
    Applied,
    /// 200, but the role stays as it was, and the answer shows that.
    Ignored,
    /// 500, and the role stays as it was.
    Fails,
    /// The role is changed, but the answer names another organization.
    AnsweredForOtherOrganization,
    /// The role is changed, but the answer names another user.
    AnsweredForOtherUser,
    /// The role is changed, but the answer shows the status `inactive`.
    AnsweredInactive,
}

/// An answer of the fake that is about something other than what was asked.
#[derive(Clone, Copy, PartialEq)]
enum Wrong {
    /// The user that is read has another id.
    UserId,
    /// The listed memberships belong to another user.
    MembershipUser,
    /// The listed invitations are addressed to another email.
    InvitationEmail,
    /// The organization found by its external id has another external id.
    FoundExternalId,
    /// The answer to the creation of an organization has another external id.
    CreatedExternalId,
}

const SOMEONE_ELSE: &str = "user_someone_else";
const OTHER_EXTERNAL_ID: &str = "anseo-selfserve:user_someone_else";

/// The name the API logs for a call to WorkOS (`operation`).
fn operation(method: &str, segments: &[&str]) -> Option<&'static str> {
    Some(match (method, segments) {
        ("GET", ["user_management", "users", _]) => "get_user",
        ("GET", ["user_management", "organization_memberships"]) => "list_memberships",
        ("POST", ["user_management", "organization_memberships"]) => "create_membership",
        ("PUT", ["user_management", "organization_memberships", _]) => "update_membership",
        ("GET", ["user_management", "invitations"]) => "list_invitations",
        ("GET", ["organizations", "external_id", _]) => "get_organization",
        ("POST", ["organizations"]) => "create_organization",
        ("DELETE", ["organizations", _]) => "delete_organization",
        _ => return None,
    })
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);

impl Fake {
    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    fn user(&self, id: &str, email: &str) {
        self.world().users.push(FakeUser {
            id: id.into(),
            email: email.into(),
            verified: true,
            first_name: Some("Ada".into()),
        });
    }

    fn membership(&self, user: &str, org: &str, status: &str, role: &str) {
        let mut world = self.world();
        let id = format!("om_{}", world.memberships.len());
        world.memberships.push(FakeMembership {
            id,
            user: user.into(),
            org: org.into(),
            status: status.into(),
            role: role.into(),
        });
    }

    fn invitation(&self, email: &str, state: &str, org: &str, accepted_user_id: Option<&str>) {
        self.world().invitations.push(FakeInvitation {
            email: email.into(),
            state: state.into(),
            org: org.into(),
            accepted_user_id: accepted_user_id.map(str::to_string),
        });
    }
}

fn membership_json(m: &FakeMembership) -> Value {
    json!({
        "id": m.id, "user_id": m.user, "organization_id": m.org,
        "status": m.status, "role": { "slug": m.role },
    })
}

fn page(data: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({ "data": data, "list_metadata": { "after": null } }))
}

impl Respond for Fake {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let mut world = self.world();
        let path = request.url.path().to_string();
        let method = request.method.to_string();
        world.calls.push(format!("{method} {path}"));
        let query = |name: &str| {
            request
                .url
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        let body = || serde_json::from_slice::<Value>(&request.body).unwrap_or(Value::Null);
        let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();

        if path == "/siteverify" {
            if world.turnstile_down {
                return ResponseTemplate::new(500);
            }
            let form: std::collections::HashMap<String, String> = reqwest::Url::parse(&format!(
                "http://x/?{}",
                String::from_utf8_lossy(&request.body)
            ))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
            let token = form.get("response").cloned().unwrap_or_default();
            let code = if world.turnstile_bad_secret || form["secret"] != TURNSTILE_SECRET {
                Some("invalid-input-secret")
            } else if token.starts_with("expired") || world.used_tokens.contains(&token) {
                Some("timeout-or-duplicate")
            } else if !token.starts_with("ok") {
                Some("invalid-input-response")
            } else {
                None
            };
            let action = token
                .strip_prefix("ok-action:")
                .unwrap_or("create_workspace")
                .to_string();
            world.used_tokens.insert(token);
            return ResponseTemplate::new(200).set_body_json(json!({
                "success": code.is_none(),
                "error-codes": code.into_iter().collect::<Vec<_>>(),
                "action": action,
            }));
        }

        if world.workos_down {
            return ResponseTemplate::new(503);
        }
        let authorized = request
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            == Some(format!("Bearer {API_KEY}").as_str());
        if !authorized {
            return ResponseTemplate::new(401);
        }
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        if world.not_found.is_some() && world.not_found == operation(&method, &segments) {
            return ResponseTemplate::new(404);
        }
        match (method.as_str(), segments.as_slice()) {
            ("GET", ["user_management", "users", id]) => {
                if world.fail_user_reads {
                    return ResponseTemplate::new(500);
                }
                let wrong_id = world.wrong == Some(Wrong::UserId);
                match world.users.iter().find(|u| u.id == *id) {
                    Some(u) => ResponseTemplate::new(200).set_body_json(json!({
                        "id": if wrong_id { SOMEONE_ELSE } else { u.id.as_str() },
                        "email": u.email, "email_verified": u.verified,
                        "first_name": u.first_name, "last_name": null,
                    })),
                    None => ResponseTemplate::new(404),
                }
            }
            ("GET", ["user_management", "organization_memberships"]) => {
                let user = query("user_id").unwrap_or_default();
                let wrong_user = world.wrong == Some(Wrong::MembershipUser);
                page(
                    world
                        .memberships
                        .iter()
                        .filter(|m| m.user == user)
                        .map(|m| {
                            let mut listed = membership_json(m);
                            if wrong_user {
                                listed["user_id"] = json!(SOMEONE_ELSE);
                            }
                            listed
                        })
                        .collect(),
                )
            }
            ("POST", ["user_management", "organization_memberships"]) => {
                if world.fail_membership_creates > 0 {
                    world.fail_membership_creates -= 1;
                    return ResponseTemplate::new(500);
                }
                let b = body();
                let (user, org) = (text(&b, "user_id"), text(&b, "organization_id"));
                if world
                    .memberships
                    .iter()
                    .any(|m| m.user == user && m.org == org)
                {
                    return ResponseTemplate::new(400);
                }
                // The status is this fake's choice. The client treats every
                // failure of the creation alike.
                if !world.users.iter().any(|u| u.id == user) {
                    return ResponseTemplate::new(422);
                }
                let (status, role) = match world.create_memberships_as {
                    Some((status, role)) => (status.to_string(), role.to_string()),
                    None => ("active".to_string(), text(&b, "role_slug")),
                };
                let m = FakeMembership {
                    id: format!("om_{}", world.memberships.len()),
                    user,
                    org,
                    status,
                    role,
                };
                world.memberships.push(m.clone());
                ResponseTemplate::new(201).set_body_json(membership_json(&m))
            }
            // Set the role of one membership, as far as the client needs it:
            // the body names the role slug, and the answer is the membership.
            ("PUT", ["user_management", "organization_memberships", id]) => {
                let role = text(&body(), "role_slug");
                let change = world.role_changes;
                let Some(m) = world.memberships.iter_mut().find(|m| m.id == *id) else {
                    return ResponseTemplate::new(404);
                };
                if change == RoleChange::Fails {
                    return ResponseTemplate::new(500);
                }
                if change != RoleChange::Ignored {
                    m.role = role;
                }
                let mut answer = membership_json(m);
                match change {
                    RoleChange::AnsweredForOtherOrganization => {
                        answer["organization_id"] = json!("org_someone_else")
                    }
                    RoleChange::AnsweredForOtherUser => answer["user_id"] = json!(SOMEONE_ELSE),
                    RoleChange::AnsweredInactive => answer["status"] = json!("inactive"),
                    RoleChange::Applied | RoleChange::Ignored | RoleChange::Fails => {}
                }
                ResponseTemplate::new(200).set_body_json(answer)
            }
            ("GET", ["user_management", "invitations"]) => {
                if world.garble_invitations {
                    return ResponseTemplate::new(200).set_body_string("not json");
                }
                let email = query("email").unwrap_or_default();
                let wrong_email = world.wrong == Some(Wrong::InvitationEmail);
                page(
                    world
                        .invitations
                        .iter()
                        .filter(|i| i.email == email)
                        .map(|i| {
                            json!({
                                "email": if wrong_email { "someone-else@acme.test" } else { i.email.as_str() },
                                "state": i.state, "organization_id": i.org,
                                "accepted_user_id": i.accepted_user_id,
                                "expires_at": "2999-01-01T00:00:00Z",
                            })
                        })
                        .collect(),
                )
            }
            ("GET", ["organizations", "external_id", external]) => {
                let wrong_found = world.wrong == Some(Wrong::FoundExternalId);
                match world
                    .orgs
                    .iter()
                    .find(|o| o.external_id.as_deref() == Some(*external))
                {
                    Some(_) if world.lookups_of_existing_organizations.is_some() => {
                        ResponseTemplate::new(world.lookups_of_existing_organizations.unwrap())
                    }
                    Some(o) => ResponseTemplate::new(200).set_body_json(json!({
                        "id": o.id,
                        "external_id": if wrong_found { Some(OTHER_EXTERNAL_ID) } else { o.external_id.as_deref() },
                    })),
                    None => ResponseTemplate::new(404),
                }
            }
            ("POST", ["organizations"]) => {
                let external = text(&body(), "external_id");
                if world
                    .orgs
                    .iter()
                    .any(|o| o.external_id.as_deref() == Some(external.as_str()))
                {
                    return ResponseTemplate::new(409);
                }
                let id = format!("org_wos_{}", world.orgs.len());
                world.orgs.push(FakeOrg {
                    id: id.clone(),
                    external_id: Some(external.clone()),
                });
                if world.lose_organization_create_answers {
                    return ResponseTemplate::new(500);
                }
                let answered = if world.wrong == Some(Wrong::CreatedExternalId) {
                    OTHER_EXTERNAL_ID
                } else {
                    external.as_str()
                };
                ResponseTemplate::new(201)
                    .set_body_json(json!({ "id": id, "external_id": answered }))
            }
            // The fake answers a deletion with an empty body and drops the
            // memberships of the organization with it. Both are this fake's
            // choice: what the real WorkOS API does is not verified.
            ("DELETE", ["organizations", id]) => {
                if world.fail_organization_deletes {
                    return ResponseTemplate::new(500);
                }
                if !world.orgs.iter().any(|o| o.id == *id) {
                    return ResponseTemplate::new(404);
                }
                world.orgs.retain(|o| o.id != *id);
                world.memberships.retain(|m| m.org != *id);
                ResponseTemplate::new(202)
            }
            _ => ResponseTemplate::new(404),
        }
    }
}

// ── The gate in front of the fake ────────────────────────────────────────────

/// How long the gate holds a call when the test never releases it. Only a
/// safety net, so that a broken test ends; no test waits for it.
const HELD_AT_MOST: Duration = Duration::from_secs(120);

/// The time limit of each call the API under test makes to the fake. It is
/// longer than [`HELD_AT_MOST`], so the API never gives up a call that the
/// gate holds: the gate lets the call go first. A deployment has 10 seconds
/// (`DEFAULT_HTTP_TIMEOUT`); no test here waits for either limit.
const API_CALL_LIMIT: Duration = Duration::from_secs(180);

struct Hold {
    call: String,
    arrived: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

/// Every call of the API to the fake goes through the gate. A test can hold
/// back one call there until it releases it, so the order of what happens
/// during a request is set by the test and not by the clock. Three limits
/// end a broken test and nothing else: the test's own waits give up after
/// [`BLOCKED_FOR`], the gate lets a held call go after [`HELD_AT_MOST`], and
/// the API gives up a call after [`API_CALL_LIMIT`].
#[derive(Clone, Default)]
struct Gate(Arc<Mutex<Option<Hold>>>);

/// A call the gate holds back, or will hold back when it arrives.
struct Held {
    call: String,
    arrived: tokio::sync::oneshot::Receiver<()>,
    release: tokio::sync::oneshot::Sender<()>,
}

impl Gate {
    /// Hold back the next `call` (`METHOD /path`) before it reaches the fake.
    fn hold(&self, call: &str) -> Held {
        let (arrived_tx, arrived_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let earlier = self.0.lock().unwrap().replace(Hold {
            call: call.into(),
            arrived: arrived_tx,
            release: release_rx,
        });
        assert!(earlier.is_none(), "the gate holds one call at a time");
        Held {
            call: call.into(),
            arrived: arrived_rx,
            release: release_tx,
        }
    }

    fn take(&self, call: &str) -> Option<Hold> {
        let mut hold = self.0.lock().unwrap();
        if hold.as_ref().is_some_and(|h| h.call == call) {
            hold.take()
        } else {
            None
        }
    }
}

impl Held {
    /// Wait until the call has reached the gate. It has not reached the fake.
    async fn arrived(&mut self) {
        tokio::time::timeout(BLOCKED_FOR, &mut self.arrived)
            .await
            .unwrap_or_else(|_| panic!("the call {} was never made", self.call))
            .expect("the gate is gone");
    }

    /// Let the call go on to the fake.
    fn release(self) {
        self.release.send(()).expect("the held call is gone");
    }
}

#[derive(Clone)]
struct GateState {
    gate: Gate,
    upstream: String,
    client: reqwest::Client,
}

async fn through_the_gate(State(state): State<GateState>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let target = parts
        .uri
        .path_and_query()
        .map_or("/", |target| target.as_str());
    let hold = state
        .gate
        .take(&format!("{} {}", parts.method, parts.uri.path()));
    if let Some(hold) = hold {
        let _ = hold.arrived.send(());
        let _ = tokio::time::timeout(HELD_AT_MOST, hold.release).await;
    }
    let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    let mut forwarded = state
        .client
        .request(parts.method.clone(), format!("{}{target}", state.upstream))
        .body(body);
    for name in [AUTHORIZATION, CONTENT_TYPE] {
        if let Some(value) = parts.headers.get(&name) {
            forwarded = forwarded.header(name, value);
        }
    }
    let answer = forwarded.send().await.expect("the fake answers");
    let status = answer.status();
    let content_type = answer.headers().get(CONTENT_TYPE).cloned();
    let body = answer.bytes().await.unwrap();
    let mut response = (status, body).into_response();
    if let Some(content_type) = content_type {
        response.headers_mut().insert(CONTENT_TYPE, content_type);
    }
    response
}

/// Serve the gate in front of the fake at `upstream`. Returns the gate and
/// its base URL.
async fn start_gate(upstream: String) -> (Gate, String) {
    let gate = Gate::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .fallback(through_the_gate)
        .with_state(GateState {
            gate: gate.clone(),
            upstream,
            client: reqwest::Client::new(),
        });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (gate, url)
}

// ── Harness ──────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything this process logs, at every level, except by the fakes. One
/// process-wide subscriber: per-test ones race over tracing's callsite cache.
fn logs() -> &'static Captured {
    static LOGS: OnceLock<Captured> = OnceLock::new();
    LOGS.get_or_init(|| {
        let captured = Captured::default();
        let writer = captured.clone();
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    // No timestamps and no colour codes: an assertion on the
                    // captured text must not depend on the clock, on NO_COLOR
                    // or on the terminal.
                    .without_time()
                    .with_ansi(false)
                    .with_writer(move || writer.clone())
                    .with_filter(filter_fn(|meta| !meta.target().starts_with("wiremock"))),
            )
            .init();
        captured
    })
}

fn rsa_key() -> &'static RsaPrivateKey {
    static KEY: OnceLock<RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| RsaPrivateKey::new(&mut rand::thread_rng(), 2048).expect("rsa key"))
}

fn token(sub: &str, org: Option<&str>, role: Option<&str>) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut claims = json!({
        "sub": sub, "sid": "session_1", "iss": ISSUER, "client_id": CLIENT_ID,
        "iat": now, "exp": now + 600,
    });
    if let Some(org) = org {
        claims["org_id"] = json!(org);
    }
    if let Some(role) = role {
        claims["role"] = json!(role);
    }
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("k1".into());
    let der = rsa_key().to_pkcs1_der().unwrap();
    encode(&header, &claims, &EncodingKey::from_rsa_der(der.as_bytes())).unwrap()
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
        .max_connections(5)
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

struct Harness {
    /// Held so the fake stays up.
    _server: MockServer,
    fake: Fake,
    /// In front of the fake: holds back a call until the test releases it.
    gate: Gate,
    pool: PgPool,
    app: Router,
}

struct Options {
    enabled: bool,
    client_ip: ClientIpPolicy,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: true,
            client_ip: ClientIpPolicy::default(),
        }
    }
}

async fn harness(admin: &PgPool) -> Harness {
    harness_with(admin, Options::default()).await
}

async fn harness_with(admin: &PgPool, options: Options) -> Harness {
    logs();
    let fake = Fake::default();
    let server = MockServer::start().await;
    let jwks = MockServer::start().await;
    let public = rsa_key().to_public_key();
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "keys": [{
            "kty": "RSA", "kid": "k1",
            "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),
            "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
        }]})))
        .mount(&jwks)
        .await;
    Mock::given(any())
        .respond_with(fake.clone())
        .mount(&server)
        .await;
    let verifier = WorkOsTokenVerifier::from_config(WorkOsConfig {
        client_id: CLIENT_ID.into(),
        issuer: Some(ISSUER.into()),
        jwks_url: Some(format!("{}/jwks", jwks.uri())),
        ..Default::default()
    })
    .await
    .unwrap();
    // Load the keys while the key server is certainly alive.
    verifier.verify(&token("warmup", None, None)).await.unwrap();

    let (gate, gate_url) = start_gate(server.uri()).await;

    let pool = restricted_pool(admin).await;
    let storage = Arc::new(Storage::from_pool(pool.clone()));
    let role = storage.identity().current_db_role().await.unwrap();
    assert!(!role.bypasses_row_security(), "{role:?}");
    let (events, _) = tokio::sync::broadcast::channel(8);
    let mut state = AppState::new(
        storage,
        ProjectId::new(),
        events,
        Arc::new("unused".to_string()),
    )
    .with_workos(Arc::new(verifier))
    // The receiver of Story 66.3, as in a hosted deployment.
    .with_workos_webhooks(WorkOsWebhookConfig::new(WEBHOOK_SECRET, None, None).map(Arc::new));
    if options.enabled {
        state = state.with_provisioning(
            Provisioning::enabled(ProvisioningConfig {
                workos_api_base_url: gate_url.clone(),
                workos_api_key: API_KEY.into(),
                turnstile_siteverify_url: format!("{gate_url}/siteverify"),
                turnstile_secret_key: TURNSTILE_SECRET.into(),
                client_ip: options.client_ip,
                http_timeout: API_CALL_LIMIT,
            })
            .unwrap(),
        );
    }
    Harness {
        _server: server,
        fake,
        gate,
        pool,
        app: router(state),
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or_default()
    }

    #[track_caller]
    fn expect(&self, status: StatusCode, error: &str) {
        assert_eq!(
            (self.status, self.error()),
            (status, error),
            "{}",
            self.body
        );
    }
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// A fresh, valid challenge token.
fn challenge() -> String {
    format!("ok-{}", Uuid::new_v4().simple())
}

fn post(path: &str, bearer: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn provision(h: &Harness, sub: &str) -> Reply {
    send(
        &h.app,
        post(
            "/v1/workspaces",
            &token(sub, None, None),
            json!({ "turnstile_token": challenge() }),
        ),
    )
    .await
}

async fn count(admin: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(admin)
        .await
        .unwrap()
}

/// Rows provisioning could write, excluding the migrations' default
/// organization.
async fn written(admin: &PgPool) -> [i64; 6] {
    let orgs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM organizations WHERE slug <> 'default'")
            .fetch_one(admin)
            .await
            .unwrap();
    [
        orgs,
        count(admin, "operators").await,
        count(admin, "operator_org_roles").await,
        count(admin, "org_entitlements").await,
        count(admin, "org_trial_grants").await,
        count(admin, "workspace_provisioning_events").await,
    ]
}

/// An existing Anseo organization bound to a WorkOS organization.
async fn inviting_org(admin: &PgPool, workos_org: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) VALUES ($1, $1, $2) RETURNING id",
    )
    .bind(workos_org.replace('_', "-"))
    .bind(workos_org)
    .fetch_one(admin)
    .await
    .unwrap()
}

async fn operator(admin: &PgPool, login: &str, email: &str, sub: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(login)
    .bind(email)
    .bind(sub)
    .fetch_one(admin)
    .await
    .unwrap()
}

// ── AC1: one dedicated endpoint ──────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn normal_routes_stay_401_and_only_this_endpoint_provisions(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_new", "new@acme.test");
    let tok = token("user_new", None, None);

    for path in ["/v1/prompts", "/v1/projects", "/v1/healthz", "/api/runs"] {
        let reply = send(
            &h.app,
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        // Story 66.2 answers an unmapped identity with identity_unmapped.
        reply.expect(StatusCode::UNAUTHORIZED, "identity_unmapped");
    }
    assert_eq!(written(&admin).await, [0; 6]);
    assert!(h.fake.world().calls.is_empty(), "no provisioning traffic");

    let created = provision(&h, "user_new").await;
    created.expect(StatusCode::CREATED, "");
    assert_eq!(created.body["role"], "owner");
    assert_eq!(created.body["session_refresh_required"], true);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_keys_and_bad_credentials_are_refused(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    let tok = token("user_a", None, None);
    let body = || json!({ "turnstile_token": challenge() });
    let request = |headers: &[(&str, String)]| {
        let mut builder = Request::builder().method("POST").uri("/v1/workspaces");
        for (name, value) in headers {
            builder = builder.header(*name, value);
        }
        builder.body(Body::from(body().to_string())).unwrap()
    };
    let bearer = format!("Bearer {tok}");
    let key = "a-project-api-key".to_string();

    send(&h.app, request(&[("x-anseo-api-key", key.clone())]))
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    send(
        &h.app,
        request(&[("authorization", bearer.clone()), ("x-anseo-api-key", key)]),
    )
    .await
    .expect(StatusCode::BAD_REQUEST, "mixed_credentials");
    for headers in [
        vec![],
        vec![("authorization", "Bearer not-a-token".to_string())],
        vec![("authorization", format!("Basic {tok}"))],
        vec![
            ("authorization", bearer.clone()),
            ("authorization", bearer.clone()),
        ],
    ] {
        send(&h.app, request(&headers))
            .await
            .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    }
    assert_eq!(written(&admin).await, [0; 6]);
    assert!(h.fake.world().calls.is_empty());
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_route_exists_only_in_a_workos_deployment(admin: PgPool) {
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(
        Arc::new(Storage::from_pool(admin)),
        ProjectId::new(),
        events,
        Arc::new("unused".to_string()),
    )
    .with_auth_provider(AuthProvider::Legacy);
    let app = router(state);
    for path in ["/v1/workspaces", "/api/v1/workspaces"] {
        let reply = send(&app, post(path, "x", json!({}))).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
    }
}

// ── AC6: the switch ──────────────────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn switched_off_writes_and_calls_nothing(admin: PgPool) {
    let h = harness_with(
        &admin,
        Options {
            enabled: false,
            ..Default::default()
        },
    )
    .await;
    h.fake.user("user_a", "a@acme.test");
    for path in ["/v1/workspaces", "/api/v1/workspaces"] {
        let reply = send(
            &h.app,
            post(
                path,
                &token("user_a", None, None),
                json!({ "turnstile_token": challenge() }),
            ),
        )
        .await;
        reply.expect(StatusCode::FORBIDDEN, "provisioning_disabled");
    }
    assert_eq!(written(&admin).await, [0; 6]);
    assert!(h.fake.world().calls.is_empty());
}

// ── AC3, AC4, AC8: creation ──────────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn creates_one_free_workspace_with_the_trial_grant_and_one_event(admin: PgPool) {
    let other = inviting_org(&admin, "org_other").await;
    sqlx::query("INSERT INTO projects (id, name, org_id) VALUES ($1, 'other-brand', $2)")
        .bind(Uuid::new_v4())
        .bind(other)
        .execute(&admin)
        .await
        .unwrap();
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");

    let reply = send(
        &h.app,
        post(
            "/v1/workspaces",
            &token("user_a", None, None),
            json!({ "workspace_name": "  Acme Research  ", "turnstile_token": challenge() }),
        ),
    )
    .await;
    reply.expect(StatusCode::CREATED, "");
    let org: Uuid = reply.body["org_id"].as_str().unwrap().parse().unwrap();
    let slug = reply.body["organization_slug"].as_str().unwrap();
    assert!(slug.starts_with("acme-research-"), "{slug}");
    let workos_org = reply.body["workos_organization_id"].as_str().unwrap();

    let (name, bound, state): (String, String, String) =
        sqlx::query_as("SELECT name, workos_org_id, state::text FROM organizations WHERE id = $1")
            .bind(org)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(
        (name.as_str(), bound.as_str(), state.as_str()),
        ("Acme Research", workos_org, "trial")
    );
    {
        let world = h.fake.world();
        assert_eq!(world.orgs.len(), 1);
        assert_eq!(
            world.orgs[0].external_id.as_deref(),
            Some("anseo-selfserve:user_a")
        );
        assert_eq!(world.memberships.len(), 1);
        assert_eq!(
            (
                world.memberships[0].org.as_str(),
                world.memberships[0].role.as_str()
            ),
            (workos_org, "owner")
        );
    }

    let (plan, seats, customer, subscription): (String, i32, Option<String>, Option<String>) =
        sqlx::query_as(
            "SELECT plan, seat_count, stripe_customer_id, stripe_subscription_id \
             FROM org_entitlements WHERE org_id = $1",
        )
        .bind(org)
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(
        (plan.as_str(), seats, customer, subscription),
        ("free", 0, None, None)
    );
    let trial = anseo_billing::FREE_TRIAL_CREDITS_QCR;
    assert_eq!(trial, 200);
    let granted: i32 =
        sqlx::query_scalar("SELECT credits_qcr FROM org_trial_grants WHERE org_id = $1")
            .bind(org)
            .fetch_one(&admin)
            .await
            .unwrap();
    let balance: (i32, i32) = sqlx::query_as(
        "SELECT monthly_remaining_qcr, topup_remaining_qcr FROM org_credit_balances \
         WHERE org_id = $1",
    )
    .bind(org)
    .fetch_one(&admin)
    .await
    .unwrap();
    let ledger: Vec<(i32, String, String)> =
        sqlx::query_as("SELECT delta_qcr, bucket, reason FROM credit_ledger WHERE org_id = $1")
            .bind(org)
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!((granted, balance), (trial, (trial, 0)));
    assert_eq!(ledger, [(trial, "monthly".into(), "trial_grant".into())]);

    let events: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT org_id, workos_user_id, event_type FROM workspace_provisioning_events",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(
        events,
        [(org, "user_a".into(), "workspace.provisioned".into())]
    );
    assert_eq!(written(&admin).await, [2, 1, 1, 1, 1, 1]);

    // The new owner reaches the product and nothing of the other organization.
    let owner = token("user_a", Some(workos_org), Some("owner"));
    let projects = send(
        &h.app,
        Request::builder()
            .uri("/v1/projects")
            .header("authorization", format!("Bearer {owner}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(projects.status, StatusCode::OK, "{}", projects.body);
    assert!(!projects.body.to_string().contains("other-brand"));
    // Row security hides the event of the new workspace without its tenant.
    assert_eq!(count(&h.pool, "workspace_provisioning_events").await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn replays_return_the_actual_role_and_write_nothing(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    let first = provision(&h, "user_a").await;
    first.expect(StatusCode::CREATED, "");
    let after_first = written(&admin).await;

    for role in ["owner", "admin", "viewer", "billing", "operator"] {
        sqlx::query("UPDATE operator_org_roles SET role = $1::org_role")
            .bind(role)
            .execute(&admin)
            .await
            .unwrap();
        let replay = send(
            &h.app,
            post(
                "/api/v1/workspaces",
                &token("user_a", None, None),
                json!({ "turnstile_token": challenge() }),
            ),
        )
        .await;
        replay.expect(StatusCode::OK, "");
        assert_eq!(replay.body["role"], role);
        assert_eq!(replay.body["org_id"], first.body["org_id"]);
    }
    assert_eq!(written(&admin).await, after_first);
    assert_eq!(h.fake.world().orgs.len(), 1);
    assert_eq!(h.fake.world().memberships.len(), 1);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn concurrent_calls_create_one_workspace(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    let replies = futures::future::join_all((0..5).map(|_| provision(&h, "user_a"))).await;
    let mut statuses: Vec<u16> = replies.iter().map(|r| r.status.as_u16()).collect();
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        [200, 200, 200, 200, 201],
        "{:?}",
        replies.iter().map(|r| r.body.clone()).collect::<Vec<_>>()
    );
    for reply in &replies {
        assert_eq!(reply.body["org_id"], replies[0].body["org_id"]);
        assert_eq!(reply.body["role"], "owner");
    }
    assert_eq!(written(&admin).await, [1; 6]);
    assert_eq!(h.fake.world().orgs.len(), 1);
    assert_eq!(h.fake.world().memberships.len(), 1);
}

/// A request that read WorkOS before another one committed finishes after it.
/// The gate holds the first request after it has listed its memberships, and
/// lets it go on once the second request has its answer.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_request_overtaken_by_another_replays_its_workspace(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    let mut held = h.gate.hold("GET /user_management/invitations");
    let slow = spawn_request(&h, provisioning_request("user_a"));
    held.arrived().await;
    let fast = provision(&h, "user_a").await;
    fast.expect(StatusCode::CREATED, "");
    held.release();
    let slow = unblocked(slow, "the overtaken request").await;
    slow.expect(StatusCode::OK, "");
    assert_eq!(slow.body["org_id"], fast.body["org_id"]);
    assert_eq!(written(&admin).await, [1; 6]);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_retry_reuses_the_workos_organization_of_a_failed_attempt(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");

    // The WorkOS organization is created; its membership is not.
    h.fake.world().fail_membership_creates = 1;
    provision(&h, "user_a")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(h.fake.world().orgs.len(), 1);

    // Both WorkOS writes succeed; the database transaction fails at its last
    // statement and leaves nothing behind.
    admin
        .execute(
            "CREATE FUNCTION fail_event() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'injected failure'; END $$; \
             CREATE TRIGGER fail_event BEFORE INSERT ON workspace_provisioning_events \
             FOR EACH ROW EXECUTE FUNCTION fail_event()",
        )
        .await
        .unwrap();
    provision(&h, "user_a")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(h.fake.world().memberships.len(), 1);

    admin
        .execute("DROP TRIGGER fail_event ON workspace_provisioning_events")
        .await
        .unwrap();
    let reply = provision(&h, "user_a").await;
    reply.expect(StatusCode::CREATED, "");
    assert_eq!(written(&admin).await, [1; 6]);
    let world = h.fake.world();
    assert_eq!(world.orgs.len(), 1, "no second WorkOS organization");
    assert_eq!(world.memberships.len(), 1);
    assert_eq!(
        reply.body["workos_organization_id"],
        world.orgs[0].id.as_str()
    );
}

// ── AC2: verified email, never linked by email ───────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unverified_email_or_unreachable_workos_writes_nothing(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    h.fake.world().users[0].verified = false;
    provision(&h, "user_a")
        .await
        .expect(StatusCode::FORBIDDEN, "email_not_verified");

    h.fake.world().users[0].verified = true;
    h.fake.world().workos_down = true;
    provision(&h, "user_a")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    assert!(h.fake.world().orgs.is_empty());

    // A token for a user WorkOS does not know.
    h.fake.world().workos_down = false;
    provision(&h, "user_gone")
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn operators_with_the_same_email_are_never_linked(admin: PgPool) {
    let org = inviting_org(&admin, "org_legacy").await;
    let unlinked = operator(&admin, "a@acme.test", "a@acme.test", None).await;
    let other = operator(&admin, "other", "a@acme.test", Some("user_other")).await;
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) VALUES ($1, $2, 'owner')",
    )
    .bind(unlinked)
    .bind(org)
    .execute(&admin)
    .await
    .unwrap();

    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    let reply = provision(&h, "user_a").await;
    reply.expect(StatusCode::CREATED, "");
    assert_ne!(reply.body["org_id"], org.to_string());

    let rows: Vec<(Uuid, Option<String>)> =
        sqlx::query_as("SELECT id, workos_user_id FROM operators WHERE email = 'a@acme.test'")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.contains(&(unlinked, None)));
    assert!(rows.contains(&(other, Some("user_other".into()))));
}

// ── AC5: invitations, deactivated and removed ────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_active_membership_joins_with_the_invited_role(admin: PgPool) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    h.fake.membership("user_a", "org_invite", "active", "admin");
    h.fake
        .invitation("a@acme.test", "accepted", "org_invite", Some("user_a"));

    let reply = provision(&h, "user_a").await;
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["org_id"], org.to_string());
    assert_eq!(reply.body["role"], "admin");
    // One organization, no entitlement, grant or welcome event.
    assert_eq!(written(&admin).await, [1, 1, 1, 0, 0, 0]);
    assert!(h.fake.world().orgs.is_empty());

    let replay = provision(&h, "user_a").await;
    replay.expect(StatusCode::OK, "");
    assert_eq!(replay.body["role"], "admin");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn invitations_without_an_active_membership_create_nothing(admin: PgPool) {
    inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    for (sub, email) in [
        ("user_pending", "pending@acme.test"),
        ("user_invited", "invited@acme.test"),
        ("user_accepted", "accepted@acme.test"),
        ("user_inactive", "inactive@acme.test"),
        ("user_odd", "odd@acme.test"),
    ] {
        h.fake.user(sub, email);
    }

    h.fake
        .invitation("pending@acme.test", "pending", "org_invite", None);
    h.fake
        .membership("user_invited", "org_invite", "pending", "viewer");
    for sub in ["user_pending", "user_invited"] {
        let reply = provision(&h, sub).await;
        reply.expect(StatusCode::CONFLICT, "invitation_pending");
        assert_eq!(reply.body["redirect_to"], "/invite");
    }

    h.fake.invitation(
        "accepted@acme.test",
        "accepted",
        "org_invite",
        Some("user_accepted"),
    );
    h.fake
        .membership("user_inactive", "org_invite", "inactive", "viewer");
    for sub in ["user_accepted", "user_inactive"] {
        provision(&h, sub)
            .await
            .expect(StatusCode::FORBIDDEN, "membership_removed");
    }

    h.fake
        .membership("user_odd", "org_invite", "active", "member");
    provision(&h, "user_odd")
        .await
        .expect(StatusCode::FORBIDDEN, "unknown_role");

    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);
    assert!(h.fake.world().orgs.is_empty());
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn deactivated_and_removed_operators_get_nothing(admin: PgPool) {
    inviting_org(&admin, "org_invite").await;
    let off = operator(&admin, "off", "off@acme.test", Some("user_off")).await;
    sqlx::query("UPDATE operators SET deactivated_at = now() WHERE id = $1")
        .bind(off)
        .execute(&admin)
        .await
        .unwrap();
    operator(&admin, "gone", "gone@acme.test", Some("user_gone")).await;

    let h = harness(&admin).await;
    h.fake.user("user_off", "off@acme.test");
    h.fake.user("user_gone", "gone@acme.test");
    // Still a member on the WorkOS side; that restores nothing.
    h.fake
        .membership("user_gone", "org_invite", "active", "admin");

    provision(&h, "user_off")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    provision(&h, "user_gone")
        .await
        .expect(StatusCode::FORBIDDEN, "membership_removed");
    assert_eq!(written(&admin).await, [1, 2, 0, 0, 0, 0]);
    assert!(h.fake.world().orgs.is_empty());
}

// ── AC6: Turnstile and rate limits ───────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_api_verifies_the_challenge_itself(admin: PgPool) {
    let h = harness(&admin).await;
    for sub in ["u1", "u2", "u3", "u4"] {
        h.fake.user(sub, &format!("{sub}@acme.test"));
    }
    let reused = challenge();
    h.fake.world().used_tokens.insert(reused.clone());
    let attempt = |sub: &str, body: Value| {
        let request = post("/v1/workspaces", &token(sub, None, None), body);
        send(&h.app, request)
    };
    for (sub, body) in [
        ("u1", json!({})),
        ("u1", json!({ "turnstile_token": "" })),
        ("u1", json!({ "turnstile_token": "forged" })),
        ("u1", json!({ "turnstile_token": "expired-token" })),
        ("u1", json!({ "turnstile_token": reused })),
        // Solved on another widget, for example sign-up.
        (
            "u4",
            json!({ "turnstile_token": format!("ok-action:signup-{}", Uuid::new_v4().simple()) }),
        ),
        (
            "u2",
            json!({ "verified": true, "turnstile_verified": true }),
        ),
    ] {
        attempt(sub, body)
            .await
            .expect(StatusCode::FORBIDDEN, "challenge_failed");
    }

    h.fake.world().turnstile_bad_secret = true;
    attempt("u2", json!({ "turnstile_token": challenge() }))
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    h.fake.world().turnstile_bad_secret = false;
    h.fake.world().turnstile_down = true;
    attempt("u2", json!({ "turnstile_token": challenge() }))
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    assert!(
        h.fake.world().calls.iter().all(|c| c == "POST /siteverify"),
        "WorkOS is not reached without a passed challenge"
    );

    h.fake.world().turnstile_down = false;
    let good = challenge();
    attempt("u3", json!({ "turnstile_token": good }))
        .await
        .expect(StatusCode::CREATED, "");
    attempt("u3", json!({ "turnstile_token": good }))
        .await
        .expect(StatusCode::FORBIDDEN, "challenge_failed");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn attempts_are_limited_per_user_and_replays_are_not(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    h.fake.user("user_b", "b@acme.test");
    let bad = |sub: &str| {
        let request = post("/v1/workspaces", &token(sub, None, None), json!({}));
        send(&h.app, request)
    };
    for _ in 0..5 {
        bad("user_a")
            .await
            .expect(StatusCode::FORBIDDEN, "challenge_failed");
    }
    let limited = bad("user_a").await;
    limited.expect(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    let retry: u64 = limited.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&retry), "{retry}");

    provision(&h, "user_b")
        .await
        .expect(StatusCode::CREATED, "");
    for _ in 0..20 {
        provision(&h, "user_b").await.expect(StatusCode::OK, "");
    }
}

/// Send attempts from distinct users and return the status of the `n`th.
async fn attempts_from(h: &Harness, peer: &str, forwarded: Option<&str>, n: usize) -> StatusCode {
    let peer: SocketAddr = peer.parse().unwrap();
    let mut last = StatusCode::OK;
    for _ in 0..n {
        let sub = Uuid::new_v4().to_string();
        let mut request = post("/v1/workspaces", &token(&sub, None, None), json!({}));
        request.extensions_mut().insert(ConnectInfo(peer));
        if let Some(forwarded) = forwarded {
            request
                .headers_mut()
                .insert("x-client-ip", forwarded.parse().unwrap());
        }
        last = send(&h.app, request).await.status;
    }
    last
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_address_limit_never_keys_on_the_bff(admin: PgPool) {
    // No trusted proxy: the peer may be a BFF, public or private, so no
    // per-address bucket applies and one shared address cannot lock users out.
    let h = harness(&admin).await;
    assert_eq!(
        attempts_from(&h, "203.0.113.9:1000", None, 30).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        attempts_from(&h, "203.0.113.9:1002", Some("198.51.100.1"), 5).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        attempts_from(&h, "10.0.0.5:1000", None, 30).await,
        StatusCode::FORBIDDEN
    );

    // A trusted BFF on a public address: the key is the address it forwards.
    let h = harness_with(
        &admin,
        Options {
            client_ip: ClientIpPolicy::new(Some("x-client-ip"), Some("203.0.113.50")).unwrap(),
            ..Default::default()
        },
    )
    .await;
    let bff = "203.0.113.50:443";
    assert_eq!(
        attempts_from(&h, bff, Some("198.51.100.1"), 21).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        attempts_from(&h, bff, Some("198.51.100.2"), 1).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        attempts_from(&h, bff, None, 30).await,
        StatusCode::FORBIDDEN
    );
}

// ── Input and secrets ────────────────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn workspace_names_are_bounded_and_defaulted(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "a@acme.test");
    let tok = token("user_a", None, None);
    for name in ["   ".to_string(), "x".repeat(81), "a\nb".to_string()] {
        send(
            &h.app,
            post(
                "/v1/workspaces",
                &tok,
                json!({ "workspace_name": name, "turnstile_token": challenge() }),
            ),
        )
        .await
        .expect(StatusCode::UNPROCESSABLE_ENTITY, "invalid_workspace_name");
    }
    send(&h.app, post("/v1/workspaces", &tok, json!("nonsense")))
        .await
        .expect(StatusCode::BAD_REQUEST, "invalid_request");
    assert_eq!(written(&admin).await, [0; 6]);

    provision(&h, "user_a")
        .await
        .expect(StatusCode::CREATED, "");
    let name: String = sqlx::query_scalar("SELECT name FROM organizations WHERE slug <> 'default'")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(name, "Ada's workspace");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn no_secret_or_token_reaches_logs_or_responses(admin: PgPool) {
    let h = harness(&admin).await;
    h.fake.user("user_a", "private-address@acme.test");
    let access = token("user_a", None, None);
    let challenge_token = challenge();
    let mut replies = Vec::new();
    let attempt = |body: Value| send(&h.app, post("/v1/workspaces", &access, body));
    h.fake.world().turnstile_down = true;
    replies.push(attempt(json!({ "turnstile_token": challenge_token })).await);
    h.fake.world().turnstile_down = false;
    h.fake.world().workos_down = true;
    replies.push(attempt(json!({ "turnstile_token": challenge_token })).await);
    h.fake.world().workos_down = false;
    replies.push(attempt(json!({ "turnstile_token": challenge() })).await);
    assert_eq!(replies[2].status, StatusCode::CREATED);
    // A failure of the listing whose URL carries the email address.
    h.fake.user("user_b", "private-address-b@acme.test");
    h.fake.world().garble_invitations = true;
    let other = token("user_b", None, None);
    let request = post(
        "/v1/workspaces",
        &other,
        json!({ "turnstile_token": challenge() }),
    );
    replies.push(send(&h.app, request).await);
    assert_eq!(replies[3].status, StatusCode::SERVICE_UNAVAILABLE);

    let logs = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("provisioning.completed"),
        "logs were captured"
    );
    assert!(logs.contains("list_invitations"), "the failure was logged");
    let responses: String = replies.iter().map(|r| r.body.to_string()).collect();
    for secret in [
        API_KEY,
        TURNSTILE_SECRET,
        access.as_str(),
        other.as_str(),
        challenge_token.as_str(),
        "private-address",
    ] {
        assert!(!logs.contains(secret), "logged: {secret}");
        assert!(!responses.contains(secret), "returned: {secret}");
    }
}

// ── PM decisions: tombstones and unknown roles ───────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_user_deleted_before_mapping_is_tombstoned_and_never_provisioned(admin: PgPool) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    let repo = WorkspaceProvisioningRepo::new(&admin);

    // Deleted in WorkOS before any operator was mapped: the tombstone is the record.
    assert_eq!(
        repo.record_deleted_user("user_gone").await.unwrap(),
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: None,
            deactivated_operator: None,
        }
    );
    assert_eq!(
        repo.record_deleted_user("user_gone").await.unwrap(),
        DeletedUserOutcome {
            tombstone: Tombstone::AlreadyPresent,
            operator: None,
            deactivated_operator: None,
        }
    );
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);

    // A still-valid token cannot create a workspace for the deleted user.
    h.fake.user("user_gone", "gone@acme.test");
    provision(&h, "user_gone")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);
    assert!(h.fake.world().orgs.is_empty());

    // Nor apply a stored membership.
    h.fake.user("user_gone_member", "gm@acme.test");
    h.fake
        .membership("user_gone_member", "org_invite", "active", "admin");
    repo.record_deleted_user("user_gone_member").await.unwrap();
    provision(&h, "user_gone_member")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);
    let members: i64 =
        sqlx::query_scalar("SELECT count(*) FROM operator_org_roles WHERE org_id = $1")
            .bind(org)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(members, 0);

    // Another user is not affected by someone else's tombstone.
    h.fake.user("user_live", "live@acme.test");
    provision(&h, "user_live")
        .await
        .expect(StatusCode::CREATED, "");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_is_skipped_with_a_warning_and_known_memberships_still_join(admin: PgPool) {
    let known = inviting_org(&admin, "org_known").await;
    inviting_org(&admin, "org_odd").await;
    let h = harness(&admin).await;
    // No other test in this process has this id, so no other test's warning
    // can satisfy the assertion on the shared log buffer.
    let sub = format!("user_mixed_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "mixed@acme.test");
    h.fake.membership(&sub, "org_odd", "active", "member");
    h.fake.membership(&sub, "org_known", "active", "viewer");

    let reply = provision(&h, &sub).await;
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["org_id"], known.to_string());
    assert_eq!(reply.body["role"], "viewer");
    let roles: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT org_id, role::text FROM operator_org_roles")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(roles, vec![(known, "viewer".to_string())]);
    let logged = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    let warnings: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains("workspace_provisioning.unknown_role") && line.contains(&sub))
        .collect();
    assert_eq!(warnings.len(), 1, "one skipped membership: {warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_never_removes_an_existing_role(admin: PgPool) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    h.fake.user("user_kept", "kept@acme.test");
    h.fake
        .membership("user_kept", "org_invite", "active", "admin");
    provision(&h, "user_kept").await.expect(StatusCode::OK, "");

    // WorkOS now reports a role Anseo does not know. The stored role stays.
    h.fake.world().memberships.retain(|m| m.user != "user_kept");
    h.fake
        .membership("user_kept", "org_invite", "active", "member");
    let replay = provision(&h, "user_kept").await;
    replay.expect(StatusCode::OK, "");
    assert_eq!(replay.body["role"], "admin");
    let role: String = sqlx::query_scalar(
        "SELECT r.role::text FROM operator_org_roles r JOIN operators o ON o.id = r.operator_id \
         WHERE o.workos_user_id = 'user_kept' AND r.org_id = $1",
    )
    .bind(org)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(role, "admin");
}

// ── Recording a deletion and provisioning never interleave ───────────────────

const TOMBSTONE_ROLE: &str = "rls_tombstone_recorder_app";
const TOMBSTONE_MIGRATION: i64 = 20261229039000;
const BLOCKED_FOR: Duration = Duration::from_secs(20);

/// Take the per-user provisioning lock in a transaction of its own. Committing
/// the transaction releases it.
async fn hold_user_lock(admin: &PgPool, sub: &str) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut gate = admin.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 66006))")
        .bind(sub)
        .execute(&mut *gate)
        .await
        .unwrap();
    gate
}

/// Wait until exactly `expected` transactions are queued on the per-user lock
/// of `sub` in this database, as `pg_locks` reports them.
async fn wait_for_lock_waiters(admin: &PgPool, sub: &str, expected: i64, who: &str) {
    let mut seen = -1;
    let reached = tokio::time::timeout(BLOCKED_FOR, async {
        loop {
            seen = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks l JOIN pg_database d ON d.oid = l.database \
                 WHERE d.datname = current_database() AND l.locktype = 'advisory' \
                   AND NOT l.granted AND l.objsubid = 1 \
                   AND ((l.classid::bigint << 32) | l.objid::bigint) \
                       = hashtextextended($1, 66006)",
            )
            .bind(sub)
            .fetch_one(admin)
            .await
            .unwrap();
            if seen == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        reached.is_ok(),
        "{who} never blocked on the per-user lock of {sub}: \
         {seen} waiting transactions, expected {expected}"
    );
}

/// The result of a task that was blocked on the per-user lock.
async fn unblocked<T>(task: tokio::task::JoinHandle<T>, who: &str) -> T {
    tokio::time::timeout(BLOCKED_FOR, task)
        .await
        .unwrap_or_else(|_| panic!("{who} did not finish after the lock was released"))
        .unwrap_or_else(|e| panic!("{who} panicked: {e}"))
}

async fn deactivated_at(admin: &PgPool, sub: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar("SELECT deactivated_at FROM operators WHERE workos_user_id = $1")
        .bind(sub)
        .fetch_one(admin)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deletion_recorded_first_makes_the_waiting_provisioning_write_nothing(admin: PgPool) {
    const SUB: &str = "user_deleted_first";
    let h = harness(&admin).await;
    h.fake.user(SUB, "deleted-first@acme.test");

    // Queue the recorder, then provisioning, behind a held lock. PostgreSQL
    // grants a lock to its waiters in arrival order.
    let gate = hold_user_lock(&admin, SUB).await;
    let pool = h.pool.clone();
    let recorder = tokio::spawn(async move {
        WorkspaceProvisioningRepo::new(&pool)
            .record_deleted_user(SUB)
            .await
    });
    wait_for_lock_waiters(&admin, SUB, 1, "the recorder").await;

    // The request passes the early tombstone check, because nothing is
    // committed yet, and reaches the write path.
    let app = h.app.clone();
    let request = post(
        "/v1/workspaces",
        &token(SUB, None, None),
        json!({ "turnstile_token": challenge() }),
    );
    let provisioning = tokio::spawn(async move { send(&app, request).await });
    wait_for_lock_waiters(&admin, SUB, 2, "provisioning").await;
    assert!(!recorder.is_finished(), "the recorder ignored the lock");
    assert!(!provisioning.is_finished(), "provisioning ignored the lock");
    assert_eq!(count(&admin, "workos_deleted_users").await, 0);
    assert_eq!(written(&admin).await, [0; 6]);

    gate.commit().await.unwrap();
    let outcome = unblocked(recorder, "the recorder").await.unwrap();
    assert_eq!(
        outcome,
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: None,
            deactivated_operator: None,
        }
    );
    // Only the re-check under the lock can see the tombstone.
    unblocked(provisioning, "provisioning")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_provisioning_committed_first_is_deactivated_by_the_waiting_recorder(admin: PgPool) {
    const SUB: &str = "user_provisioned_first";
    let h = harness(&admin).await;
    h.fake.user(SUB, "provisioned-first@acme.test");

    // Queue provisioning, then the recorder, behind a held lock.
    let gate = hold_user_lock(&admin, SUB).await;
    let pool = h.pool.clone();
    let provisioning = tokio::spawn(async move {
        WorkspaceProvisioningRepo::new(&pool)
            .create_workspace(
                WorkosPerson {
                    workos_user_id: SUB,
                    email: "provisioned-first@acme.test",
                    display_name: None,
                },
                NewWorkspace {
                    slug: "provisioned-first",
                    name: "Provisioned first",
                    workos_org_id: "org_provisioned_first",
                    owner_membership_id: "om_provisioned_first",
                    seen_at: chrono::Utc::now(),
                    trial_credits_qcr: anseo_billing::FREE_TRIAL_CREDITS_QCR,
                },
            )
            .await
    });
    wait_for_lock_waiters(&admin, SUB, 1, "provisioning").await;
    let pool = h.pool.clone();
    let recorder = tokio::spawn(async move {
        WorkspaceProvisioningRepo::new(&pool)
            .record_deleted_user(SUB)
            .await
    });
    wait_for_lock_waiters(&admin, SUB, 2, "the recorder").await;
    assert!(!provisioning.is_finished(), "provisioning ignored the lock");
    assert!(!recorder.is_finished(), "the recorder ignored the lock");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_deleted_users").await, 0);

    gate.commit().await.unwrap();
    assert_eq!(
        unblocked(provisioning, "provisioning").await.unwrap(),
        ProvisionOutcome::Written
    );
    let outcome = unblocked(recorder, "the recorder").await.unwrap();
    let operator_id: Uuid =
        sqlx::query_scalar("SELECT id FROM operators WHERE workos_user_id = $1")
            .bind(SUB)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(
        outcome,
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: Some(operator_id),
            deactivated_operator: Some(operator_id),
        }
    );

    // The workspace stays as written; its owner is deactivated.
    assert!(deactivated_at(&admin, SUB).await.is_some());
    assert_eq!(written(&admin).await, [1; 6]);
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);
    provision(&h, SUB)
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [1; 6]);
    assert!(h.fake.world().orgs.is_empty());
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_write_paths_refuse_a_tombstoned_user_themselves(admin: PgPool) {
    inviting_org(&admin, "org_invite").await;
    sqlx::query("INSERT INTO workos_deleted_users (workos_user_id) VALUES ('user_gone')")
        .execute(&admin)
        .await
        .unwrap();
    let pool = restricted_pool(&admin).await;
    let repo = WorkspaceProvisioningRepo::new(&pool);
    let person = WorkosPerson {
        workos_user_id: "user_gone",
        email: "gone@acme.test",
        display_name: None,
    };

    // No route in front: only the check under the lock can refuse.
    let created = repo
        .create_workspace(
            person,
            NewWorkspace {
                slug: "gone",
                name: "Gone",
                workos_org_id: "org_gone",
                owner_membership_id: "om_gone",
                seen_at: chrono::Utc::now(),
                trial_credits_qcr: anseo_billing::FREE_TRIAL_CREDITS_QCR,
            },
        )
        .await
        .unwrap();
    assert_eq!(created, ProvisionOutcome::Deactivated);
    let joined = repo
        .join_organizations(
            person,
            &[SeenMembership {
                membership_id: "om_gone_invite",
                workos_org_id: "org_invite",
                role: "admin",
            }],
            chrono::Utc::now(),
        )
        .await
        .unwrap();
    assert_eq!(joined, ProvisionOutcome::Deactivated);
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn recording_a_deletion_deactivates_the_mapped_operator_once(admin: PgPool) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    let repo = WorkspaceProvisioningRepo::new(&h.pool);
    h.fake.user("user_member", "member@acme.test");
    h.fake
        .membership("user_member", "org_invite", "active", "admin");
    provision(&h, "user_member")
        .await
        .expect(StatusCode::OK, "");
    let operator_id: Uuid =
        sqlx::query_scalar("SELECT id FROM operators WHERE workos_user_id = 'user_member'")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(deactivated_at(&admin, "user_member").await, None);

    let first = repo.record_deleted_user("user_member").await.unwrap();
    assert_eq!(
        first,
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: Some(operator_id),
            deactivated_operator: Some(operator_id),
        }
    );
    let deactivated = deactivated_at(&admin, "user_member").await;
    assert!(deactivated.is_some());
    let recorded_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT deleted_at FROM workos_deleted_users")
            .fetch_one(&admin)
            .await
            .unwrap();

    // A redelivery changes nothing and says so.
    let second = repo.record_deleted_user("user_member").await.unwrap();
    assert_eq!(
        second,
        DeletedUserOutcome {
            tombstone: Tombstone::AlreadyPresent,
            operator: Some(operator_id),
            deactivated_operator: None,
        }
    );
    assert_eq!(deactivated_at(&admin, "user_member").await, deactivated);
    let rows: Vec<(String, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT workos_user_id, deleted_at FROM workos_deleted_users")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(rows, vec![("user_member".to_string(), recorded_at)]);

    // The operator row, its membership and its role are all still there.
    let roles: Vec<(Uuid, Uuid, String)> =
        sqlx::query_as("SELECT operator_id, org_id, role::text FROM operator_org_roles")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(roles, vec![(operator_id, org, "admin".to_string())]);
    assert_eq!(written(&admin).await, [1, 1, 1, 0, 0, 0]);
    provision(&h, "user_member")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [1, 1, 1, 0, 0, 0]);

    // An earlier deactivation keeps its time.
    let off_id = operator(&admin, "off", "off@acme.test", Some("user_off")).await;
    sqlx::query(
        "UPDATE operators SET deactivated_at = '2026-01-01T00:00:00Z' \
         WHERE workos_user_id = 'user_off'",
    )
    .execute(&admin)
    .await
    .unwrap();
    let earlier = deactivated_at(&admin, "user_off").await;
    let off = repo.record_deleted_user("user_off").await.unwrap();
    assert_eq!(
        off,
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: Some(off_id),
            deactivated_operator: None,
        }
    );
    assert_eq!(deactivated_at(&admin, "user_off").await, earlier);
}

/// The recorder needs nothing beyond what the tombstone migration grants to a
/// runtime role that existed, with its operator privileges, when it ran.
#[sqlx::test(migrations = false)]
async fn the_recorder_works_with_only_the_grants_of_its_migration(admin: PgPool) {
    admin
        .execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {TOMBSTONE_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$"
            )
            .as_str(),
        )
        .await
        .expect("create role");
    let all = sqlx::migrate!("../../crates/storage/migrations");
    let earlier: Vec<_> = all
        .migrations
        .iter()
        .filter(|m| m.version < TOMBSTONE_MIGRATION)
        .cloned()
        .collect();
    assert_eq!(
        all.migrations
            .iter()
            .filter(|m| m.version == TOMBSTONE_MIGRATION)
            .count(),
        1,
        "the tombstone migration is embedded"
    );
    sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(earlier),
        ignore_missing: false,
        locking: true,
        no_tx: false,
    }
    .run(&admin)
    .await
    .expect("apply the migrations before the tombstone migration");
    // The role's whole grant set: no table but `operators`.
    admin
        .execute(
            format!(
                "GRANT USAGE ON SCHEMA public TO {TOMBSTONE_ROLE}; \
                 GRANT SELECT, INSERT, UPDATE ON public.operators TO {TOMBSTONE_ROLE}"
            )
            .as_str(),
        )
        .await
        .expect("grant");
    all.run(&admin)
        .await
        .expect("apply the tombstone migration");

    let privileges: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege($1, 'public.workos_deleted_users', 'SELECT'), \
                has_table_privilege($1, 'public.workos_deleted_users', 'INSERT'), \
                has_table_privilege($1, 'public.workos_deleted_users', 'UPDATE'), \
                has_table_privilege($1, 'public.workos_deleted_users', 'DELETE')",
    )
    .bind(TOMBSTONE_ROLE)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(privileges, (true, true, false, false));

    let mapped = operator(&admin, "mapped", "mapped@acme.test", Some("user_mapped")).await;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {TOMBSTONE_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("restricted pool");
    let role: (String, bool, bool) = sqlx::query_as(
        "SELECT rolname::text, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(role, (TOMBSTONE_ROLE.to_string(), false, false));

    let repo = WorkspaceProvisioningRepo::new(&pool);
    assert_eq!(
        repo.record_deleted_user("user_mapped").await.unwrap(),
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: Some(mapped),
            deactivated_operator: Some(mapped),
        }
    );
    assert_eq!(
        repo.record_deleted_user("user_mapped").await.unwrap(),
        DeletedUserOutcome {
            tombstone: Tombstone::AlreadyPresent,
            operator: Some(mapped),
            deactivated_operator: None,
        }
    );
    assert_eq!(
        repo.record_deleted_user("user_unmapped").await.unwrap(),
        DeletedUserOutcome {
            tombstone: Tombstone::Recorded,
            operator: None,
            deactivated_operator: None,
        }
    );
    assert!(deactivated_at(&admin, "user_mapped").await.is_some());
    assert_eq!(count(&admin, "workos_deleted_users").await, 2);
}

// ── The WorkOS webhook route and provisioning, end to end ────────────────────

fn webhook_event(id: &str, kind: &str, data: Value) -> Value {
    json!({
        "id": id, "event": kind, "created_at": chrono::Utc::now().to_rfc3339(), "data": data,
    })
}

fn user_deleted(id: &str, user: &str) -> Value {
    webhook_event(id, "user.deleted", json!({ "id": user }))
}

/// An active membership of `user` in the WorkOS organization `org`.
fn membership_event(id: &str, kind: &str, user: &str, org: &str, role: &str) -> Value {
    webhook_event(
        id,
        &format!("organization_membership.{kind}"),
        json!({
            "id": format!("om_{user}_{org}"), "user_id": user, "organization_id": org,
            "role": { "slug": role }, "status": "active",
        }),
    )
}

/// `event` as WorkOS delivers it to `POST /v1/webhooks/workos`, signed.
fn signed_webhook(event: &Value) -> Request<Body> {
    let body = event.to_string();
    let millis = chrono::Utc::now().timestamp_millis();
    let mut mac = Hmac::<Sha256>::new_from_slice(WEBHOOK_SECRET.as_bytes()).unwrap();
    mac.update(format!("{millis}.{body}").as_bytes());
    let signature = format!(
        "t={millis}, v1={}",
        hex::encode(mac.finalize().into_bytes())
    );
    Request::builder()
        .method("POST")
        .uri("/v1/webhooks/workos")
        .header("content-type", "application/json")
        .header("WorkOS-Signature", signature)
        .body(Body::from(body))
        .unwrap()
}

/// Deliver `event` through the real route and require that it was handled.
async fn deliver(h: &Harness, event: &Value) -> Reply {
    let reply = send(&h.app, signed_webhook(event)).await;
    reply.expect(StatusCode::OK, "");
    reply
}

/// The recorded outcome of a processed webhook event.
async fn webhook_outcome(admin: &PgPool, event_id: &str) -> String {
    sqlx::query_scalar(
        "SELECT outcome FROM workos_webhook_events \
         WHERE event_id = $1 AND processed_at IS NOT NULL",
    )
    .bind(event_id)
    .fetch_one(admin)
    .await
    .unwrap()
}

async fn active_operators(admin: &PgPool, sub: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM operators WHERE workos_user_id = $1 AND deactivated_at IS NULL",
    )
    .bind(sub)
    .fetch_one(admin)
    .await
    .unwrap()
}

async fn role_in(admin: &PgPool, sub: &str, org: Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT r.role::text FROM operator_org_roles r JOIN operators o ON o.id = r.operator_id \
         WHERE o.workos_user_id = $1 AND r.org_id = $2",
    )
    .bind(sub)
    .bind(org)
    .fetch_optional(admin)
    .await
    .unwrap()
}

fn spawn_request(h: &Harness, request: Request<Body>) -> tokio::task::JoinHandle<Reply> {
    let app = h.app.clone();
    tokio::spawn(async move { send(&app, request).await })
}

fn provisioning_request(sub: &str) -> Request<Body> {
    post(
        "/v1/workspaces",
        &token(sub, None, None),
        json!({ "turnstile_token": challenge() }),
    )
}

/// AC5a, through the real webhook route: a signed `user.deleted` for a WorkOS
/// user id that no operator is mapped to records the tombstone, and a
/// still-valid token for that id then provisions nothing.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deletion_webhook_for_an_unmapped_user_blocks_provisioning_end_to_end(admin: PgPool) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;

    // The user holds an active admin membership in an organization Anseo
    // knows. Its event arrived before any operator was mapped, so it is stored.
    h.fake.user("user_gone", "gone@acme.test");
    h.fake
        .membership("user_gone", "org_invite", "active", "admin");
    deliver(
        &h,
        &membership_event("evt_m1", "created", "user_gone", "org_invite", "admin"),
    )
    .await;
    assert_eq!(
        webhook_outcome(&admin, "evt_m1").await,
        "membership_recorded_unmapped"
    );

    let deleted = user_deleted("evt_d1", "user_gone");
    assert_eq!(deliver(&h, &deleted).await.body["status"], "processed");
    assert_eq!(
        webhook_outcome(&admin, "evt_d1").await,
        "user_tombstoned_unmapped"
    );
    let tombstones: Vec<String> =
        sqlx::query_scalar("SELECT workos_user_id FROM workos_deleted_users")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(tombstones, vec!["user_gone".to_string()]);
    // A redelivery is a duplicate, and a second event for the same user finds
    // the tombstone.
    assert_eq!(deliver(&h, &deleted).await.body["status"], "duplicate");
    deliver(&h, &user_deleted("evt_d2", "user_gone")).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_d2").await,
        "user_already_tombstoned"
    );
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);

    // The access token is still valid. Nothing is provisioned, and WorkOS is
    // not even asked: the only outbound call is the challenge verification.
    let calls_before = h.fake.world().calls.len();
    provision(&h, "user_gone")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(
        h.fake.world().calls[calls_before..],
        ["POST /siteverify".to_string()]
    );
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);
    assert!(h.fake.world().orgs.is_empty());
    assert_eq!(role_in(&admin, "user_gone", org).await, None);
    assert_eq!(
        count(&admin, "workos_memberships WHERE applied_at IS NULL").await,
        1,
        "the stored membership stays unapplied"
    );

    // A membership event that arrives after the deletion grants nothing either.
    deliver(
        &h,
        &membership_event("evt_m2", "updated", "user_gone", "org_invite", "owner"),
    )
    .await;
    assert_eq!(
        webhook_outcome(&admin, "evt_m2").await,
        "membership_recorded_unmapped"
    );
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);

    // A deleted user without any membership would otherwise get a workspace
    // of their own, and a WorkOS organization with it.
    h.fake.user("user_gone_alone", "alone@acme.test");
    deliver(&h, &user_deleted("evt_d3", "user_gone_alone")).await;
    provision(&h, "user_gone_alone")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);
    assert!(h.fake.world().orgs.is_empty());
    assert!(!h
        .fake
        .world()
        .calls
        .iter()
        .any(|call| call == "POST /organizations"));

    // Someone else is not affected.
    h.fake.user("user_live", "live@acme.test");
    provision(&h, "user_live")
        .await
        .expect(StatusCode::CREATED, "");
}

/// `user.deleted` for a mapped user: the operator is deactivated as before,
/// and the tombstone is recorded with it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deletion_webhook_deactivates_a_provisioned_operator_and_records_the_tombstone(
    admin: PgPool,
) {
    let h = harness(&admin).await;
    h.fake.user("user_owner", "owner@acme.test");
    provision(&h, "user_owner")
        .await
        .expect(StatusCode::CREATED, "");
    assert_eq!(active_operators(&admin, "user_owner").await, 1);
    sqlx::query(
        "INSERT INTO operator_sessions (operator_id, token_hash, expires_at) \
         SELECT id, 'session-hash', now() + interval '1 hour' FROM operators \
         WHERE workos_user_id = 'user_owner'",
    )
    .execute(&admin)
    .await
    .unwrap();

    deliver(&h, &user_deleted("evt_owner", "user_owner")).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_owner").await,
        "operator_deactivated"
    );
    let deactivated = deactivated_at(&admin, "user_owner").await;
    assert!(deactivated.is_some());
    assert_eq!(
        count(
            &admin,
            "workos_deleted_users WHERE workos_user_id = 'user_owner'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&admin, "operator_sessions WHERE revoked_at IS NULL").await,
        0
    );
    // The workspace is kept; its owner can no longer use it or get another.
    assert_eq!(written(&admin).await, [1; 6]);
    provision(&h, "user_owner")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [1; 6]);
    assert_eq!(h.fake.world().orgs.len(), 1);

    // A second deletion event changes nothing and says so.
    deliver(&h, &user_deleted("evt_owner_again", "user_owner")).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_owner_again").await,
        "operator_already_deactivated"
    );
    assert_eq!(deactivated_at(&admin, "user_owner").await, deactivated);
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);
}

/// Queue a signed `user.deleted` and then a provisioning request for `sub`
/// behind a held user lock, so the deletion commits after the request has
/// passed its early check and reached the locked write. Returns the
/// provisioning reply.
async fn overtake_provisioning_with_a_deletion(
    h: &Harness,
    admin: &PgPool,
    sub: &str,
    event_id: &str,
) -> Reply {
    let gate = hold_user_lock(admin, sub).await;
    let deletion = spawn_request(h, signed_webhook(&user_deleted(event_id, sub)));
    wait_for_lock_waiters(admin, sub, 1, "the deletion webhook").await;
    let provisioning = spawn_request(h, provisioning_request(sub));
    wait_for_lock_waiters(admin, sub, 2, "provisioning").await;
    assert!(!deletion.is_finished(), "the deletion ignored the lock");
    assert!(!provisioning.is_finished(), "provisioning ignored the lock");
    assert_eq!(count(admin, "workos_deleted_users").await, 0);

    gate.commit().await.unwrap();
    unblocked(deletion, "the deletion webhook")
        .await
        .expect(StatusCode::OK, "");
    assert_eq!(
        webhook_outcome(admin, event_id).await,
        "user_tombstoned_unmapped"
    );
    unblocked(provisioning, "provisioning").await
}

/// `user.deleted` concurrently with a provisioning request, through the real
/// route. The request created its WorkOS organization before the deletion
/// committed; once the locked write refuses, it deletes that organization, so
/// a deleted user leaves none behind.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deletion_that_overtakes_provisioning_leaves_no_workos_organization(admin: PgPool) {
    const SUB: &str = "user_overtaken";
    let h = harness(&admin).await;
    h.fake.user(SUB, "overtaken@acme.test");

    overtake_provisioning_with_a_deletion(&h, &admin, SUB, "evt_overtaken")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);

    let world = h.fake.world();
    let created = world
        .calls
        .iter()
        .position(|call| call == "POST /organizations")
        .expect("the request created its WorkOS organization");
    let deleted = world
        .calls
        .iter()
        .position(|call| call == "DELETE /organizations/org_wos_0")
        .expect("the request deleted the WorkOS organization it created");
    assert!(created < deleted);
    assert!(world.orgs.is_empty(), "no WorkOS organization is left");
    assert!(world.memberships.is_empty());
}

/// The cleanup is best effort: when WorkOS refuses the deletion, the request is
/// still refused, nothing is written, and a stable warning names the
/// organization that is left.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_failed_cleanup_of_the_workos_organization_is_logged_and_still_refuses(admin: PgPool) {
    let h = harness(&admin).await;
    // Unique in this process: the log buffer is shared by every test.
    let sub = format!("user_cleanup_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "cleanup@acme.test");
    h.fake.world().fail_organization_deletes = true;

    overtake_provisioning_with_a_deletion(&h, &admin, &sub, "evt_cleanup")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(h.fake.world().orgs.len(), 1);
    let logged = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    let warnings: Vec<&str> = logged
        .lines()
        .filter(|line| {
            line.contains("provisioning.workos_organization_cleanup_failed") && line.contains(&sub)
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(warnings[0].contains("org_wos_0"), "{}", warnings[0]);
}

/// Only an organization created by this very request is deleted. One left by
/// an earlier attempt of the same user is found, not created, and is kept.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_refused_request_never_deletes_an_organization_it_did_not_create(admin: PgPool) {
    const SUB: &str = "user_earlier_attempt";
    let h = harness(&admin).await;
    h.fake.user(SUB, "earlier@acme.test");
    h.fake.world().orgs.push(FakeOrg {
        id: "org_earlier".into(),
        external_id: Some(format!("anseo-selfserve:{SUB}")),
    });

    overtake_provisioning_with_a_deletion(&h, &admin, SUB, "evt_earlier")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [0; 6]);
    let world = h.fake.world();
    assert_eq!(world.orgs.len(), 1);
    assert_eq!(world.orgs[0].id, "org_earlier");
    assert!(!world.calls.iter().any(|call| call.starts_with("DELETE ")));
}

/// `user.deleted`, a membership event and a provisioning request for the same
/// user all take the user lock first, so they run one after another and cannot
/// deadlock, whatever their order.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deletion_a_membership_event_and_provisioning_for_one_user_never_deadlock(admin: PgPool) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;

    // In a known order: all three queue on the user lock.
    const SUB: &str = "user_three_way";
    h.fake.user(SUB, "three-way@acme.test");
    h.fake.membership(SUB, "org_invite", "active", "admin");
    let gate = hold_user_lock(&admin, SUB).await;
    let deletion = spawn_request(&h, signed_webhook(&user_deleted("evt_3d", SUB)));
    wait_for_lock_waiters(&admin, SUB, 1, "the deletion webhook").await;
    let membership = spawn_request(
        &h,
        signed_webhook(&membership_event(
            "evt_3m",
            "created",
            SUB,
            "org_invite",
            "admin",
        )),
    );
    wait_for_lock_waiters(&admin, SUB, 2, "the membership webhook").await;
    let provisioning = spawn_request(&h, provisioning_request(SUB));
    wait_for_lock_waiters(&admin, SUB, 3, "provisioning").await;
    gate.commit().await.unwrap();
    unblocked(deletion, "the deletion webhook")
        .await
        .expect(StatusCode::OK, "");
    unblocked(membership, "the membership webhook")
        .await
        .expect(StatusCode::OK, "");
    unblocked(provisioning, "provisioning")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(
        webhook_outcome(&admin, "evt_3d").await,
        "user_tombstoned_unmapped"
    );
    assert_eq!(
        webhook_outcome(&admin, "evt_3m").await,
        "membership_recorded_unmapped"
    );
    assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0]);

    // In whatever order the runtime picks, several times over.
    for round in 0..6 {
        let sub = format!("user_race_{round}");
        h.fake.user(&sub, &format!("race-{round}@acme.test"));
        h.fake.membership(&sub, "org_invite", "active", "admin");
        let deletion_id = format!("evt_race_d{round}");
        let requests = [
            signed_webhook(&user_deleted(&deletion_id, &sub)),
            signed_webhook(&membership_event(
                &format!("evt_race_m{round}"),
                "created",
                &sub,
                "org_invite",
                "admin",
            )),
            provisioning_request(&sub),
        ];
        let [deletion, membership, provisioning] = requests.map(|r| spawn_request(&h, r));
        unblocked(deletion, "the deletion webhook")
            .await
            .expect(StatusCode::OK, "");
        unblocked(membership, "the membership webhook")
            .await
            .expect(StatusCode::OK, "");
        let reply = unblocked(provisioning, "provisioning").await;
        // Provisioning either lost (refused) or won (joined, then deactivated).
        match reply.status {
            StatusCode::OK => assert_eq!(reply.body["org_id"], org.to_string()),
            _ => reply.expect(StatusCode::FORBIDDEN, "account_deactivated"),
        }
        assert_eq!(
            count(
                &admin,
                &format!("workos_deleted_users WHERE workos_user_id = '{sub}'")
            )
            .await,
            1
        );
        assert_eq!(
            active_operators(&admin, &sub).await,
            0,
            "round {round}: a deleted user has an active operator"
        );
        // An operator exists exactly when provisioning won the lock.
        let mapped = count(&admin, &format!("operators WHERE workos_user_id = '{sub}'")).await;
        assert_eq!(mapped, i64::from(reply.status == StatusCode::OK));
        assert_eq!(
            webhook_outcome(&admin, &deletion_id).await,
            if mapped == 1 {
                "operator_deactivated"
            } else {
                "user_tombstoned_unmapped"
            }
        );
        provision(&h, &sub)
            .await
            .expect(StatusCode::FORBIDDEN, "account_deactivated");
    }
    assert!(h.fake.world().orgs.is_empty());
}

/// AC5a on the combined code: a member provisioned as `admin` keeps that role
/// when WorkOS reports a role slug Anseo does not know, in the webhook path
/// and in the replay of provisioning.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_role_webhook_keeps_the_provisioned_role_and_the_replay_returns_it(
    admin: PgPool,
) {
    let org = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    h.fake.user("user_admin", "admin@acme.test");
    h.fake
        .membership("user_admin", "org_invite", "active", "admin");
    let first = provision(&h, "user_admin").await;
    first.expect(StatusCode::OK, "");
    assert_eq!(first.body["role"], "admin");

    // Unique in this process: the log buffer is shared by every test.
    let slug = format!("unmapped_{}", Uuid::new_v4().simple());
    deliver(
        &h,
        &membership_event("evt_unknown", "updated", "user_admin", "org_invite", &slug),
    )
    .await;
    assert_eq!(
        webhook_outcome(&admin, "evt_unknown").await,
        "membership_role_unknown"
    );
    assert_eq!(
        role_in(&admin, "user_admin", org).await.as_deref(),
        Some("admin")
    );
    let logged = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    let warnings: Vec<&str> = logged.lines().filter(|line| line.contains(&slug)).collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(
        warnings[0].contains("workos_webhook.unknown_role"),
        "{}",
        warnings[0]
    );
    assert!(warnings[0].contains("user_admin"), "{}", warnings[0]);

    // WorkOS reports the same unknown role to provisioning. The replay answers
    // with the role the member already has.
    h.fake
        .world()
        .memberships
        .iter_mut()
        .for_each(|m| m.role = slug.clone());
    let replay = provision(&h, "user_admin").await;
    replay.expect(StatusCode::OK, "");
    assert_eq!(replay.body["org_id"], org.to_string());
    assert_eq!(replay.body["role"], "admin");
    assert_eq!(
        role_in(&admin, "user_admin", org).await.as_deref(),
        Some("admin")
    );
    assert_eq!(count(&admin, "operator_org_roles").await, 1);
}

// ── Provisioning and membership events share one rule (audit points 3 to 10) ─

/// A membership event for the WorkOS membership `membership`, created
/// `offset_secs` from now: negative for an event older than anything a
/// request reads from WorkOS now, positive for a newer one.
#[allow(clippy::too_many_arguments)]
fn membership_event_of(
    id: &str,
    kind: &str,
    membership: &str,
    user: &str,
    org: &str,
    role: &str,
    status: &str,
    offset_secs: i64,
) -> Value {
    let created_at = chrono::Utc::now() + chrono::Duration::seconds(offset_secs);
    json!({
        "id": id,
        "event": format!("organization_membership.{kind}"),
        "created_at": created_at.to_rfc3339(),
        "data": {
            "id": membership, "user_id": user, "organization_id": org,
            "role": { "slug": role }, "status": status,
        },
    })
}

/// What is stored for one WorkOS user: every membership as (id, role slug,
/// active, deleted, applied), every role as (WorkOS organization, role), and
/// the number of brand grants and of operators.
#[derive(Debug, PartialEq, Eq)]
struct StoredAccess {
    memberships: Vec<(String, Option<String>, bool, bool, bool)>,
    roles: Vec<(Option<String>, String)>,
    brand_grants: i64,
    operators: i64,
}

async fn stored_access(admin: &PgPool, sub: &str) -> StoredAccess {
    StoredAccess {
        memberships: sqlx::query_as(
            "SELECT membership_id, role_slug, active, deleted, applied_at IS NOT NULL \
             FROM workos_memberships WHERE workos_user_id = $1 ORDER BY membership_id",
        )
        .bind(sub)
        .fetch_all(admin)
        .await
        .unwrap(),
        roles: sqlx::query_as(
            "SELECT g.workos_org_id, r.role::text FROM operator_org_roles r \
             JOIN operators o ON o.id = r.operator_id \
             JOIN organizations g ON g.id = r.org_id \
             WHERE o.workos_user_id = $1 ORDER BY 1, 2",
        )
        .bind(sub)
        .fetch_all(admin)
        .await
        .unwrap(),
        brand_grants: sqlx::query_scalar(
            "SELECT count(*) FROM brand_grants b JOIN operators o ON o.id = b.operator_id \
             WHERE o.workos_user_id = $1",
        )
        .bind(sub)
        .fetch_one(admin)
        .await
        .unwrap(),
        operators: count(admin, &format!("operators WHERE workos_user_id = '{sub}'")).await,
    }
}

/// The ids the fake WorkOS gives to the next organization and the next
/// membership it creates.
fn next_workos_ids(h: &Harness) -> (String, String) {
    let world = h.fake.world();
    (
        format!("org_wos_{}", world.orgs.len()),
        format!("om_{}", world.memberships.len()),
    )
}

/// WorkOS sends `organization_membership.created` for the owner of the
/// organization that provisioning creates there. It can arrive before the
/// provisioning transaction commits or after it, and this repository does not
/// know which role slug it carries. Through the real routes, for the three
/// kinds of slug: whichever comes first, the user ends as the one owner, with
/// the same stored membership.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_owner_membership_event_leaves_a_new_workspace_alone_in_either_order(admin: PgPool) {
    let h = harness(&admin).await;
    for (name, role, offset_secs, outcome_after) in [
        // A slug that is not an Anseo role, such as a WorkOS default.
        ("slug", "member", 3600, "membership_role_unknown"),
        // The role provisioning asked WorkOS for.
        ("same", "owner", 3600, "membership_synced"),
        // An older state of the membership with another known role.
        ("stale", "admin", -3600, "membership_synced"),
    ] {
        // The event first: nothing is mapped yet, so it is only stored.
        let first = format!("user_{name}_event_first");
        h.fake.user(&first, &format!("{name}-first@acme.test"));
        let (org, membership) = next_workos_ids(&h);
        let event_id = format!("evt_{name}_first");
        deliver(
            &h,
            &membership_event_of(
                &event_id,
                "created",
                &membership,
                &first,
                &org,
                role,
                "active",
                offset_secs,
            ),
        )
        .await;
        assert_eq!(
            webhook_outcome(&admin, &event_id).await,
            "membership_recorded_unmapped"
        );
        let reply = provision(&h, &first).await;
        reply.expect(StatusCode::CREATED, "");
        assert_eq!(reply.body["role"], "owner", "{name}");
        assert_eq!(reply.body["workos_organization_id"], org.as_str());

        // Provisioning first, then the event.
        let last = format!("user_{name}_event_last");
        h.fake.user(&last, &format!("{name}-last@acme.test"));
        let (org_last, membership_last) = next_workos_ids(&h);
        provision(&h, &last).await.expect(StatusCode::CREATED, "");
        let event_id = format!("evt_{name}_last");
        deliver(
            &h,
            &membership_event_of(
                &event_id,
                "created",
                &membership_last,
                &last,
                &org_last,
                role,
                "active",
                offset_secs,
            ),
        )
        .await;
        assert_eq!(webhook_outcome(&admin, &event_id).await, outcome_after);

        // One owner role, one stored membership with the role `owner`, applied.
        let expected = |org: &str, membership: &str| StoredAccess {
            memberships: vec![(
                membership.to_string(),
                Some("owner".to_string()),
                true,
                false,
                true,
            )],
            roles: vec![(Some(org.to_string()), "owner".to_string())],
            brand_grants: 0,
            operators: 1,
        };
        assert_eq!(
            stored_access(&admin, &first).await,
            expected(&org, &membership),
            "{name}: the event before provisioning"
        );
        assert_eq!(
            stored_access(&admin, &last).await,
            expected(&org_last, &membership_last),
            "{name}: the event after provisioning"
        );
        for sub in [&first, &last] {
            let replay = provision(&h, sub).await;
            replay.expect(StatusCode::OK, "");
            assert_eq!(replay.body["role"], "owner", "{name}");
        }
    }
    // Six users, six workspaces, six owner roles and nothing else.
    assert_eq!(written(&admin).await, [6; 6]);
}

/// A membership event that is newer than what a request reads from WorkOS is
/// a real change there. After provisioning it is applied like any other.
/// Before provisioning it stops the request: nothing is written, the answer
/// is 503 and the next request reads WorkOS again.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_newer_membership_event_changes_the_owner_or_stops_provisioning(admin: PgPool) {
    let h = harness(&admin).await;

    // After provisioning: the owner becomes a viewer, as WorkOS says.
    h.fake.user("user_demoted", "demoted@acme.test");
    let (org, membership) = next_workos_ids(&h);
    provision(&h, "user_demoted")
        .await
        .expect(StatusCode::CREATED, "");
    deliver(
        &h,
        &membership_event_of(
            "evt_demoted",
            "updated",
            &membership,
            "user_demoted",
            &org,
            "viewer",
            "active",
            3600,
        ),
    )
    .await;
    assert_eq!(
        webhook_outcome(&admin, "evt_demoted").await,
        "membership_synced"
    );
    assert_eq!(
        stored_access(&admin, "user_demoted").await,
        StoredAccess {
            memberships: vec![(
                membership.clone(),
                Some("viewer".to_string()),
                true,
                false,
                true
            )],
            roles: vec![(Some(org.clone()), "viewer".to_string())],
            brand_grants: 0,
            operators: 1,
        }
    );
    let replay = provision(&h, "user_demoted").await;
    replay.expect(StatusCode::OK, "");
    assert_eq!(replay.body["role"], "viewer");

    // Before provisioning: the same event is stored, and the request that
    // read an older state writes nothing.
    let before = written(&admin).await;
    // Unique in this process: the log buffer is shared by every test.
    let sub = format!("user_stopped_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "stopped@acme.test");
    let (org, membership) = next_workos_ids(&h);
    deliver(
        &h,
        &membership_event_of(
            "evt_stopped",
            "updated",
            &membership,
            &sub,
            &org,
            "viewer",
            "active",
            3600,
        ),
    )
    .await;
    for _ in 0..2 {
        provision(&h, &sub)
            .await
            .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    }
    assert_eq!(written(&admin).await, before);
    assert_eq!(
        stored_access(&admin, &sub).await,
        StoredAccess {
            memberships: vec![(membership, Some("viewer".to_string()), true, false, false)],
            roles: vec![],
            brand_grants: 0,
            operators: 0,
        }
    );
    let logged = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    let notes: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains("provisioning.superseded") && line.contains(&sub))
        .collect();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].contains("INFO"), "{}", notes[0]);
}

/// AC5 on the shared rule — an invited user joins through the same stored
/// memberships as every later event: the join stores the WorkOS membership it
/// read, an older event cannot change the role, a newer one does, and a
/// deletion removes it. A deletion that was stored before the join stops the
/// join.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_invited_member_joins_through_the_shared_membership_rule(admin: PgPool) {
    inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    h.fake.user("user_joined", "joined@acme.test");
    let (_, membership) = next_workos_ids(&h);
    h.fake
        .membership("user_joined", "org_invite", "active", "admin");
    let reply = provision(&h, "user_joined").await;
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["role"], "admin");

    let joined =
        |role: Option<&str>, active: bool, deleted: bool, stored_role: &str| StoredAccess {
            memberships: vec![(
                membership.clone(),
                Some(stored_role.to_string()),
                active,
                deleted,
                true,
            )],
            roles: role
                .map(|role| (Some("org_invite".to_string()), role.to_string()))
                .into_iter()
                .collect(),
            brand_grants: 0,
            operators: 1,
        };
    assert_eq!(
        stored_access(&admin, "user_joined").await,
        joined(Some("admin"), true, false, "admin")
    );

    let event = |id: &str, kind: &str, role: &str, offset_secs: i64| {
        membership_event_of(
            id,
            kind,
            &membership,
            "user_joined",
            "org_invite",
            role,
            "active",
            offset_secs,
        )
    };
    // Older than the state the join read from WorkOS: it changes nothing.
    deliver(&h, &event("evt_join_old", "created", "viewer", -3600)).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_join_old").await,
        "membership_synced"
    );
    assert_eq!(
        stored_access(&admin, "user_joined").await,
        joined(Some("admin"), true, false, "admin")
    );
    // Newer: the role follows WorkOS.
    deliver(&h, &event("evt_join_new", "updated", "billing", 3600)).await;
    assert_eq!(
        stored_access(&admin, "user_joined").await,
        joined(Some("billing"), true, false, "billing")
    );
    // Deleted: the role is removed.
    deliver(&h, &event("evt_join_gone", "deleted", "billing", 3700)).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_join_gone").await,
        "membership_removed"
    );
    assert_eq!(
        stored_access(&admin, "user_joined").await,
        joined(None, false, true, "billing")
    );

    // The deletion of a membership arrives before the user's first request,
    // while the WorkOS API still lists the membership as active.
    let before = written(&admin).await;
    h.fake.user("user_left", "left@acme.test");
    let (_, membership) = next_workos_ids(&h);
    h.fake
        .membership("user_left", "org_invite", "active", "admin");
    deliver(
        &h,
        &membership_event_of(
            "evt_left",
            "deleted",
            &membership,
            "user_left",
            "org_invite",
            "admin",
            "active",
            -3600,
        ),
    )
    .await;
    provision(&h, "user_left")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, before);
    assert_eq!(
        stored_access(&admin, "user_left").await,
        StoredAccess {
            memberships: vec![(membership, Some("admin".to_string()), false, true, false)],
            roles: vec![],
            brand_grants: 0,
            operators: 0,
        }
    );
}

/// Audit point 12 — the log capture holds plain text: no colour codes and no
/// timestamps. An assertion on it therefore does not depend on `NO_COLOR`, on
/// a terminal or on the clock, and no fake id can match the digits of a time.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_log_capture_has_no_colour_codes_and_no_timestamps(admin: PgPool) {
    inviting_org(&admin, "org_plain").await;
    let h = harness(&admin).await;
    // Unique in this process: the log buffer is shared by every test.
    let sub = format!("user_plain_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "plain@acme.test");
    h.fake.membership(&sub, "org_plain", "active", "member");
    provision(&h, &sub)
        .await
        .expect(StatusCode::FORBIDDEN, "unknown_role");

    let logged = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    assert!(!logged.contains('\u{1b}'), "the capture has colour codes");
    let lines: Vec<&str> = logged.lines().filter(|line| line.contains(&sub)).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    // The level comes first: nothing, such as a time, stands before it.
    assert!(lines[0].trim_start().starts_with("WARN "), "{}", lines[0]);
    assert!(
        lines[0].contains("workspace_provisioning.unknown_role"),
        "{}",
        lines[0]
    );
}

// ── Audit round 4: answers that do not depend on WorkOS, and the WorkOS side ─

/// AC5 — a deactivated operator is refused with 403 `account_deactivated`
/// before WorkOS is asked about the user. WorkOS no longer knows a deleted
/// user, so the answer must not depend on what it says: not on a 404, not on
/// an unverified email and not on an outage.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deactivated_operator_gets_403_whatever_workos_says(admin: PgPool) {
    const SUB: &str = "user_deleted_owner";
    let h = harness(&admin).await;
    h.fake.user(SUB, "deleted-owner@acme.test");
    provision(&h, SUB).await.expect(StatusCode::CREATED, "");
    deliver(&h, &user_deleted("evt_deleted_owner", SUB)).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_deleted_owner").await,
        "operator_deactivated"
    );

    // WorkOS deleted the user: it answers 404 for them from now on.
    h.fake.world().users.clear();
    let calls_before = h.fake.world().calls.len();
    provision(&h, SUB)
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    // WorkOS is not asked: the only outbound call is the challenge.
    assert_eq!(
        h.fake.world().calls[calls_before..],
        ["POST /siteverify".to_string()]
    );

    // WorkOS knows the user again, with an unverified email.
    h.fake.user(SUB, "deleted-owner@acme.test");
    h.fake.world().users[0].verified = false;
    provision(&h, SUB)
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");

    // WorkOS answers 5xx.
    h.fake.world().workos_down = true;
    provision(&h, SUB)
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    h.fake.world().workos_down = false;

    // An operator deactivated by other means, with no tombstone and no WorkOS
    // user, gets the same answer.
    let off = operator(&admin, "off", "off@acme.test", Some("user_off_unknown")).await;
    sqlx::query("UPDATE operators SET deactivated_at = now() WHERE id = $1")
        .bind(off)
        .execute(&admin)
        .await
        .unwrap();
    provision(&h, "user_off_unknown")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");

    // A caller nobody knows still learns nothing but that the token names no
    // WorkOS user.
    provision(&h, "user_never_seen")
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    assert_eq!(written(&admin).await, [1, 2, 1, 1, 1, 1]);
    assert_eq!(h.fake.world().orgs.len(), 1);
}

/// The answer WorkOS gives to "create membership" counts only when it shows
/// an active owner membership itself. A 201 with another status or role
/// commits no workspace: the memberships are listed once, and when they show
/// no active owner either the request answers 503 and writes nothing. The
/// next request starts from the membership WorkOS lists.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_created_membership_counts_only_as_an_active_owner(admin: PgPool) {
    const LIST: &str = "GET /user_management/organization_memberships";
    let h = harness(&admin).await;

    // 201 with the status `pending`.
    h.fake.user("user_pending_owner", "pending-owner@acme.test");
    h.fake.world().create_memberships_as = Some(("pending", "owner"));
    let calls_before = h.fake.world().calls.len();
    provision(&h, "user_pending_owner")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_memberships").await, 0);
    // Listed at the start of the request, and once more after the creation.
    let listed = h.fake.world().calls[calls_before..]
        .iter()
        .filter(|call| *call == LIST)
        .count();
    assert_eq!(listed, 2);
    // The next request reads the pending membership and answers for it.
    provision(&h, "user_pending_owner")
        .await
        .expect(StatusCode::CONFLICT, "invitation_pending");
    assert_eq!(written(&admin).await, [0; 6]);

    // 201 with an active membership that has another role.
    h.fake.user("user_other_role", "other-role@acme.test");
    h.fake.world().create_memberships_as = Some(("active", "member"));
    provision(&h, "user_other_role")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_memberships").await, 0);
    // The next request finds that membership, sets its role and provisions.
    h.fake.world().create_memberships_as = None;
    let reply = provision(&h, "user_other_role").await;
    reply.expect(StatusCode::CREATED, "");
    assert_eq!(reply.body["role"], "owner");
    assert_eq!(written(&admin).await, [1; 6]);
    let world = h.fake.world();
    let membership = world
        .memberships
        .iter()
        .find(|m| m.user == "user_other_role")
        .unwrap();
    assert_eq!(membership.role, "owner");
    assert!(world.calls.contains(&format!(
        "PUT /user_management/organization_memberships/{}",
        membership.id
    )));
}

const CREATE_MEMBERSHIP: &str = "POST /user_management/organization_memberships";
const LEFT: &str = "provisioning.workos_organization_left";
const WORKOS_FAILED: &str = "provisioning.workos_failed";
const CLEANUP_FAILED: &str = "provisioning.workos_organization_cleanup_failed";

/// The captured log lines that contain every one of `needles`.
fn logged(needles: &[&str]) -> Vec<String> {
    String::from_utf8_lossy(&logs().0.lock().unwrap())
        .lines()
        .filter(|line| needles.iter().all(|needle| line.contains(needle)))
        .map(str::to_string)
        .collect()
}

/// Start a provisioning request for `sub` and wait until the gate holds its
/// next `call` to the fake. The request goes on when the returned hold is
/// released.
async fn hold_provisioning_at(
    h: &Harness,
    sub: &str,
    call: &str,
) -> (Held, tokio::task::JoinHandle<Reply>) {
    let mut held = h.gate.hold(call);
    let request = spawn_request(h, provisioning_request(sub));
    held.arrived().await;
    (held, request)
}

/// Start a provisioning request for `sub` and delete the user in WorkOS while
/// the request is between its early checks and the creation of the owner
/// membership: the fake forgets the user, and the signed `user.deleted`
/// commits the tombstone. Only then does the gate let the creation of the
/// membership through. Returns the provisioning reply.
async fn delete_user_before_the_membership_is_created(
    h: &Harness,
    admin: &PgPool,
    sub: &str,
    event_id: &str,
) -> Reply {
    let (held, request) = hold_provisioning_at(h, sub, CREATE_MEMBERSHIP).await;
    h.fake.world().users.retain(|u| u.id != sub);
    deliver(h, &user_deleted(event_id, sub)).await;
    assert_eq!(
        webhook_outcome(admin, event_id).await,
        "user_tombstoned_unmapped"
    );
    held.release();
    unblocked(request, "provisioning").await
}

/// A deletion in the middle of the request, before the locked write: the
/// request created the WorkOS organization, and the owner membership cannot
/// be created because the user is gone. The request finds the tombstone,
/// deletes the organization it created and answers 403. A retry is refused.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_user_deleted_before_the_membership_is_created_leaves_no_workos_organization(
    admin: PgPool,
) {
    const SUB: &str = "user_vanished";
    let h = harness(&admin).await;
    h.fake.user(SUB, "vanished@acme.test");

    delete_user_before_the_membership_is_created(&h, &admin, SUB, "evt_vanished")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(written(&admin).await, [0; 6]);
    {
        let world = h.fake.world();
        let position = |call: &str| world.calls.iter().position(|c| c == call);
        let created = position("POST /organizations").expect("the organization was created");
        let refused = position(CREATE_MEMBERSHIP).expect("the membership creation was tried");
        let deleted =
            position("DELETE /organizations/org_wos_0").expect("the organization was deleted");
        assert!(created < refused && refused < deleted);
        assert!(world.orgs.is_empty(), "no WorkOS organization is left");
        assert!(world.memberships.is_empty());
    }

    // A retry is refused before WorkOS is asked anything.
    let calls_before = h.fake.world().calls.len();
    provision(&h, SUB)
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(
        h.fake.world().calls[calls_before..],
        ["POST /siteverify".to_string()]
    );

    // The cleanup is best effort here too: a refused deletion is logged with
    // the organization id, and the answer is the same.
    // Unique in this process: the log buffer is shared by every test.
    let sub = format!("user_vanished_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "vanished-kept@acme.test");
    h.fake.world().fail_organization_deletes = true;
    delete_user_before_the_membership_is_created(&h, &admin, &sub, "evt_vanished_kept")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert_eq!(h.fake.world().orgs.len(), 1);
    let left = h.fake.world().orgs[0].id.clone();
    let warnings = logged(&[CLEANUP_FAILED, &sub]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(warnings[0].contains(&left), "{}", warnings[0]);
    // One warning names it, not two.
    assert_eq!(logged(&[LEFT, &sub]), Vec::<String>::new());
    h.fake.world().fail_organization_deletes = false;

    // An organization this request found, and did not create, is never
    // deleted. The answer is still 403, and one warning names the
    // organization, because no request will find it again.
    let earlier = format!("user_vanished_earlier_{}", Uuid::new_v4().simple());
    h.fake.user(&earlier, "vanished-earlier@acme.test");
    h.fake.world().orgs.push(FakeOrg {
        id: "org_vanished_earlier".into(),
        external_id: Some(format!("anseo-selfserve:{earlier}")),
    });
    let calls_before = h.fake.world().calls.len();
    delete_user_before_the_membership_is_created(&h, &admin, &earlier, "evt_vanished_earlier")
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    {
        let world = h.fake.world();
        assert!(world.orgs.iter().any(|o| o.id == "org_vanished_earlier"));
        assert!(!world.calls[calls_before..]
            .iter()
            .any(|call| call.starts_with("DELETE ")));
    }
    let warnings = logged(&[LEFT, &earlier]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(
        warnings[0].contains("org_vanished_earlier"),
        "{}",
        warnings[0]
    );
    assert!(
        warnings[0].contains("created_by_request=false"),
        "{}",
        warnings[0]
    );
    assert!(
        warnings[0].contains("not_created_by_request"),
        "{}",
        warnings[0]
    );
    assert_eq!(written(&admin).await, [0; 6]);
}

/// The WorkOS organization and membership of a user whose earlier attempt got
/// as far as WorkOS: the organization has the user's external id, and the
/// membership is active with `role`. Returns their ids.
fn own_workos_organization(h: &Harness, sub: &str, role: &str) -> (String, String) {
    let (org, membership) = next_workos_ids(h);
    h.fake.world().orgs.push(FakeOrg {
        id: org.clone(),
        external_id: Some(format!("anseo-selfserve:{sub}")),
    });
    h.fake.membership(sub, &org, "active", role);
    (org, membership)
}

/// One owner role and one stored, applied owner membership.
fn owner_access(org: &str, membership: &str) -> StoredAccess {
    StoredAccess {
        memberships: vec![(
            membership.to_string(),
            Some("owner".to_string()),
            true,
            false,
            true,
        )],
        roles: vec![(Some(org.to_string()), "owner".to_string())],
        brand_grants: 0,
        operators: 1,
    }
}

/// The user's membership in their own WorkOS organization is active with
/// another role, and the event stored for it is older than the request. The
/// request sets the role to `owner` in WorkOS and provisions.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_own_membership_with_another_role_is_made_owner(admin: PgPool) {
    const SUB: &str = "user_lowered";
    let h = harness(&admin).await;
    h.fake.user(SUB, "lowered@acme.test");
    let (org, membership) = own_workos_organization(&h, SUB, "viewer");
    deliver(
        &h,
        &membership_event_of(
            "evt_lowered",
            "updated",
            &membership,
            SUB,
            &org,
            "viewer",
            "active",
            -3600,
        ),
    )
    .await;
    assert_eq!(
        webhook_outcome(&admin, "evt_lowered").await,
        "membership_recorded_unmapped"
    );

    let reply = provision(&h, SUB).await;
    reply.expect(StatusCode::CREATED, "");
    assert_eq!(reply.body["role"], "owner");
    assert_eq!(reply.body["workos_organization_id"], org.as_str());
    {
        let world = h.fake.world();
        assert!(world.calls.contains(&format!(
            "PUT /user_management/organization_memberships/{membership}"
        )));
        assert_eq!(world.memberships[0].role, "owner");
        assert_eq!(world.orgs.len(), 1);
    }
    assert_eq!(
        stored_access(&admin, SUB).await,
        owner_access(&org, &membership)
    );
    assert_eq!(written(&admin).await, [1; 6]);
}

/// The recovery after `provisioning.superseded` for a role change. A role
/// event that is newer than the state the request read stops the request with
/// 503. The request has set the role back to `owner` in WorkOS by then. A
/// later request succeeds in both ways it can: when its own state is newer
/// than the stored event, and when the WorkOS event for the corrected role
/// has arrived.
///
/// The stored event is an hour ahead of the clock, so the two refused
/// requests are refused however slow the machine is.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_superseded_request_recovers_with_a_later_request(admin: PgPool) {
    let h = harness(&admin).await;
    for recovery in ["later", "event"] {
        // Unique in this process: the log buffer is shared by every test.
        let sub = format!("user_recover_{recovery}_{}", Uuid::new_v4().simple());
        h.fake.user(&sub, &format!("recover-{recovery}@acme.test"));
        let (org, membership) = own_workos_organization(&h, &sub, "viewer");
        let event = |id: &str, role: &str, offset_secs: i64| {
            membership_event_of(
                id,
                "updated",
                &membership,
                &sub,
                &org,
                role,
                "active",
                offset_secs,
            )
        };
        deliver(
            &h,
            &event(&format!("evt_recover_{recovery}"), "viewer", 3600),
        )
        .await;

        let before = written(&admin).await;
        // A retry at once reads the same state time, give or take a moment.
        for _ in 0..2 {
            provision(&h, &sub)
                .await
                .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
        }
        assert_eq!(written(&admin).await, before);
        assert_eq!(logged(&["provisioning.superseded", &sub]).len(), 2);
        // The refused request did set the role in WorkOS.
        let role_in_workos = |h: &Harness| {
            let world = h.fake.world();
            let m = world.memberships.iter().find(|m| m.id == membership);
            m.unwrap().role.clone()
        };
        assert_eq!(role_in_workos(&h), "owner");

        if recovery == "later" {
            // Two hours pass: the stored event is two hours older for every
            // request from now on, and so an hour behind the clock.
            sqlx::query(
                "UPDATE workos_memberships SET last_event_at = last_event_at - interval '2 hours' \
                 WHERE workos_user_id = $1",
            )
            .bind(&sub)
            .execute(&admin)
            .await
            .unwrap();
        } else {
            // WorkOS reports the role the refused request set, in an event
            // newer than the stored one.
            deliver(&h, &event("evt_recover_owner", "owner", 3700)).await;
        }
        let reply = provision(&h, &sub).await;
        reply.expect(StatusCode::CREATED, "");
        assert_eq!(reply.body["role"], "owner", "{recovery}");
        assert_eq!(
            stored_access(&admin, &sub).await,
            owner_access(&org, &membership),
            "{recovery}"
        );
    }
    assert_eq!(written(&admin).await, [2; 6]);
}

/// A membership event created at exactly `created_at`.
#[allow(clippy::too_many_arguments)]
fn membership_event_at(
    id: &str,
    kind: &str,
    membership: &str,
    user: &str,
    org: &str,
    role: &str,
    status: &str,
    created_at: chrono::DateTime<chrono::Utc>,
) -> Value {
    json!({
        "id": id,
        "event": format!("organization_membership.{kind}"),
        "created_at": created_at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        "data": {
            "id": membership, "user_id": user, "organization_id": org,
            "role": { "slug": role }, "status": status,
        },
    })
}

/// The time T stored for the one membership of `sub`.
async fn stored_state_time(admin: &PgPool, sub: &str) -> chrono::DateTime<chrono::Utc> {
    sqlx::query_scalar("SELECT last_event_at FROM workos_memberships WHERE workos_user_id = $1")
        .bind(sub)
        .fetch_one(admin)
        .await
        .unwrap()
}

/// The safety margin, through the real routes. The state a request reads is
/// stored with the time T: `SEEN_AT_SAFETY_MARGIN_SECS` before the API clock
/// at the read. So:
///
/// - an event created after T counts as newer and is applied, also when it
///   was created before the read. This keeps a real suspension or role change
///   when the API clock is ahead of the WorkOS clock by less than the margin.
///   It also lets a stale event of that age win until WorkOS sends the later
///   one, and on a join that can be a higher role than WorkOS shows now;
/// - an event created before T is older than the state and changes nothing.
///
/// The cases after a request take T from the stored row and place their
/// events one second after and one second before it, so they do not depend on
/// the speed of the machine.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_event_inside_the_safety_margin_counts_as_newer_than_the_state(admin: PgPool) {
    let margin = chrono::Duration::seconds(SEEN_AT_SAFETY_MARGIN_SECS);
    let second = chrono::Duration::seconds(1);
    let org_id = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;

    // The owner of a new workspace is suspended in WorkOS.
    h.fake.user("user_ahead", "ahead@acme.test");
    let (org, membership) = next_workos_ids(&h);
    let before = chrono::Utc::now();
    provision(&h, "user_ahead")
        .await
        .expect(StatusCode::CREATED, "");
    let after = chrono::Utc::now();
    // T is the margin before a clock reading taken during the request.
    // Postgres keeps microseconds, so allow for the cut.
    let t = stored_state_time(&admin, "user_ahead").await;
    assert!(
        before - margin - second < t && t <= after - margin,
        "T {t} is not {margin} before the request ({before} to {after})"
    );
    let suspension = |id: &str, created_at| {
        membership_event_at(
            id,
            "updated",
            &membership,
            "user_ahead",
            &org,
            "owner",
            "inactive",
            created_at,
        )
    };
    deliver(&h, &suspension("evt_ahead_old", t - second)).await;
    assert_eq!(
        stored_access(&admin, "user_ahead").await,
        owner_access(&org, &membership),
        "a suspension older than T is older than the state"
    );
    // After T and before the read: inside the margin.
    deliver(&h, &suspension("evt_ahead", t + second)).await;
    assert_eq!(
        webhook_outcome(&admin, "evt_ahead").await,
        "membership_removed"
    );
    assert_eq!(
        stored_access(&admin, "user_ahead").await,
        StoredAccess {
            memberships: vec![(membership, Some("owner".to_string()), false, false, true)],
            roles: vec![],
            brand_grants: 0,
            operators: 1,
        },
        "a suspension inside the margin is applied"
    );

    // An invited member, and a role event for their membership. After the
    // join: the event inside the margin changes the role.
    h.fake
        .user("user_join_then_event", "join-then-event@acme.test");
    let (_, joined) = next_workos_ids(&h);
    h.fake
        .membership("user_join_then_event", "org_invite", "active", "admin");
    provision(&h, "user_join_then_event")
        .await
        .expect(StatusCode::OK, "");
    let t = stored_state_time(&admin, "user_join_then_event").await;
    let role_event = |id: &str, created_at| {
        membership_event_at(
            id,
            "updated",
            &joined,
            "user_join_then_event",
            "org_invite",
            "viewer",
            "active",
            created_at,
        )
    };
    deliver(&h, &role_event("evt_join_outside", t - second)).await;
    assert_eq!(
        role_in(&admin, "user_join_then_event", org_id)
            .await
            .as_deref(),
        Some("admin")
    );
    deliver(&h, &role_event("evt_join_inside", t + second)).await;
    assert_eq!(
        role_in(&admin, "user_join_then_event", org_id)
            .await
            .as_deref(),
        Some("viewer")
    );

    // Before the join. The user was made `admin` and then lowered to
    // `viewer`; the `admin` event has arrived and the `viewer` event has not.
    // WorkOS lists `viewer`. When the `admin` event was created inside the
    // margin, it wins: the user joins with the HIGHER role, until the later
    // event arrives. When it is older than the margin, the role is `viewer`.
    //
    // The first case needs the request to read WorkOS less than the margin
    // after the event was created, which no test can force: the route reads
    // the clock itself. The event is created one second in the past, so the
    // request has 29 seconds, more than the 20 seconds every lock test of this
    // file allows. A slower run fails at the explicit check below, not at a
    // wrong role.
    h.fake
        .user("user_event_inside_then_join", "inside@acme.test");
    let (_, membership) = next_workos_ids(&h);
    h.fake.membership(
        "user_event_inside_then_join",
        "org_invite",
        "active",
        "viewer",
    );
    let created_at = chrono::Utc::now() - second;
    deliver(
        &h,
        &membership_event_at(
            "evt_inside_then_join",
            "updated",
            &membership,
            "user_event_inside_then_join",
            "org_invite",
            "admin",
            "active",
            created_at,
        ),
    )
    .await;
    let reply = provision(&h, "user_event_inside_then_join").await;
    assert!(
        chrono::Utc::now() - created_at < margin,
        "this run was too slow to place the event inside the margin"
    );
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["role"], "admin");

    h.fake
        .user("user_event_outside_then_join", "outside@acme.test");
    let (_, membership) = next_workos_ids(&h);
    h.fake.membership(
        "user_event_outside_then_join",
        "org_invite",
        "active",
        "viewer",
    );
    deliver(
        &h,
        &membership_event_at(
            "evt_outside_then_join",
            "updated",
            &membership,
            "user_event_outside_then_join",
            "org_invite",
            "admin",
            "active",
            chrono::Utc::now() - margin - second,
        ),
    )
    .await;
    let reply = provision(&h, "user_event_outside_then_join").await;
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["role"], "viewer");
}

/// A deletion is final for its membership id, whatever its time. It does not
/// lock the user out when WorkOS gives the new membership another id: the
/// request creates that membership and provisions with it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deleted_owner_membership_does_not_block_a_new_membership_id(admin: PgPool) {
    const SUB: &str = "user_readded";
    let h = harness(&admin).await;
    h.fake.user(SUB, "readded@acme.test");
    // The organization of an earlier attempt. Its memberships were deleted in
    // WorkOS, one with an event time in the past and one in the future.
    let (org, new_membership) = next_workos_ids(&h);
    h.fake.world().orgs.push(FakeOrg {
        id: org.clone(),
        external_id: Some(format!("anseo-selfserve:{SUB}")),
    });
    for (old_membership, offset_secs) in [("om_deleted_past", -3600), ("om_deleted_future", 3600)] {
        deliver(
            &h,
            &membership_event_of(
                &format!("evt_{old_membership}"),
                "deleted",
                old_membership,
                SUB,
                &org,
                "owner",
                "active",
                offset_secs,
            ),
        )
        .await;
    }

    let reply = provision(&h, SUB).await;
    reply.expect(StatusCode::CREATED, "");
    assert_eq!(reply.body["role"], "owner");
    assert_eq!(h.fake.world().memberships[0].id, new_membership);
    let deleted = |id: &str| (id.to_string(), Some("owner".to_string()), false, true, true);
    assert_eq!(
        stored_access(&admin, SUB).await,
        StoredAccess {
            memberships: vec![
                (new_membership, Some("owner".to_string()), true, false, true),
                deleted("om_deleted_future"),
                deleted("om_deleted_past"),
            ],
            roles: vec![(Some(org), "owner".to_string())],
            brand_grants: 0,
            operators: 1,
        }
    );
    assert_eq!(written(&admin).await, [1; 6]);
}

// ── Audit round 5: a user gone in WorkOS, checked answers, kept organizations ─

/// Start a provisioning request for `sub` and delete the user in WorkOS only
/// (no `user.deleted` event reaches the API) just before the request creates
/// the owner membership. Returns the provisioning reply.
async fn forget_user_before_the_membership_is_created(h: &Harness, sub: &str) -> Reply {
    let (held, request) = hold_provisioning_at(h, sub, CREATE_MEMBERSHIP).await;
    h.fake.world().users.retain(|u| u.id != sub);
    held.release();
    unblocked(request, "provisioning").await
}

/// The user is deleted in WorkOS during the request, and the `user.deleted`
/// event arrives only after the answer. There is no tombstone yet, so the
/// request asks WorkOS for the user again when the owner membership cannot be
/// created. WorkOS answers that there is no such user: the request deletes
/// the organization it created and answers 401, as for any caller WorkOS does
/// not know. The next request gets the same 401, and 403 once the event has
/// arrived.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_user_gone_in_workos_before_the_deletion_event_leaves_no_workos_organization(
    admin: PgPool,
) {
    let h = harness(&admin).await;
    // Unique in this process: the log buffer is shared by every test.
    let sub = format!("user_gone_first_{}", Uuid::new_v4().simple());
    let read_user = format!("GET /user_management/users/{sub}");
    h.fake.user(&sub, "gone-first@acme.test");

    forget_user_before_the_membership_is_created(&h, &sub)
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_deleted_users").await, 0);
    {
        let world = h.fake.world();
        let positions = |call: &str| -> Vec<usize> {
            let calls = world.calls.iter().enumerate();
            calls.filter(|(_, c)| *c == call).map(|(i, _)| i).collect()
        };
        let created = positions("POST /organizations");
        let refused = positions(CREATE_MEMBERSHIP);
        let read = positions(&read_user);
        let deleted = positions("DELETE /organizations/org_wos_0");
        assert_eq!(
            (created.len(), refused.len(), read.len(), deleted.len()),
            (1, 1, 2, 1),
            "{:?}",
            world.calls
        );
        // The user is read again after the membership was refused, and the
        // organization is deleted only after that answer.
        assert!(created[0] < refused[0] && refused[0] < read[1] && read[1] < deleted[0]);
        assert!(world.orgs.is_empty(), "no WorkOS organization is left");
    }
    // Deleted, so no warning has to name it.
    assert_eq!(logged(&[LEFT, &sub]), Vec::<String>::new());
    assert_eq!(logged(&[CLEANUP_FAILED, &sub]), Vec::<String>::new());

    // The next request, still before the event: the same answer.
    provision(&h, &sub)
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    // The event arrives: 403 from now on, and nothing was created meanwhile.
    deliver(&h, &user_deleted("evt_gone_first", &sub)).await;
    provision(&h, &sub)
        .await
        .expect(StatusCode::FORBIDDEN, "account_deactivated");
    assert!(h.fake.world().orgs.is_empty());
    assert_eq!(written(&admin).await, [0; 6]);

    // The deletion in WorkOS fails: the same answer, and one warning names
    // the organization that is left.
    let sub = format!("user_gone_kept_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "gone-kept@acme.test");
    h.fake.world().fail_organization_deletes = true;
    forget_user_before_the_membership_is_created(&h, &sub)
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    h.fake.world().fail_organization_deletes = false;
    let left = h.fake.world().orgs[0].id.clone();
    let warnings = logged(&[CLEANUP_FAILED, &sub]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(warnings[0].contains(&left), "{}", warnings[0]);
    assert_eq!(logged(&[LEFT, &sub]), Vec::<String>::new());

    // The organization was created by this request, but the answer to the
    // creation was lost, so the request only found it. A found organization
    // is never deleted: one warning names it instead.
    let sub = format!("user_gone_found_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "gone-found@acme.test");
    h.fake.world().lose_organization_create_answers = true;
    let calls_before = h.fake.world().calls.len();
    forget_user_before_the_membership_is_created(&h, &sub)
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    h.fake.world().lose_organization_create_answers = false;
    let found = {
        let world = h.fake.world();
        assert!(!world.calls[calls_before..]
            .iter()
            .any(|call| call.starts_with("DELETE ")));
        let external_id = format!("anseo-selfserve:{sub}");
        let found = world
            .orgs
            .iter()
            .find(|o| o.external_id.as_deref() == Some(external_id.as_str()));
        found.expect("the organization is kept").id.clone()
    };
    let warnings = logged(&[LEFT, &sub]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(warnings[0].contains(&found), "{}", warnings[0]);
    assert!(
        warnings[0].contains("created_by_request=false")
            && warnings[0].contains("not_created_by_request"),
        "{}",
        warnings[0]
    );
    assert_eq!(written(&admin).await, [0; 6]);
    assert_eq!(count(&admin, "workos_deleted_users").await, 1);
}

/// A request that created its WorkOS organization and ends without a
/// workspace keeps the organization when nothing says that the user is gone,
/// and names it in exactly one warning with the user id and the organization
/// id. A later request of the user finds the organization and binds it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_organization_kept_after_a_failed_request_is_named_in_one_warning(admin: PgPool) {
    let h = harness(&admin).await;
    let kept_warning = |sub: &str, org: &str| {
        let warnings = logged(&[LEFT, sub]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
        assert!(warnings[0].contains(org), "{}", warnings[0]);
        assert!(
            warnings[0].contains("created_by_request=true")
                && warnings[0].contains("request_failed"),
            "{}",
            warnings[0]
        );
        // Neither a token nor an email address is in it.
        assert!(!warnings[0].contains("@") && !warnings[0].contains("Bearer"));
    };

    // The user still exists and the membership fails for another reason.
    // Unique in this process: the log buffer is shared by every test.
    let sub = format!("user_kept_retry_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "kept-retry@acme.test");
    let (org, _) = next_workos_ids(&h);
    h.fake.world().fail_membership_creates = 1;
    let calls_before = h.fake.world().calls.len();
    provision(&h, &sub)
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert_eq!(written(&admin).await, [0; 6]);
    {
        let world = h.fake.world();
        assert_eq!(world.orgs.len(), 1);
        assert_eq!(world.orgs[0].id, org);
        let calls = &world.calls[calls_before..];
        assert!(!calls.iter().any(|call| call.starts_with("DELETE ")));
        // WorkOS was asked for the user again before the organization was kept.
        let read_user = format!("GET /user_management/users/{sub}");
        assert_eq!(calls.iter().filter(|call| **call == read_user).count(), 2);
    }
    kept_warning(&sub, &org);

    // A second failure of the same user finds the organization. It did not
    // create it, so it adds no warning.
    h.fake.world().fail_membership_creates = 1;
    provision(&h, &sub)
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    kept_warning(&sub, &org);

    // The retry finds the organization and binds the workspace to it.
    let reply = provision(&h, &sub).await;
    reply.expect(StatusCode::CREATED, "");
    assert_eq!(reply.body["workos_organization_id"], org.as_str());
    assert_eq!(h.fake.world().orgs.len(), 1);
    assert_eq!(written(&admin).await, [1; 6]);
    kept_warning(&sub, &org);

    // The user is gone in WorkOS, but WorkOS cannot be asked: the read of the
    // user fails. An outage is not "gone", so the organization is kept.
    let sub = format!("user_kept_outage_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "kept-outage@acme.test");
    let (org, _) = next_workos_ids(&h);
    let (held, request) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    {
        let mut world = h.fake.world();
        world.users.retain(|u| u.id != sub);
        world.fail_user_reads = true;
    }
    held.release();
    unblocked(request, "provisioning")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    {
        let mut world = h.fake.world();
        world.fail_user_reads = false;
        assert!(world.orgs.iter().any(|o| o.id == org));
        assert!(!world.calls.iter().any(|call| call.starts_with("DELETE ")));
    }
    kept_warning(&sub, &org);

    // The answer to the creation of the organization is lost and the request
    // then fails. The request cannot know that it created the organization,
    // and says so in its one warning.
    let sub = format!("user_kept_unconfirmed_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "kept-unconfirmed@acme.test");
    let (org, _) = next_workos_ids(&h);
    {
        let mut world = h.fake.world();
        world.lose_organization_create_answers = true;
        world.fail_membership_creates = 1;
    }
    provision(&h, &sub)
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    {
        let mut world = h.fake.world();
        world.lose_organization_create_answers = false;
        assert!(world.orgs.iter().any(|o| o.id == org));
        assert!(!world.calls.iter().any(|call| call.starts_with("DELETE ")));
    }
    let warnings = logged(&[LEFT, &sub]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("WARN"), "{}", warnings[0]);
    assert!(warnings[0].contains(&org), "{}", warnings[0]);
    assert!(
        warnings[0].contains("created_by_request=false")
            && warnings[0].contains("creation_unconfirmed"),
        "{}",
        warnings[0]
    );

    // The locked write is superseded by a newer membership event: the
    // organization and its owner membership stay for the retry.
    let sub = format!("user_kept_superseded_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "kept-superseded@acme.test");
    let (org, membership) = next_workos_ids(&h);
    deliver(
        &h,
        &membership_event_of(
            "evt_kept_superseded",
            "updated",
            &membership,
            &sub,
            &org,
            "viewer",
            "active",
            3600,
        ),
    )
    .await;
    provision(&h, &sub)
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    assert!(h.fake.world().orgs.iter().any(|o| o.id == org));
    kept_warning(&sub, &org);
    assert_eq!(written(&admin).await, [1; 6]);
}

/// The answer WorkOS gives to the role change counts only when it shows an
/// active owner membership of this user in this organization. A 200 alone
/// proves nothing: otherwise the memberships are listed once, and when they
/// show no active owner either, the request answers 503 and writes nothing.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_role_change_counts_only_when_workos_shows_the_owner_role(admin: PgPool) {
    const LIST: &str = "GET /user_management/organization_memberships";
    let h = harness(&admin).await;
    let listed_since = |h: &Harness, from: usize| {
        let world = h.fake.world();
        world.calls[from..].iter().filter(|c| *c == LIST).count()
    };

    // WorkOS answers 200 and keeps the role (first), or answers 500 (second).
    for (name, change) in [
        ("ignored", RoleChange::Ignored),
        ("failed", RoleChange::Fails),
    ] {
        let sub = format!("user_role_{name}");
        h.fake.user(&sub, &format!("role-{name}@acme.test"));
        let (org, membership) = own_workos_organization(&h, &sub, "viewer");
        let put = format!("PUT /user_management/organization_memberships/{membership}");
        h.fake.world().role_changes = change;
        let before = written(&admin).await;
        let calls_before = h.fake.world().calls.len();
        provision(&h, &sub)
            .await
            .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
        assert_eq!(written(&admin).await, before, "{name}");
        assert_eq!(
            stored_access(&admin, &sub).await,
            StoredAccess {
                memberships: vec![],
                roles: vec![],
                brand_grants: 0,
                operators: 0,
            },
            "{name}: nothing is stored as read from WorkOS"
        );
        // Listed at the start of the request, and once more after the change.
        assert_eq!(listed_since(&h, calls_before), 2, "{name}");
        {
            let world = h.fake.world();
            assert!(world.calls[calls_before..].contains(&put), "{name}");
            let m = world.memberships.iter().find(|m| m.id == membership);
            assert_eq!(m.unwrap().role, "viewer", "{name}");
        }

        // A later request that finds the role really `owner` succeeds, and
        // does not ask for the change again.
        h.fake.world().role_changes = RoleChange::Applied;
        for m in h.fake.world().memberships.iter_mut() {
            if m.id == membership {
                m.role = "owner".into();
            }
        }
        let calls_before = h.fake.world().calls.len();
        let reply = provision(&h, &sub).await;
        reply.expect(StatusCode::CREATED, "");
        assert_eq!(reply.body["role"], "owner", "{name}");
        assert!(!h.fake.world().calls[calls_before..].contains(&put));
        assert_eq!(
            stored_access(&admin, &sub).await,
            owner_access(&org, &membership),
            "{name}"
        );
    }

    // WorkOS changes the role, but its answer is not about an active owner
    // membership of this user in this organization. The answer is not used:
    // the one listing after it shows the owner membership.
    for (name, change) in [
        ("org", RoleChange::AnsweredForOtherOrganization),
        ("user", RoleChange::AnsweredForOtherUser),
        ("inactive", RoleChange::AnsweredInactive),
    ] {
        let sub = format!("user_role_answer_{name}");
        h.fake.user(&sub, &format!("role-answer-{name}@acme.test"));
        let (org, membership) = own_workos_organization(&h, &sub, "viewer");
        h.fake.world().role_changes = change;
        let calls_before = h.fake.world().calls.len();
        let reply = provision(&h, &sub).await;
        reply.expect(StatusCode::CREATED, "");
        assert_eq!(reply.body["workos_organization_id"], org.as_str());
        assert_eq!(listed_since(&h, calls_before), 2, "{name}");
        assert_eq!(
            stored_access(&admin, &sub).await,
            owner_access(&org, &membership),
            "{name}"
        );
    }
    assert_eq!(written(&admin).await, [5; 6]);
}

/// Every answer of WorkOS is used only when it is about what was asked for.
/// A user with another id, a membership of another user, an invitation for
/// another email and an organization with another external id are failures:
/// 503, and nothing is written.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_workos_answer_about_something_else_is_a_failure(admin: PgPool) {
    inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;
    for (name, wrong) in [
        ("user", Wrong::UserId),
        ("membership", Wrong::MembershipUser),
        ("invitation", Wrong::InvitationEmail),
        ("found", Wrong::FoundExternalId),
    ] {
        let sub = format!("user_wrong_{name}");
        let email = format!("wrong-{name}@acme.test");
        h.fake.user(&sub, &email);
        match wrong {
            // Without the fault this membership would let the user join.
            Wrong::MembershipUser => h.fake.membership(&sub, "org_invite", "active", "admin"),
            // Without the fault this invitation would answer 409.
            Wrong::InvitationEmail => h.fake.invitation(&email, "pending", "org_invite", None),
            // Without the fault this organization would be used.
            Wrong::FoundExternalId => h.fake.world().orgs.push(FakeOrg {
                id: format!("org_wrong_{name}"),
                external_id: Some(format!("anseo-selfserve:{sub}")),
            }),
            Wrong::UserId | Wrong::CreatedExternalId => {}
        }
        h.fake.world().wrong = Some(wrong);
        let orgs_before = h.fake.world().orgs.len();
        provision(&h, &sub)
            .await
            .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
        h.fake.world().wrong = None;
        assert_eq!(written(&admin).await, [1, 0, 0, 0, 0, 0], "{name}");
        assert_eq!(count(&admin, "workos_memberships").await, 0, "{name}");
        assert_eq!(h.fake.world().orgs.len(), orgs_before, "{name}");
    }

    // The answer to the creation of the organization names another external
    // id: it does not count as "created by this request". The organization is
    // then looked up by its external id, and that answer is used.
    h.fake.user("user_wrong_created", "wrong-created@acme.test");
    h.fake.world().wrong = Some(Wrong::CreatedExternalId);
    let orgs_before = h.fake.world().orgs.len();
    let calls_before = h.fake.world().calls.len();
    let reply = provision(&h, "user_wrong_created").await;
    h.fake.world().wrong = None;
    reply.expect(StatusCode::CREATED, "");
    // No other test gets such an answer to a creation.
    let failures = logged(&[
        WORKOS_FAILED,
        "operation=\"create_organization\"",
        "the answer is not about what was asked for",
    ]);
    assert_eq!(failures.len(), 1, "{failures:?}");
    let world = h.fake.world();
    assert_eq!(world.orgs.len(), orgs_before + 1);
    let lookups = world.calls[calls_before..]
        .iter()
        .filter(|call| call.starts_with("GET /organizations/external_id/"))
        .count();
    assert_eq!(lookups, 2, "before the creation and after its answer");
    assert_eq!(
        reply.body["workos_organization_id"],
        world.orgs.last().unwrap().id.as_str()
    );
}

// ── Audit round 6: every way a request can leave a WorkOS organization ───────

const DISCARDED: &str = "provisioning.workos_organization_discarded";

/// Wait until a captured log line contains every one of `needles`, and
/// return all such lines.
async fn wait_for_log(needles: &[&str]) -> Vec<String> {
    tokio::time::timeout(BLOCKED_FOR, async {
        loop {
            let lines = logged(needles);
            if !lines.is_empty() {
                return lines;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("nothing was logged with {needles:?}"))
}

/// The one warning that names a WorkOS organization left for `sub`, checked
/// for its level, its reason and its flag, and for what must not be in it.
fn left_warning(sub: &str, reason: &str, created_by_request: bool) -> String {
    let warnings = logged(&[LEFT, sub]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = warnings[0].clone();
    assert!(warning.contains("WARN"), "{warning}");
    assert!(
        warning.contains(&format!("reason=\"{reason}\"")),
        "{warning}"
    );
    assert!(
        warning.contains(&format!("created_by_request={created_by_request}")),
        "{warning}"
    );
    // Neither a token nor an email address is in it.
    assert!(!warning.contains('@') && !warning.contains("Bearer"));
    warning
}

fn no_organization_was_deleted(h: &Harness) {
    let world = h.fake.world();
    let deletes: Vec<&String> = world
        .calls
        .iter()
        .filter(|call| call.starts_with("DELETE "))
        .collect();
    assert!(deletes.is_empty(), "{deletes:?}");
}

/// The creation of the organization gives no usable answer, and the lookup
/// that follows fails or finds nothing. The request does not know whether an
/// organization exists, and has no id for it. It answers 503 and says so in
/// exactly one warning, with the user id and the external id an operator can
/// look the organization up by.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_creation_without_an_answer_is_named_when_the_organization_cannot_be_read(admin: PgPool) {
    let h = harness(&admin).await;
    for (case, lookup_status) in [("fails", 500), ("finds nothing", 404)] {
        // Unique in this process: the log buffer is shared by every test.
        let sub = format!("user_unanswered_{}", Uuid::new_v4().simple());
        h.fake.user(&sub, "unanswered@acme.test");
        let (org, _) = next_workos_ids(&h);
        {
            let mut world = h.fake.world();
            world.lose_organization_create_answers = true;
            world.lookups_of_existing_organizations = Some(lookup_status);
        }
        provision(&h, &sub)
            .await
            .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
        {
            let mut world = h.fake.world();
            world.lose_organization_create_answers = false;
            world.lookups_of_existing_organizations = None;
            // The organization does exist in WorkOS.
            assert!(world.orgs.iter().any(|o| o.id == org), "{case}");
        }
        let warning = left_warning(&sub, "creation_unanswered", false);
        assert!(
            warning.contains(&format!("external_id=anseo-selfserve:{sub}")),
            "{case}: {warning}"
        );
        // The request never learned the id of the organization.
        assert!(!warning.contains(&org), "{case}: {warning}");
        no_organization_was_deleted(&h);

        // A later request finds the organization and binds the workspace to
        // it. It adds no warning.
        let reply = provision(&h, &sub).await;
        reply.expect(StatusCode::CREATED, "");
        assert_eq!(reply.body["workos_organization_id"], org.as_str());
        left_warning(&sub, "creation_unanswered", false);
    }
    assert_eq!(count(&admin, "workspace_provisioning_events").await, 2);
}

/// A request can end with an answer and still leave its WorkOS organization
/// without a workspace: while it was creating the organization, another
/// request of the same user joined them to an organization that invited
/// them. The locked write then finds the user a member already and answers
/// 200 with that workspace. No later request will bind the user's own
/// organization, so the request names it in one warning.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_request_that_ends_in_another_workspace_names_its_unbound_organization(admin: PgPool) {
    let inviting = inviting_org(&admin, "org_invite").await;
    let h = harness(&admin).await;

    // The request created the organization itself.
    let sub = format!("user_elsewhere_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "elsewhere@acme.test");
    let (own, _) = next_workos_ids(&h);
    let (held, creating) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    h.fake.membership(&sub, "org_invite", "active", "viewer");
    let joined = provision(&h, &sub).await;
    joined.expect(StatusCode::OK, "");
    assert_eq!(joined.body["org_id"], inviting.to_string());
    held.release();
    let reply = unblocked(creating, "the creating request").await;
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["org_id"], inviting.to_string());
    assert_eq!(reply.body["role"], "viewer");
    let warning = left_warning(&sub, "workspace_elsewhere", true);
    assert!(warning.contains(&own), "{warning}");
    assert!(h.fake.world().orgs.iter().any(|o| o.id == own));
    no_organization_was_deleted(&h);
    // A replay does not look at the organization and adds no warning.
    provision(&h, &sub).await.expect(StatusCode::OK, "");
    left_warning(&sub, "workspace_elsewhere", true);

    // The request found the organization that an earlier, failed request of
    // the user had created. That request named it once; this one names it
    // again, because the user now has a workspace elsewhere.
    let sub = format!("user_elsewhere_found_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "elsewhere-found@acme.test");
    let (own, _) = next_workos_ids(&h);
    h.fake.world().fail_membership_creates = 1;
    provision(&h, &sub)
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    left_warning(&sub, "request_failed", true);
    let (held, creating) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    h.fake.membership(&sub, "org_invite", "active", "viewer");
    provision(&h, &sub).await.expect(StatusCode::OK, "");
    held.release();
    let reply = unblocked(creating, "the creating request").await;
    reply.expect(StatusCode::OK, "");
    assert_eq!(reply.body["org_id"], inviting.to_string());
    let warnings = logged(&[LEFT, &sub]);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings[1].contains("reason=\"workspace_elsewhere\"")
            && warnings[1].contains("created_by_request=false")
            && warnings[1].contains(&own),
        "{}",
        warnings[1]
    );
    no_organization_was_deleted(&h);
    // No workspace was created for either user.
    assert_eq!(count(&admin, "workspace_provisioning_events").await, 0);
}

/// An organization with a workspace bound to it is never deleted and never
/// named in a warning, whatever happens to the request that created it.
/// Request A creates the organization and is held before it creates the owner
/// membership. Request B of the same user finds the organization and commits
/// a workspace bound to it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_workspace_bound_by_a_concurrent_request_is_never_deleted_or_named(admin: PgPool) {
    let h = harness(&admin).await;
    let untouched = |sub: &str, org: &str| {
        no_organization_was_deleted(&h);
        assert!(h.fake.world().orgs.iter().any(|o| o.id == org));
        for event in [LEFT, CLEANUP_FAILED, DISCARDED] {
            assert_eq!(logged(&[event, sub]), Vec::<String>::new());
        }
    };

    // WorkOS then says that the user does not exist. Without the bound
    // workspace, request A would delete the organization it created.
    let sub = format!("user_bound_gone_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "bound-gone@acme.test");
    let (org, _) = next_workos_ids(&h);
    let (held, first) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    let second = provision(&h, &sub).await;
    second.expect(StatusCode::CREATED, "");
    assert_eq!(second.body["workos_organization_id"], org.as_str());
    {
        let mut world = h.fake.world();
        world.users.retain(|u| u.id != sub);
        // The fake keeps the membership, so that its id is not given again,
        // but it no longer gives access.
        for m in world.memberships.iter_mut().filter(|m| m.user == sub) {
            m.status = "inactive".into();
        }
    }
    held.release();
    unblocked(first, "the first request")
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    untouched(&sub, &org);

    // WorkOS then fails altogether, so request A is refused with 503 after
    // it created the organization. Without the bound workspace, it would
    // name the organization in a warning.
    let sub = format!("user_bound_refused_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "bound-refused@acme.test");
    let (org, _) = next_workos_ids(&h);
    let (held, first) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    let second = provision(&h, &sub).await;
    second.expect(StatusCode::CREATED, "");
    assert_eq!(second.body["workos_organization_id"], org.as_str());
    h.fake.world().workos_down = true;
    held.release();
    unblocked(first, "the first request")
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    h.fake.world().workos_down = false;
    untouched(&sub, &org);
    assert_eq!(count(&admin, "workspace_provisioning_events").await, 2);
}

/// Hold a provisioning request for `sub` at the second time it reads the
/// user from WorkOS: the read that follows a membership WorkOS did not give.
/// `before_the_membership` runs while the request is held before it creates
/// the owner membership.
async fn hold_at_the_second_user_read(
    h: &Harness,
    sub: &str,
    before_the_membership: impl FnOnce(&mut World),
) -> (Held, tokio::task::JoinHandle<Reply>) {
    let (at_membership, request) = hold_provisioning_at(h, sub, CREATE_MEMBERSHIP).await;
    before_the_membership(&mut h.fake.world());
    // The first read of the user is over, so the next one is the second.
    let mut at_user = h.gate.hold(&format!("GET /user_management/users/{sub}"));
    at_membership.release();
    at_user.arrived().await;
    (at_user, request)
}

/// When the database cannot say whether a workspace is bound to the
/// organization, the organization is kept and one warning says so, also when
/// the request would otherwise delete it.
///
/// How the lookup is made to fail: the test holds the request at its last
/// WorkOS call before that lookup and renames the column the lookup reads,
/// in the test's own database. No product code knows of it. The column gets
/// its name back before the test reads the database again.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unreadable_binding_keeps_the_organization_and_says_so(admin: PgPool) {
    let h = harness(&admin).await;
    let break_lookup = "ALTER TABLE organizations RENAME COLUMN workos_org_id TO moved_away";
    let mend_lookup = "ALTER TABLE organizations RENAME COLUMN moved_away TO workos_org_id";

    // The caller is gone in WorkOS: without the failure, the organization
    // this request created would be deleted.
    let sub = format!("user_binding_gone_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "binding-gone@acme.test");
    let (org, _) = next_workos_ids(&h);
    let (held, request) = hold_at_the_second_user_read(&h, &sub, |world| {
        world.users.retain(|u| u.id != sub);
    })
    .await;
    admin.execute(break_lookup).await.unwrap();
    held.release();
    let reply = unblocked(request, "provisioning").await;
    admin.execute(mend_lookup).await.unwrap();
    reply.expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    let warning = left_warning(&sub, "binding_unknown", true);
    assert!(warning.contains(&org), "{warning}");
    no_organization_was_deleted(&h);
    assert!(h.fake.world().orgs.iter().any(|o| o.id == org));
    assert_eq!(logged(&[CLEANUP_FAILED, &sub]), Vec::<String>::new());

    // The caller still exists and the request is refused: the warning gives
    // this reason instead of `request_failed`.
    let sub = format!("user_binding_kept_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "binding-kept@acme.test");
    let (org, _) = next_workos_ids(&h);
    let (held, request) = hold_at_the_second_user_read(&h, &sub, |world| {
        world.fail_membership_creates = 1;
    })
    .await;
    admin.execute(break_lookup).await.unwrap();
    held.release();
    let reply = unblocked(request, "provisioning").await;
    admin.execute(mend_lookup).await.unwrap();
    reply.expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    let warning = left_warning(&sub, "binding_unknown", true);
    assert!(warning.contains(&org), "{warning}");
    no_organization_was_deleted(&h);
    assert_eq!(written(&admin).await, [0; 6]);
}

/// A caller who closes the connection during the request does not cut the
/// request off: it goes on in a task of its own, so the organization it
/// created is still named when the request fails.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_caller_who_disconnects_does_not_cut_off_the_report(admin: PgPool) {
    let h = harness(&admin).await;
    let sub = format!("user_disconnected_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "disconnected@acme.test");
    let (org, _) = next_workos_ids(&h);
    h.fake.world().fail_membership_creates = 1;
    let (held, request) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    // Dropping the request future is what the server does when the caller
    // closes the connection.
    request.abort();
    assert!(matches!(request.await, Err(stopped) if stopped.is_cancelled()));
    held.release();
    wait_for_log(&[LEFT, &sub]).await;
    let warning = left_warning(&sub, "request_failed", true);
    assert!(warning.contains(&org), "{warning}");
    assert_eq!(written(&admin).await, [0; 6]);

    // A dropped request that succeeds still commits its workspace.
    let sub = format!("user_disconnected_done_{}", Uuid::new_v4().simple());
    h.fake.user(&sub, "disconnected-done@acme.test");
    let (held, request) = hold_provisioning_at(&h, &sub, CREATE_MEMBERSHIP).await;
    request.abort();
    assert!(matches!(request.await, Err(stopped) if stopped.is_cancelled()));
    held.release();
    tokio::time::timeout(BLOCKED_FOR, async {
        loop {
            let operators: i64 =
                sqlx::query_scalar("SELECT count(*) FROM operators WHERE workos_user_id = $1")
                    .bind(&sub)
                    .fetch_one(&admin)
                    .await
                    .unwrap();
            if operators == 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the dropped request commits its workspace");
    provision(&h, &sub).await.expect(StatusCode::OK, "");
    assert_eq!(written(&admin).await, [1; 6]);
    assert_eq!(logged(&[LEFT, &sub]), Vec::<String>::new());
}

// ── Audit round 7: what a 404 from WorkOS looks like in the log ──────────────

/// The `provisioning.workos_failed` lines about a 404. They name the call and
/// not the user, and the log is shared by all tests in this process, so the
/// tests below are told apart from the others by the status: no other test
/// gets a 404 for a call that fails on it.
fn not_found_failures(operation: &str) -> Vec<String> {
    logged(&[
        WORKOS_FAILED,
        "status=404",
        &format!("operation=\"{operation}\""),
    ])
}

/// For these five calls "not found" is no normal answer. It is what a wrong
/// path gives, so the log must name the call, as for any other failed call.
/// The answer to the caller is the 503 of any other failure.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_404_that_is_a_failure_is_logged_with_its_operation(admin: PgPool) {
    let h = harness(&admin).await;
    let mut wrong = Vec::new();
    for operation in [
        "list_memberships",
        "list_invitations",
        "create_organization",
        "create_membership",
        "update_membership",
    ] {
        let sub = format!("user_404_{operation}");
        h.fake.user(&sub, &format!("{operation}@acme.test"));
        if operation == "update_membership" {
            own_workos_organization(&h, &sub, "viewer");
        }
        h.fake.world().not_found = Some(operation);
        let reply = provision(&h, &sub).await;
        h.fake.world().not_found = None;
        let lines = not_found_failures(operation);
        if (reply.status, reply.error()) != (StatusCode::SERVICE_UNAVAILABLE, "service_unavailable")
        {
            wrong.push(format!("{operation}: {} {}", reply.status, reply.body));
        }
        if lines.len() != 1 {
            wrong.push(format!("{operation}: {} log lines {lines:?}", lines.len()));
        }
        for line in lines {
            // The call and the status, and nothing about the user.
            assert!(line.contains("ERROR"), "{line}");
            assert!(!line.contains('@') && !line.contains(&sub), "{line}");
        }
        assert_eq!(written(&admin).await, [0; 6], "{operation}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// For these three calls a 404 is an answer, so it is not logged as a failure.
/// A wrong path for one of them therefore shows only in the answers, as
/// `docs/hosted-web-auth.md` tells the person who tries the flow.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_404_that_is_an_answer_is_not_logged_as_a_failure(admin: PgPool) {
    let h = harness(&admin).await;

    // No user is known: 401.
    h.fake.user("user_404_get_user", "get-user@acme.test");
    h.fake.world().not_found = Some("get_user");
    provision(&h, "user_404_get_user")
        .await
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    assert_eq!(written(&admin).await, [0; 6]);

    // No organization is found. The first request of a user is as usual.
    h.fake.user("user_404_get_org", "get-org@acme.test");
    h.fake.world().not_found = Some("get_organization");
    provision(&h, "user_404_get_org")
        .await
        .expect(StatusCode::CREATED, "");
    assert_eq!(written(&admin).await, [1; 6]);
    // A retry after a failed request tries to create the organization again.
    let sub = "user_404_get_org_retry";
    h.fake.user(sub, "get-org-retry@acme.test");
    own_workos_organization(&h, sub, "owner");
    provision(&h, sub)
        .await
        .expect(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable");
    left_warning(sub, "creation_unanswered", false);

    // The organization counts as deleted, and stays.
    let sub = "user_404_delete_org";
    h.fake.user(sub, "delete-org@acme.test");
    h.fake.world().not_found = Some("delete_organization");
    let (org, _) = next_workos_ids(&h);
    let (held, request) = hold_provisioning_at(&h, sub, CREATE_MEMBERSHIP).await;
    h.fake.world().users.retain(|user| user.id != sub);
    held.release();
    request
        .await
        .unwrap()
        .expect(StatusCode::UNAUTHORIZED, "auth_invalid");
    assert_eq!(logged(&[DISCARDED, sub, &org]).len(), 1);
    assert_eq!(logged(&[CLEANUP_FAILED, sub]), Vec::<String>::new());
    assert!(h.fake.world().orgs.iter().any(|o| o.id == org));

    for operation in ["get_user", "get_organization", "delete_organization"] {
        assert_eq!(not_found_failures(operation), Vec::<String>::new());
    }
}
