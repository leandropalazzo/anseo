//! Story 69.2 — custom dashboards over HTTP: CRUD, layout, limits, templates,
//! governed bindings, RBAC and share links.
//!
//! The 401 test runs offline; the `#[sqlx::test]` cases need Postgres.

#[path = "support/org_admin.rs"]
mod org_admin;

use std::sync::Arc;

use anseo_api::{router, AppState};
use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const BRAND: &str = "dashboard-test-brand";

struct FixedCaller(anseo_core::access::CallerContext);

#[async_trait::async_trait]
impl anseo_core::access::CallerResolver for FixedCaller {
    async fn resolve(
        &self,
        _scope: &anseo_core::access::AuthScope,
        _parts: &axum::http::request::Parts,
    ) -> Result<Option<anseo_core::access::CallerContext>, anseo_core::access::ResolveError> {
        Ok(Some(self.0))
    }
}

fn brand_uuid() -> Uuid {
    Uuid::from_u128(anseo_core::project_id_for_name(BRAND).into_ulid().0)
}

async fn new_org(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(format!("dash-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .expect("org")
}

/// Organization, brand (matching the `x-anseo-project` header) and API key.
async fn seed_project(pool: &PgPool, org: Option<Uuid>) {
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: anseo_core::project_id_for_name(BRAND),
            name: BRAND.into(),
            organization_id: org,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("project");
    let key = org_admin::PROJECT_KEY;
    storage
        .api_keys()
        .insert(
            anseo_core::project_id_for_name(BRAND),
            BRAND,
            &anseo_core::api_key::sha256_hex(key),
            &key[6..14],
        )
        .await
        .expect("api key");
}

async fn seed(pool: &PgPool) -> Uuid {
    let org = new_org(pool).await;
    seed_project(pool, Some(org)).await;
    org
}

fn state(pool: &PgPool) -> AppState {
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool.clone())),
        anseo_core::project_id_for_name(BRAND),
        events,
        Arc::new(BRAND.to_string()),
    )
}

fn caller(org_id: Uuid, operator_id: Option<Uuid>) -> Arc<FixedCaller> {
    Arc::new(FixedCaller(anseo_core::access::CallerContext {
        org_id,
        operator_id,
    }))
}

fn app(pool: &PgPool, org: Uuid) -> Router {
    router(state(pool).with_caller_resolver(caller(org, None)))
}

/// A member with a real role, enforced by the storage-backed policy.
async fn member_app(pool: &PgPool, org: Uuid, role: &str, brand_grant: bool) -> Router {
    let operator: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
            .bind(format!("dash-{role}-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("operator");
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) VALUES ($1, $2, $3::org_role)",
    )
    .bind(operator)
    .bind(org)
    .bind(role)
    .execute(pool)
    .await
    .expect("role");
    if brand_grant {
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(operator)
        .bind(brand_uuid())
        .bind(org)
        .execute(pool)
        .await
        .expect("grant");
    }
    let state = state(pool);
    let policy = Arc::new(anseo_authz::policy::StoragePolicy::new(
        state.storage.clone(),
    ));
    router(
        state
            .with_policy(policy)
            .with_caller_resolver(caller(org, Some(operator))),
    )
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    authenticated: bool,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if authenticated {
        request = request
            .header("x-anseo-api-key", org_admin::PROJECT_KEY)
            .header("x-anseo-project", BRAND);
    }
    let body = match body {
        Some(value) => Body::from(value.to_string()),
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).expect("request"))
        .await
        .expect("infallible");
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, json)
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, _, body) = send(app, method, uri, body, true).await;
    (status, body)
}

async fn create(app: &Router, body: Value) -> Value {
    let (status, body) = call(app, "POST", "/api/v1/dashboards", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

fn id(value: &Value) -> &str {
    value["id"].as_str().expect("id")
}

fn url(dashboard: &Value, suffix: &str) -> String {
    format!("/api/v1/dashboards/{}{suffix}", id(dashboard))
}

async fn rows(pool: &PgPool) -> String {
    let mut out = String::new();
    for table in [
        "custom_dashboards",
        "dashboard_widgets",
        "dashboard_share_links",
    ] {
        let text: Option<String> = sqlx::query_scalar(&format!(
            "SELECT string_agg(t::text, ',' ORDER BY t::text) FROM {table} t"
        ))
        .fetch_one(pool)
        .await
        .expect("rows");
        out.push_str(&text.unwrap_or_default());
        out.push('|');
    }
    out
}

fn positions(dashboard: &Value) -> Vec<Value> {
    dashboard["widgets"]
        .as_array()
        .expect("widgets")
        .iter()
        .map(|w| json!([w["id"], w["x"], w["y"], w["w"], w["h"]]))
        .collect()
}

#[tokio::test]
async fn unauthenticated_requests_are_401() {
    let app = org_admin::offline_router();
    let any = Uuid::new_v4();
    for prefix in ["/v1", "/api/v1"] {
        for (method, path) in [
            ("GET", "/dashboards".to_string()),
            ("POST", "/dashboards".to_string()),
            ("GET", format!("/dashboards/{any}")),
            ("PATCH", format!("/dashboards/{any}")),
            ("DELETE", format!("/dashboards/{any}")),
            ("POST", format!("/dashboards/{any}/duplicate")),
            ("POST", format!("/dashboards/{any}/pin")),
            ("POST", format!("/dashboards/{any}/unpin")),
            ("POST", format!("/dashboards/{any}/widgets")),
            ("PATCH", format!("/dashboards/{any}/widgets/{any}")),
            ("DELETE", format!("/dashboards/{any}/widgets/{any}")),
            ("PUT", format!("/dashboards/{any}/layout")),
            ("GET", format!("/dashboards/{any}/data")),
            ("GET", "/dashboard-templates".to_string()),
            ("POST", format!("/dashboards/{any}/share-links")),
            ("GET", format!("/dashboards/{any}/share-links")),
            ("DELETE", format!("/dashboards/{any}/share-links/{any}")),
        ] {
            let uri = format!("{prefix}{path}");
            let (status, _, body) = send(&app, method, &uri, None, false).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
            assert!(body["error"].as_str().is_some(), "401 body {body}");
            assert!(body["message"].as_str().is_some(), "401 body {body}");
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn crud_duplicate_pin_and_atomic_layout(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let first = create(
        &app,
        json!({"name": "  First  ", "global_filters": {"window_days": 7}}),
    )
    .await;
    assert_eq!(first["name"], "First");
    let second = create(&app, json!({"name": "Second"})).await;

    let widget = json!({"recipe_id": "provider_sov_comparison", "widget_type": "provider_bar"});
    let (status, one) = call(&app, "POST", &url(&first, "/widgets"), Some(widget.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{one}");
    assert_eq!(one["recipe_version"], 1);
    assert_eq!(one["params"]["brand_id"], brand_uuid().to_string());
    let (_, two) = call(&app, "POST", &url(&first, "/widgets"), Some(widget.clone())).await;
    assert_eq!(two["y"], 4, "placed under the first widget");

    let (status, patched) = call(
        &app,
        "PATCH",
        &url(&first, &format!("/widgets/{}", id(&one))),
        Some(json!({"title": "Mine", "params": {"window_days": 14}, "w": 4})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["title"], "Mine");
    assert_eq!(patched["params"]["window_days"], 14);
    assert_eq!(patched["params"]["brand_id"], brand_uuid().to_string());

    // Layout: valid batch persists.
    let layout = json!([
        {"widget_id": id(&one), "x": 0, "y": 0, "w": 6, "h": 2},
        {"widget_id": id(&two), "x": 6, "y": 0, "w": 6, "h": 2},
    ]);
    let (status, moved) = call(&app, "PUT", &url(&first, "/layout"), Some(layout)).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    let (_, reloaded) = call(&app, "GET", &url(&first, ""), None).await;
    assert_eq!(positions(&reloaded), positions(&moved));

    // Any invalid entry changes nothing.
    let (_, foreign) = call(&app, "POST", &url(&second, "/widgets"), Some(widget)).await;
    let before = rows(&pool).await;
    for bad in [
        json!({"widget_id": id(&two), "x": 7, "y": 0, "w": 6, "h": 2}),
        json!({"widget_id": Uuid::new_v4(), "x": 0, "y": 0, "w": 1, "h": 1}),
        json!({"widget_id": id(&foreign), "x": 0, "y": 0, "w": 1, "h": 1}),
        json!({"widget_id": id(&one), "x": 0, "y": 0, "w": 1, "h": 1}),
    ] {
        let body = json!([{"widget_id": id(&one), "x": 1, "y": 1, "w": 1, "h": 1}, bad]);
        let (status, body) = call(&app, "PUT", &url(&first, "/layout"), Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(rows(&pool).await, before);

    let (status, copy) = call(&app, "POST", &url(&first, "/duplicate"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{copy}");
    assert_ne!(copy["id"], first["id"]);
    assert_eq!(copy["name"], "First (copy)");
    assert_eq!(copy["global_filters"], json!({"window_days": 7}));
    assert_eq!(copy["widgets"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        copy["widgets"][0]["params"],
        reloaded["widgets"][0]["params"]
    );

    // Pinned first.
    let (status, pinned) = call(&app, "POST", &url(&second, "/pin"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pinned["is_pinned"], true);
    let (status, _) = call(
        &app,
        "PATCH",
        &url(&first, ""),
        Some(json!({"name": "New"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = call(&app, "GET", "/api/v1/dashboards", None).await;
    assert_eq!(list["dashboards"][0]["id"], second["id"]);
    assert_eq!(list["dashboards"][0]["widget_count"], 1);
    assert_eq!(list["dashboards"].as_array().map(Vec::len), Some(3));
    let (_, unpinned) = call(&app, "POST", &url(&second, "/unpin"), None).await;
    assert_eq!(unpinned["pinned_at"], Value::Null);

    let (status, _) = call(
        &app,
        "DELETE",
        &url(&first, &format!("/widgets/{}", id(&two))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Soft delete.
    let (status, _) = call(&app, "DELETE", &url(&first, ""), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for (method, suffix) in [
        ("GET", ""),
        ("GET", "/data"),
        ("POST", "/pin"),
        ("POST", "/duplicate"),
        ("DELETE", ""),
    ] {
        let (status, _) = call(&app, method, &url(&first, suffix), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {suffix}");
    }
    let (_, list) = call(&app, "GET", "/v1/dashboards", None).await;
    assert_eq!(list["dashboards"].as_array().map(Vec::len), Some(2));
    let (status, _) = call(&app, "GET", "/api/v1/dashboards/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn limits_are_enforced(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(&app, json!({"name": "d"})).await;
    sqlx::query(
        "INSERT INTO dashboard_widgets \
         (org_id, dashboard_id, recipe_id, recipe_version, widget_type, x, y, w, h) \
         SELECT $1, $2::uuid, 'r', 1, 'kpi', 0, n, 1, 1 FROM generate_series(1, 40) n",
    )
    .bind(org)
    .bind(id(&dashboard))
    .execute(&pool)
    .await
    .expect("widgets");
    let widget = json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi"});
    let (status, body) = call(&app, "POST", &url(&dashboard, "/widgets"), Some(widget)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "widget_limit_exceeded");

    sqlx::query(
        "INSERT INTO custom_dashboards (org_id, name) SELECT $1, 'n' FROM generate_series(1, 99)",
    )
    .bind(org)
    .execute(&pool)
    .await
    .expect("dashboards");
    for (uri, body) in [
        ("/api/v1/dashboards".to_string(), Some(json!({"name": "x"}))),
        (url(&dashboard, "/duplicate"), None),
    ] {
        let (status, body) = call(&app, "POST", &uri, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"], "dashboard_limit_exceeded");
    }
    // Soft-deleted dashboards free their slot.
    call(&app, "DELETE", &url(&dashboard, ""), None).await;
    create(&app, json!({"name": "x"})).await;
}

/// A recipe id this deployment does not register.
const RETIRED_RECIPE: &str = "retired_recipe";

/// Point a stored widget at [`RETIRED_RECIPE`], as after a recipe is removed.
async fn retire_widget(pool: &PgPool, widget_id: &str) {
    let updated = sqlx::query("UPDATE dashboard_widgets SET recipe_id = $1 WHERE id = $2::uuid")
        .bind(RETIRED_RECIPE)
        .bind(widget_id)
        .execute(pool)
        .await
        .expect("retire recipe");
    assert_eq!(updated.rows_affected(), 1);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn unavailable_template_widgets_stay_editable(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    for (template, recipe, days) in [
        ("multi_llm_sov", "provider_sov_trend", 30),
        (
            "technical_readiness_apex_parity",
            "apex_www_parity_evidence",
            90,
        ),
    ] {
        let dashboard = create(&app, json!({"template_id": template})).await;
        let widget = dashboard["widgets"]
            .as_array()
            .expect("widgets")
            .iter()
            .find(|w| w["recipe_id"] == recipe)
            .expect("specified widget");
        assert_eq!(widget["recipe_version"], 1);
        assert_eq!(widget["params"]["window_days"], json!(days));
        assert!(
            widget["params"]["brand_id"]
                .as_str()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
            "template widget stores the project brand"
        );
        retire_widget(&pool, id(widget)).await;
        let widget_url = url(&dashboard, &format!("/widgets/{}", id(widget)));

        let edit = json!({
            "title": "Kept", "options": {"legend": true},
            "x": 0, "y": 40, "w": 6, "h": 3,
        });
        let (status, patched) = call(&app, "PATCH", &widget_url, Some(edit)).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["title"], "Kept");
        assert_eq!(patched["y"], 40);

        for bad in [
            json!({"sql": "x"}),
            json!({"options": {"query": "x"}}),
            json!({"x": 7}),
            json!({"params": {"window_days": 7}}),
        ] {
            let (status, body) = call(&app, "PATCH", &widget_url, Some(bad.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        }
        let add = json!({"recipe_id": RETIRED_RECIPE, "widget_type": "kpi"});
        let (status, body) = call(&app, "POST", &url(&dashboard, "/widgets"), Some(add)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "unknown_recipe");

        let (_, link) = call(&app, "POST", &url(&dashboard, "/share-links"), None).await;
        let public = link["url"].as_str().expect("url");
        let (status, _, shared) = send(&app, "GET", public, None, false).await;
        assert_eq!(status, StatusCode::OK, "{shared}");
        let spec = &shared["widgets"]
            .as_array()
            .expect("widgets")
            .iter()
            .find(|w| w["title"] == "Kept")
            .expect("shared widget")["widget"];
        assert_eq!(spec["status"], "source_unavailable", "{spec}");
        assert_eq!(spec["series"], json!([]));
        assert_eq!(spec["table"]["rows"], json!([]));
    }
}

/// One successful run with a brand mention and citations, `days_ago` old.
async fn seed_run(pool: &PgPool, org: Uuid, prompt: Uuid, days_ago: i32, citations: i32) {
    let run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, \
         finished_at, status, org_id) VALUES ($1, $2, 'openai', 'v1', \
         now() - make_interval(days => $3), now() - make_interval(days => $3), 'ok', $4)",
    )
    .bind(run)
    .bind(prompt)
    .bind(days_ago)
    .bind(org)
    .execute(pool)
    .await
    .expect("run");
    sqlx::query(
        "INSERT INTO mentions (id, prompt_run_id, entity, char_offset, rank, matched_text, org_id) \
         VALUES ($1, $2, $3, 0, 1, $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(run)
    .bind(BRAND)
    .bind(org)
    .execute(pool)
    .await
    .expect("mention");
    sqlx::query(
        "INSERT INTO citations (id, prompt_run_id, domain, frequency, org_id) \
         VALUES ($1, $2, 'docs.example', $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(run)
    .bind(citations)
    .bind(org)
    .execute(pool)
    .await
    .expect("citation");
}

/// The tables of the citation widgets in a `/data` or shared body.
fn citation_tables(body: &Value) -> Vec<&Value> {
    body["widgets"]
        .as_array()
        .expect("widgets")
        .iter()
        .filter(|w| w["widget"]["recipe_id"] == "citation_drop_diagnostics")
        .map(|w| &w["widget"]["table"])
        .collect()
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn removed_comparisons_leak_no_previous_period_values(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let prompt = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'best-tools', 'best tools?', $3)",
    )
    .bind(prompt)
    .bind(brand_uuid())
    .bind(org)
    .execute(&pool)
    .await
    .expect("prompt");
    seed_run(&pool, org, prompt, 2, 3).await;
    seed_run(&pool, org, prompt, 40, 7919).await;

    let dashboard = create(&app, json!({"template_id": "executive_overview"})).await;
    let (_, link) = call(&app, "POST", &url(&dashboard, "/share-links"), None).await;
    let public = link["url"].as_str().expect("url");

    // The control: with the comparison applied the columns are there.
    let (_, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
    let tables = citation_tables(&data);
    assert_eq!(tables.len(), 2);
    for table in tables {
        assert_eq!(
            table["columns"],
            json!(["dimension", "key", "previous", "current", "delta"])
        );
        assert!(table["rows"].to_string().contains("7919"), "{table}");
    }

    for other in ["previous_year", "next_year"] {
        let filters = json!({"compare": other});
        let refused = json!({"global_filters": filters});
        let (status, body) = call(&app, "PATCH", &url(&dashboard, ""), Some(refused)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "invalid_global_filters");
        let refused = json!({"name": "refused", "global_filters": filters});
        let (status, body) = call(&app, "POST", "/api/v1/dashboards", Some(refused)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "invalid_global_filters");
    }
    let previous = json!({"global_filters": {"compare": "previous_period"}});
    let (status, body) = call(&app, "PATCH", &url(&dashboard, ""), Some(previous)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
    assert_eq!(data["compare"]["applied"], "previous_period");
    for table in citation_tables(&data) {
        assert!(table["rows"].to_string().contains("7919"), "{table}");
    }

    for compare in ["none"] {
        let filters = json!({"global_filters": {"compare": compare}});
        let (status, body) = call(&app, "PATCH", &url(&dashboard, ""), Some(filters)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
        let (_, _, shared) = send(&app, "GET", public, None, false).await;
        // The shared view keeps the filters captured when the link was created,
        // so a later compare change applies to the authenticated data only.
        assert_eq!(shared["compare"]["applied"], "previous_period", "{shared}");
        for body in [&data] {
            assert_eq!(body["compare"]["applied"], "none");
            let tables = citation_tables(body);
            assert_eq!(tables.len(), 2);
            for table in tables {
                assert_eq!(table["columns"], json!(["dimension", "key", "current"]));
                let rows = table["rows"].as_array().expect("rows");
                assert!(!rows.is_empty());
                for row in rows {
                    assert_eq!(row.as_array().map(Vec::len), Some(3), "{row}");
                    assert_eq!(row[2], 3, "{row}");
                }
            }
            for widget in body["widgets"].as_array().expect("widgets") {
                let spec = &widget["widget"];
                for series in spec["series"].as_array().expect("series") {
                    assert_ne!(series["id"], "previous");
                }
                for kpi in spec["kpi_summary"].as_array().expect("kpis") {
                    assert_eq!(kpi["delta"], Value::Null, "{kpi}");
                }
            }
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn partial_widget_patch_keeps_the_committed_layout(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(&app, json!({"name": "d"})).await;
    let add = json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi"});
    let widgets = url(&dashboard, "/widgets");
    let (first, second) = tokio::join!(
        call(&app, "POST", &widgets, Some(add.clone())),
        call(&app, "POST", &widgets, Some(add)),
    );
    let mut ys = [first.1["y"].as_i64(), second.1["y"].as_i64()];
    ys.sort();
    assert_eq!(ys, [Some(0), Some(4)], "concurrent adds do not overlap");

    let widget = first.1;
    let widget_url = url(&dashboard, &format!("/widgets/{}", id(&widget)));
    let layout = json!([{"widget_id": id(&widget), "x": 6, "y": 9, "w": 4, "h": 2}]);
    let (status, body) = call(&app, "PUT", &url(&dashboard, "/layout"), Some(layout)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, titled) = call(&app, "PATCH", &widget_url, Some(json!({"title": "T"}))).await;
    assert_eq!(status, StatusCode::OK, "{titled}");
    let place = |w: &Value| json!([w["x"], w["y"], w["w"], w["h"]]);
    assert_eq!(place(&titled), json!([6, 9, 4, 2]));
    assert_eq!(titled["params"], widget["params"]);

    // Partial bounds are judged against the stored x = 6, w = 4.
    let before = rows(&pool).await;
    for bad in [json!({"w": 7}), json!({"x": 9})] {
        let (status, body) = call(&app, "PATCH", &widget_url, Some(bad.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert_eq!(body["error"], "invalid_position");
    }
    assert_eq!(rows(&pool).await, before);
    let (_, wider) = call(&app, "PATCH", &widget_url, Some(json!({"w": 6}))).await;
    assert_eq!(place(&wider), json!([6, 9, 6, 2]));
    let (_, moved) = call(&app, "PATCH", &widget_url, Some(json!({"x": 1}))).await;
    assert_eq!(place(&moved), json!([1, 9, 6, 2]));
    assert_eq!(moved["title"], "T");

    // Concurrent partial writes to different fields both survive.
    let (a, b) = tokio::join!(
        call(&app, "PATCH", &widget_url, Some(json!({"title": "U"}))),
        call(
            &app,
            "PATCH",
            &widget_url,
            Some(json!({"params": {"window_days": 14}}))
        ),
    );
    assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK));
    let (_, reloaded) = call(&app, "GET", &url(&dashboard, ""), None).await;
    let stored = reloaded["widgets"]
        .as_array()
        .expect("widgets")
        .iter()
        .find(|w| w["id"] == widget["id"])
        .expect("widget");
    assert_eq!(stored["title"], "U");
    assert_eq!(stored["params"]["window_days"], 14);
    assert_eq!(place(stored), json!([1, 9, 6, 2]));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn templates_instantiate_and_render(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let (status, listed) = call(&app, "GET", "/api/v1/dashboard-templates", None).await;
    assert_eq!(status, StatusCode::OK);
    let templates = listed["templates"].as_array().expect("templates");
    let names: Vec<&str> = templates
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Executive Overview",
            "Multi-LLM Share of Voice",
            "Technical Readiness & Apex Parity",
            "Agency Client Report"
        ]
    );
    for template in templates {
        let dashboard = create(&app, json!({"template_id": template["template_id"]})).await;
        let widgets = dashboard["widgets"].as_array().expect("widgets");
        assert_eq!(
            Some(widgets.len()),
            template["widgets"].as_array().map(Vec::len)
        );
        let (status, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
        assert_eq!(status, StatusCode::OK, "{data}");
        for widget in data["widgets"].as_array().expect("data") {
            assert_eq!(widget["widget"]["status"], "empty", "{widget}");
        }
    }
    let (status, body) = call(
        &app,
        "POST",
        "/api/v1/dashboards",
        Some(json!({"template_id": "nope"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "unknown_template");

    // Editing an instance never changes the definition.
    let dashboard = create(&app, json!({"template_id": "executive_overview"})).await;
    let widget = url(
        &dashboard,
        &format!("/widgets/{}", id(&dashboard["widgets"][0])),
    );
    call(&app, "PATCH", &widget, Some(json!({"title": "Changed"}))).await;
    let (_, again) = call(&app, "GET", "/api/v1/dashboard-templates", None).await;
    assert_eq!(again, listed);

    // Dashboard filters override widget parameters; `none` removes the
    // comparison.
    let (status, body) = call(
        &app,
        "PATCH",
        &url(&dashboard, ""),
        Some(json!({"global_filters": {"window_days": 11, "compare": "none"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
    assert_eq!(data["compare"]["applied"], "none");
    for widget in data["widgets"].as_array().expect("data") {
        assert_eq!(widget["widget"]["parameters"]["window_days"], 11);
    }

    // A missing source or recipe renders source_unavailable without data.
    let report = create(&app, json!({"template_id": "agency_client_report"})).await;
    sqlx::query("ALTER TABLE extracted_claims DROP COLUMN claim_text CASCADE")
        .execute(&pool)
        .await
        .expect("drop source");
    sqlx::query(
        "UPDATE dashboard_widgets SET recipe_id = 'retired' \
         WHERE dashboard_id = $1::uuid AND widget_type = 'kpi'",
    )
    .bind(id(&report))
    .execute(&pool)
    .await
    .expect("retire recipe");
    let (_, data) = call(&app, "GET", &url(&report, "/data"), None).await;
    for widget in data["widgets"].as_array().expect("data") {
        let kind = widget["widget_type"].as_str().unwrap_or_default();
        if matches!(kind, "kpi" | "claim_gap_list") {
            assert_eq!(widget["widget"]["status"], "source_unavailable", "{widget}");
            assert_eq!(widget["widget"]["series"], json!([]));
            assert_eq!(widget["widget"]["table"]["rows"], json!([]));
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn bindings_are_governed_and_orgs_are_isolated(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(&app, json!({"name": "d"})).await;
    let widgets = url(&dashboard, "/widgets");
    let good = json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi"});
    let (_, widget) = call(&app, "POST", &widgets, Some(good.clone())).await;
    let widget_url = url(&dashboard, &format!("/widgets/{}", id(&widget)));
    let before = rows(&pool).await;

    let with = |key: &str, value: Value| {
        let mut body = good.clone();
        body[key] = value;
        body
    };
    for body in [
        with("recipe_id", json!("drop_tables")),
        with("recipe_version", json!(99)),
        with("widget_type", json!("pie")),
        with("params", json!({"window_days": 0})),
        with("params", json!({"nope": 1})),
        with("params", json!({"providers": ["skynet"]})),
        with("sql", json!("SELECT 1")),
        with("params", json!({"raw_query": "x"})),
        with("options", json!({"nested": [{"Query": "x"}]})),
        with("x", json!(12)),
        with("options", json!("legend")),
    ] {
        let (status, response) = call(&app, "POST", &widgets, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {response}");
    }
    for (method, uri, body) in [
        ("PATCH", widget_url.clone(), json!({"params": {"sql": "x"}})),
        ("PATCH", widget_url.clone(), json!({"params": {"limit": 1}})),
        ("PATCH", widget_url.clone(), json!({"recipe_id": "x"})),
        (
            "PATCH",
            url(&dashboard, ""),
            json!({"global_filters": {"query": "x"}}),
        ),
        (
            "PATCH",
            url(&dashboard, ""),
            json!({"global_filters": {"window_days": 999}}),
        ),
        (
            "POST",
            "/api/v1/dashboards".into(),
            json!({"name": "n", "sql": "x"}),
        ),
        ("POST", "/api/v1/dashboards".into(), json!({"name": "   "})),
    ] {
        let (status, response) = call(&app, method, &uri, Some(body.clone())).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{method} {body}: {response}"
        );
    }
    let (status, _) = call(
        &app,
        "POST",
        &widgets,
        Some(with("params", json!({"brand_id": Uuid::new_v4()}))),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(
        &app,
        "PATCH",
        &url(&dashboard, ""),
        Some(json!({"global_filters": {"domain": "someone-else.example"}})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(rows(&pool).await, before);

    // Another organization sees none of it.
    let other = self::app(&pool, new_org(&pool).await);
    let (_, list) = call(&other, "GET", "/api/v1/dashboards", None).await;
    assert_eq!(list["dashboards"], json!([]));
    for (method, uri, body) in [
        ("GET", url(&dashboard, ""), None),
        ("GET", url(&dashboard, "/data"), None),
        ("GET", url(&dashboard, "/share-links"), None),
        ("PATCH", url(&dashboard, ""), Some(json!({"name": "x"}))),
        ("DELETE", url(&dashboard, ""), None),
        ("POST", url(&dashboard, "/duplicate"), None),
        ("POST", url(&dashboard, "/pin"), None),
        ("POST", url(&dashboard, "/share-links"), None),
        ("DELETE", widget_url.clone(), None),
        ("PUT", url(&dashboard, "/layout"), Some(json!([]))),
    ] {
        let (status, response) = call(&other, method, &uri, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {response}");
    }
    assert_eq!(rows(&pool).await, before);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn roles_follow_the_capability_matrix(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let dashboard = create(&owner, json!({"template_id": "executive_overview"})).await;
    let widget = url(
        &dashboard,
        &format!("/widgets/{}", id(&dashboard["widgets"][0])),
    );
    let (status, link) = call(&owner, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");
    let link_url = url(&dashboard, &format!("/share-links/{}", id(&link)));
    let before = rows(&pool).await;

    for role in ["viewer", "billing"] {
        let app = member_app(&pool, org, role, role == "viewer").await;
        for uri in [
            "/api/v1/dashboards".to_string(),
            "/api/v1/dashboard-templates".to_string(),
            url(&dashboard, ""),
            url(&dashboard, "/data"),
            url(&dashboard, "/share-links"),
        ] {
            let (status, body) = call(&app, "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{role} {uri}: {body}");
        }
        for (method, uri) in [
            ("POST", "/api/v1/dashboards".to_string()),
            ("PATCH", url(&dashboard, "")),
            ("DELETE", url(&dashboard, "")),
            ("POST", url(&dashboard, "/duplicate")),
            ("POST", url(&dashboard, "/pin")),
            ("POST", url(&dashboard, "/unpin")),
            ("POST", url(&dashboard, "/widgets")),
            ("PATCH", widget.clone()),
            ("DELETE", widget.clone()),
            ("PUT", url(&dashboard, "/layout")),
            ("POST", url(&dashboard, "/share-links")),
            ("DELETE", link_url.clone()),
        ] {
            let (status, body) = call(&app, method, &uri, Some(json!({"name": "x"}))).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{role} {method} {uri}: {body}"
            );
        }
    }
    assert_eq!(rows(&pool).await, before, "denied calls wrote nothing");

    // Brand data still follows the brand-grant policy.
    let ungranted = member_app(&pool, org, "viewer", false).await;
    let (_, data) = call(&ungranted, "GET", &url(&dashboard, "/data"), None).await;
    for widget in data["widgets"].as_array().expect("data") {
        assert_eq!(widget["widget"], Value::Null);
        assert_eq!(widget["error"]["code"], "brand_forbidden");
    }
    let operator = member_app(&pool, org, "operator", false).await;
    let (status, _) = call(&operator, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "cannot publish an ungranted brand"
    );

    for (role, grant) in [("owner", false), ("admin", false), ("operator", true)] {
        let app = member_app(&pool, org, role, grant).await;
        let made = create(&app, json!({"template_id": "executive_overview"})).await;
        for suffix in ["/pin", "/unpin", "/duplicate", "/share-links"] {
            let (status, body) = call(&app, "POST", &url(&made, suffix), None).await;
            assert!(status.is_success(), "{role} {suffix}: {body}");
        }
        let (status, _) = call(&app, "DELETE", &url(&made, ""), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{role}");
    }
}

fn assert_share_headers(headers: &HeaderMap) {
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["x-robots-tag"], "noindex, nofollow");
    assert_eq!(headers["referrer-policy"], "no-referrer");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_shared_view_is_rate_limited_before_any_recipe_runs(pool: PgPool) {
    use anseo_api::dashboards::share_limit::ShareLimits;
    let org = seed(&pool).await;
    let app = router(
        state(&pool)
            .with_caller_resolver(caller(org, None))
            .with_share_limits(ShareLimits {
                link_per_minute: 2,
                org_per_minute: 3,
                link_concurrent: 4,
            }),
    );
    let dashboard = create(&app, json!({"template_id": "executive_overview"})).await;
    let mut links = Vec::new();
    for _ in 0..3 {
        let (status, link) = call(&app, "POST", &url(&dashboard, "/share-links"), None).await;
        assert_eq!(status, StatusCode::CREATED, "{link}");
        links.push(link["token"].as_str().expect("token").to_string());
    }
    let view = |token: &str| format!("/api/v1/shared/dashboards/{token}");

    for uri in [
        view(&links[0]),
        format!("/v1/shared/dashboards/{}", links[0]),
    ] {
        let (status, _, body) = send(&app, "GET", &uri, None, false).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    // At its own limit, the first link is refused while the others still work.
    let (status, _, body) = send(&app, "GET", &view(&links[0]), None, false).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let (status, _, body) = send(&app, "GET", &view(&links[1]), None, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Hold the widget and source tables. A refused request that read widgets
    // or ran a recipe would block here.
    let mut lock = pool.begin().await.expect("lock transaction");
    sqlx::query("LOCK TABLE dashboard_widgets, prompt_runs, citations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .expect("lock");
    // The first link is at its own limit; the others meet the organization's.
    for token in &links {
        let (status, headers, body) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            send(&app, "GET", &view(token), None, false),
        )
        .await
        .expect("a limited request renders nothing");
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert_share_headers(&headers);
        let retry: u64 = headers["retry-after"]
            .to_str()
            .expect("retry after")
            .parse()
            .expect("seconds");
        assert!(retry >= 1);
        assert_eq!(body["error"], "rate_limited");
        assert!(body["message"].is_string());
        assert!(body.get("widgets").is_none());
    }
    let unknown = "A".repeat(43);
    let (status, headers, _) = send(&app, "GET", &view(&unknown), None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_share_headers(&headers);
    lock.rollback().await.expect("unlock");

    // Another organization's link has an allowance of its own.
    let other = new_org(&pool).await;
    let other_dashboard: Uuid = sqlx::query_scalar(
        "INSERT INTO custom_dashboards (org_id, name) VALUES ($1, 'other') RETURNING id",
    )
    .bind(other)
    .fetch_one(&pool)
    .await
    .expect("other dashboard");
    let other_token = format!("B{}", "A".repeat(42));
    sqlx::query(
        "INSERT INTO dashboard_share_links (org_id, dashboard_id, token_hash) VALUES ($1, $2, $3)",
    )
    .bind(other)
    .bind(other_dashboard)
    .bind(Sha256::digest(other_token.as_bytes()).to_vec())
    .execute(&pool)
    .await
    .expect("other link");
    let (status, _, body) = send(&app, "GET", &view(&other_token), None, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = send(&app, "GET", &view(&links[2]), None, false).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn concurrent_shared_renders_are_capped_per_link(pool: PgPool) {
    use anseo_api::dashboards::share_limit::ShareLimits;
    let org = seed(&pool).await;
    let app = router(
        state(&pool)
            .with_caller_resolver(caller(org, None))
            .with_share_limits(ShareLimits {
                link_per_minute: 20,
                org_per_minute: 60,
                link_concurrent: 1,
            }),
    );
    let dashboard = create(&app, json!({"template_id": "executive_overview"})).await;
    let (_, link) = call(&app, "POST", &url(&dashboard, "/share-links"), None).await;
    let public = link["url"].as_str().expect("url").to_string();

    // Keep the first render in flight by holding the widget table.
    let mut lock = pool.begin().await.expect("lock transaction");
    sqlx::query("LOCK TABLE dashboard_widgets IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .expect("lock");
    let (held_app, held_uri) = (app.clone(), public.clone());
    let first = tokio::spawn(async move { send(&held_app, "GET", &held_uri, None, false).await });
    let waiting = async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks \
                 WHERE relation = 'dashboard_widgets'::regclass AND NOT granted",
            )
            .fetch_one(&pool)
            .await
            .expect("locks");
            if blocked > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let limit = std::time::Duration::from_secs(10);
    tokio::time::timeout(limit, waiting)
        .await
        .expect("render in flight");
    let (status, headers, body) =
        tokio::time::timeout(limit, send(&app, "GET", &public, None, false))
            .await
            .expect("a capped request renders nothing");
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_share_headers(&headers);
    assert_eq!(headers["retry-after"], "1");
    assert_eq!(body["error"], "rate_limited");
    lock.rollback().await.expect("unlock");
    let (status, _, body) = first.await.expect("first render");
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = send(&app, "GET", &public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_shared_view_works_as_a_non_owner_runtime_role(pool: PgPool) {
    const ROLE: &str = "dashboards_api_runtime";
    let org = seed(&pool).await;
    let prompt = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'best-tools', 'best tools?', $3)",
    )
    .bind(prompt)
    .bind(brand_uuid())
    .bind(org)
    .execute(&pool)
    .await
    .expect("prompt");
    seed_run(&pool, org, prompt, 2, 3).await;
    seed_run(&pool, org, prompt, 40, 7919).await;
    let owned: bool = sqlx::query_scalar("SELECT org_id = $2 FROM projects WHERE id = $1")
        .bind(brand_uuid())
        .bind(org)
        .fetch_one(&pool)
        .await
        .expect("project org");
    assert!(owned, "the write path stamps the owning organization");
    let owner = app(&pool, org);
    let dashboard = create(&owner, json!({"template_id": "executive_overview"})).await;
    let links = url(&dashboard, "/share-links");
    let (_, live) = call(&owner, "POST", &links, None).await;
    let (_, expired) = call(&owner, "POST", &links, None).await;
    let (_, revoked) = call(&owner, "POST", &links, None).await;
    sqlx::query(
        "UPDATE dashboard_share_links SET expires_at = now() - interval '1 second' \
         WHERE id = $1::uuid",
    )
    .bind(id(&expired))
    .execute(&pool)
    .await
    .expect("expire");
    let revoke = url(&dashboard, &format!("/share-links/{}", id(&revoked)));
    let (status, body) = call(&owner, "DELETE", &revoke, None).await;
    assert!(status.is_success(), "{body}");

    sqlx::raw_sql(&format!(
        "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
         GRANT USAGE ON SCHEMA public TO {ROLE}; \
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}; \
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {ROLE}"
    ))
    .execute(&pool)
    .await
    .expect("runtime role");
    let runtime = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::Executor::execute(conn, "SET ROLE dashboards_api_runtime")
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("runtime pool");
    let app = router(state(&runtime));

    let unknown = json!({"url": format!("/api/v1/shared/dashboards/{}", "A".repeat(43))});
    for dead in [&unknown, &expired, &revoked] {
        let uri = dead["url"].as_str().expect("url");
        let (status, headers, body) = send(&app, "GET", uri, None, false).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_share_headers(&headers);
    }
    let uri = live["url"].as_str().expect("url");
    let (status, headers, body) = send(&app, "GET", uri, None, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_share_headers(&headers);
    let widgets = body["widgets"].as_array().expect("widgets");
    assert!(!widgets.is_empty());
    for widget in widgets {
        assert!(widget["widget"].is_object(), "{widget}");
    }
    let tables = citation_tables(&body);
    assert!(!tables.is_empty(), "{body}");
    assert!(tables[0]["rows"].to_string().contains("7919"), "{body}");

    // The authenticated reads see the organization's dashboard under the same
    // role, and another organization sees nothing of it.
    let member = self::app(&runtime, org);
    let (status, list) = call(&member, "GET", "/api/v1/dashboards", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(
        list["dashboards"].as_array().expect("list").len(),
        1,
        "{list}"
    );
    let (status, data) = call(&member, "GET", &url(&dashboard, "/data"), None).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert!(data.to_string().contains("7919"), "{data}");

    let outsider = self::app(&runtime, new_org(&pool).await);
    let (status, list) = call(&outsider, "GET", "/api/v1/dashboards", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["dashboards"], json!([]));
    for uri in [url(&dashboard, ""), url(&dashboard, "/data")] {
        let (status, body) = call(&outsider, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
    }
    runtime.close().await;
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn share_links_are_hashed_expiring_and_read_only(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(&app, json!({"template_id": "executive_overview"})).await;
    create(&app, json!({"name": "Unshared secret board"})).await;
    let links = url(&dashboard, "/share-links");

    for days in [0, -1, 31] {
        let (status, _) = call(&app, "POST", &links, Some(json!({"expires_in_days": days}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{days}");
    }
    let (status, link) = call(&app, "POST", &links, None).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");
    let token = link["token"].as_str().expect("token");
    assert_eq!(
        token.len(),
        43,
        "32 random bytes, base64url without padding"
    );
    let (stored, days): (Vec<u8>, f64) = sqlx::query_as(
        "SELECT token_hash, (extract(epoch FROM expires_at - created_at) / 86400)::float8 \
         FROM dashboard_share_links",
    )
    .fetch_one(&pool)
    .await
    .expect("stored");
    assert_eq!(stored, Sha256::digest(token.as_bytes()).to_vec());
    assert!((days - 7.0).abs() < 0.001, "{days}");

    let (_, listed) = call(&app, "GET", &links, None).await;
    let text = listed.to_string();
    assert!(!text.contains(token) && !text.contains("hash") && !text.contains("\"token\""));
    assert_eq!(listed["share_links"][0]["active"], true);

    let public = link["url"].as_str().expect("url").to_string();
    for uri in [public.clone(), format!("/v1/shared/dashboards/{token}")] {
        let (status, headers, body) = send(&app, "GET", &uri, None, false).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_share_headers(&headers);
        assert_eq!(body["name"], "Executive Overview");
        assert_eq!(body["widgets"].as_array().map(Vec::len), Some(5));
        assert_eq!(body["widgets"][0]["widget"]["status"], "empty");
        let text = body.to_string();
        // Keys, not substrings: lineage names columns such as `x.org_id`.
        for secret in [
            "\"org_id\":",
            "\"created_by\"",
            "\"updated_by\"",
            "\"brand_id\"",
            "\"widget_id\"",
            "Unshared secret board",
            &org.to_string(),
            &brand_uuid().to_string(),
            id(&dashboard),
        ] {
            assert!(!text.contains(secret), "shared view exposes {secret}");
        }
    }

    let before = rows(&pool).await;
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let (status, headers, _) = send(&app, method, &public, None, false).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
        assert_share_headers(&headers);
    }
    assert_eq!(rows(&pool).await, before);

    let gone = |uri: String| {
        let app = app.clone();
        async move {
            let (status, headers, _) = send(&app, "GET", &uri, None, false).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
            assert_share_headers(&headers);
        }
    };
    gone(format!("/api/v1/shared/dashboards/{}", "A".repeat(43))).await;
    gone("/api/v1/shared/dashboards/short".into()).await;

    let (status, _) = call(&app, "DELETE", &format!("{links}/{}", id(&link)), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    gone(public).await;
    let (status, _) = call(&app, "DELETE", &format!("{links}/{}", Uuid::new_v4()), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, expiring) = call(&app, "POST", &links, Some(json!({"expires_in_days": 30}))).await;
    sqlx::query(
        "UPDATE dashboard_share_links SET expires_at = now() - interval '1 second' \
         WHERE revoked_at IS NULL",
    )
    .execute(&pool)
    .await
    .expect("expire");
    gone(expiring["url"].as_str().expect("url").into()).await;

    let (_, live) = call(&app, "POST", &links, None).await;
    call(&app, "DELETE", &url(&dashboard, ""), None).await;
    gone(live["url"].as_str().expect("url").into()).await;
}

/// Self-host: no caller resolver, so the organization is the key's project's.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_api_key_uses_the_projects_organization(pool: PgPool) {
    seed_project(&pool, None).await;
    let app = router(state(&pool));
    let dashboard = create(&app, json!({"template_id": "multi_llm_sov"})).await;
    let (status, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_eq!(data["widgets"][0]["widget"]["status"], "empty", "{data}");
}

// ---------------------------------------------------------------------------
// Recipe capabilities (`billing:read`)
// ---------------------------------------------------------------------------

const CREDIT_RECIPE: &str = "credit_burn_and_margin_forecast";

/// A distinctive balance to search response bodies for. It is stored in
/// quarter-credits and rendered in credits.
const BALANCE_QCR: i64 = 987_654;
const BALANCE: &str = "246913.5";

fn credit_widget() -> Value {
    json!({"recipe_id": CREDIT_RECIPE, "widget_type": "kpi", "title": "Credits"})
}

async fn seed_credits(pool: &PgPool, org: Uuid) {
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) \
         VALUES ($1, $2, 0, now() + interval '10 days')",
    )
    .bind(org)
    .bind(BALANCE_QCR)
    .execute(pool)
    .await
    .expect("balance");
}

/// The rendered entry titled "Credits".
fn credit_entry(body: &Value) -> &Value {
    body["widgets"]
        .as_array()
        .expect("widgets")
        .iter()
        .find(|w| w["title"] == "Credits")
        .expect("credit widget")
}

fn assert_withheld(body: &Value, who: &str, shared: bool) {
    let entry = body["widgets"]
        .as_array()
        .expect("widgets")
        .iter()
        .find(|w| w["error"]["code"] == "billing_forbidden")
        .expect("withheld credit widget");
    if shared {
        assert_eq!(entry["title"], Value::Null, "{who}: title withheld");
        assert_eq!(entry["options"], json!({}), "{who}: options withheld");
        assert!(entry.get("title").is_some(), "{who}: title key present");
        assert!(entry.get("options").is_some(), "{who}: options key present");
    }
    assert_eq!(entry["widget"], Value::Null, "{who}");
    assert_eq!(
        entry["error"],
        json!({"code": "billing_forbidden"}),
        "{who}"
    );
    let text = body.to_string();
    for leaked in [BALANCE, "run_credit", CREDIT_RECIPE] {
        assert!(!text.contains(leaked), "{who} sees {leaked}");
    }
}

fn assert_rendered(body: &Value, who: &str) {
    let entry = credit_entry(body);
    assert_eq!(
        entry["widget"]["recipe_id"], CREDIT_RECIPE,
        "{who}: {entry}"
    );
    assert!(entry.to_string().contains(BALANCE), "{who}: {entry}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credit_widgets_need_billing_read(pool: PgPool) {
    let org = seed(&pool).await;
    seed_credits(&pool, org).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", true).await;

    let dashboard = create(&owner, json!({"name": "credits"})).await;
    let widgets = url(&dashboard, "/widgets");
    let (status, widget) = call(&owner, "POST", &widgets, Some(credit_widget())).await;
    assert_eq!(status, StatusCode::CREATED, "{widget}");
    let widget_url = url(&dashboard, &format!("/widgets/{}", id(&widget)));
    let plain =
        json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi", "title": "Plain"});
    let (status, body) = call(&owner, "POST", &widgets, Some(plain)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let before = rows(&pool).await;

    for (method, uri, body) in [
        ("POST", widgets.clone(), Some(credit_widget())),
        (
            "PATCH",
            widget_url,
            Some(json!({"params": {"window_days": 7}})),
        ),
        ("POST", url(&dashboard, "/duplicate"), None),
        ("POST", url(&dashboard, "/share-links"), None),
    ] {
        let (status, response) = call(&operator, method, &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {response}");
        assert_eq!(response["error"], "auth_forbidden", "{method} {uri}");
    }
    assert_eq!(rows(&pool).await, before, "denied calls wrote nothing");

    for (role, allowed) in [
        ("owner", true),
        ("admin", true),
        ("billing", true),
        ("operator", false),
        ("viewer", false),
    ] {
        let app = member_app(&pool, org, role, true).await;
        let (status, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {data}");
        if allowed {
            assert_rendered(&data, role);
        } else {
            assert_withheld(&data, role, false);
            let plain = data["widgets"]
                .as_array()
                .expect("widgets")
                .iter()
                .find(|w| w["title"] == "Plain")
                .expect("plain widget");
            assert_eq!(
                plain["widget"]["recipe_id"], "provider_sov_comparison",
                "{role}: {plain}"
            );
        }
    }

    let admin = member_app(&pool, org, "admin", false).await;
    for (role, app) in [("owner", &owner), ("admin", &admin)] {
        let (status, added) = call(app, "POST", &widgets, Some(credit_widget())).await;
        assert_eq!(status, StatusCode::CREATED, "{role} add: {added}");
        let added_url = url(&dashboard, &format!("/widgets/{}", id(&added)));
        for (action, method, uri, body) in [
            (
                "rebind",
                "PATCH",
                added_url.clone(),
                Some(json!({"params": {"window_days": 7}})),
            ),
            ("duplicate", "POST", url(&dashboard, "/duplicate"), None),
            ("share", "POST", url(&dashboard, "/share-links"), None),
        ] {
            let (status, response) = call(app, method, &uri, body).await;
            assert!(status.is_success(), "{role} {action}: {status} {response}");
        }
        let (status, body) = call(app, "DELETE", &added_url, None).await;
        assert!(status.is_success(), "{role}: {body}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn withheld_credit_widgets_do_not_run_their_recipe(pool: PgPool) {
    let org = seed(&pool).await;
    seed_credits(&pool, org).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", true).await;
    let dashboard = create(&owner, json!({"name": "credits"})).await;
    let (status, body) = call(
        &owner,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(credit_widget()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Hold the recipe's sources. Running the recipe would block here.
    let mut lock = pool.begin().await.expect("lock transaction");
    sqlx::query("LOCK TABLE credit_ledger, org_credit_balances IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .expect("lock");
    let uri = url(&dashboard, "/data");
    let (status, data) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        call(&operator, "GET", &uri, None),
    )
    .await
    .expect("the credit recipe did not run");
    lock.rollback().await.expect("unlock");
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_withheld(&data, "operator", false);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn share_link_creation_authorizes_widgets_under_the_dashboard_lock(pool: PgPool) {
    let org = seed(&pool).await;
    let operator = member_app(&pool, org, "operator", true).await;
    let dashboard = create(&operator, json!({"name": "racy"})).await;

    // Hold the lock widget writes take, and add a credit widget under it.
    let mut tx = pool.begin().await.expect("transaction");
    sqlx::query("SELECT id FROM custom_dashboards WHERE id = $1::uuid FOR UPDATE")
        .bind(id(&dashboard))
        .execute(&mut *tx)
        .await
        .expect("lock");
    sqlx::query(
        "INSERT INTO dashboard_widgets \
         (org_id, dashboard_id, recipe_id, recipe_version, widget_type, x, y, w, h) \
         VALUES ($1, $2::uuid, $3, 1, 'kpi', 0, 0, 1, 1)",
    )
    .bind(org)
    .bind(id(&dashboard))
    .bind(CREDIT_RECIPE)
    .execute(&mut *tx)
    .await
    .expect("widget");

    let links = url(&dashboard, "/share-links");
    let pending = tokio::spawn(async move { call(&operator, "POST", &links, None).await });
    let waiting = async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&pool)
            .await
            .expect("activity");
            if blocked > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
        .await
        .expect("creation waits for the lock");
    tx.commit().await.expect("commit");

    let (status, body) = pending.await.expect("creation");
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM dashboard_share_links")
        .fetch_one(&pool)
        .await
        .expect("links");
    assert_eq!(count, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_share_link_does_not_publish_brands_added_later(pool: PgPool) {
    let org = seed(&pool).await;
    let other = "dashboard-test-brand-b";
    anseo_storage::Storage::from_pool(pool.clone())
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: anseo_core::project_id_for_name(other),
            name: other.into(),
            organization_id: Some(org),
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("second brand");
    let other_id = Uuid::from_u128(anseo_core::project_id_for_name(other).into_ulid().0);
    let operator = member_app(&pool, org, "operator", true).await;
    let owner = member_app(&pool, org, "owner", false).await;

    let dashboard = create(&operator, json!({"name": "brand a"})).await;
    let widget =
        json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi", "title": "Brand A"});
    let (status, body) = call(
        &operator,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(widget),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, link) = call(&operator, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");

    let later = json!({
        "recipe_id": "provider_sov_comparison",
        "widget_type": "kpi",
        "title": "Brand B",
        "params": {"brand_id": other_id},
    });
    let (status, body) = call(&owner, "POST", &url(&dashboard, "/widgets"), Some(later)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let public = link["url"].as_str().expect("url").to_string();
    let (status, _, shared) = send(&owner, "GET", &public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    let widgets = shared["widgets"].as_array().expect("widgets");
    let a = widgets
        .iter()
        .find(|w| w["title"] == "Brand A")
        .expect("brand a");
    let b = widgets
        .iter()
        .find(|w| w["error"]["code"] == "brand_forbidden")
        .expect("brand b withheld");
    assert_eq!(b["title"], Value::Null, "{shared}");
    assert_eq!(b["options"], json!({}), "{shared}");
    assert!(!shared.to_string().contains("Brand B"), "{shared}");
    assert!(a["widget"].is_object(), "{shared}");
    assert_eq!(b["widget"], Value::Null, "{shared}");
    assert_eq!(b["error"], json!({"code": "brand_forbidden"}), "{shared}");

    let stored: Vec<Vec<Uuid>> =
        sqlx::query_scalar("SELECT authorized_brand_ids FROM dashboard_share_links")
            .fetch_all(&pool)
            .await
            .expect("brands");
    assert_eq!(stored, [vec![brand_uuid()]]);

    // An Owner link created while both brands are present shows both.
    let (status, owner_link) = call(&owner, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{owner_link}");
    let public = owner_link["url"].as_str().expect("url").to_string();
    let (status, _, shared) = send(&owner, "GET", &public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    for w in shared["widgets"].as_array().expect("widgets") {
        assert!(w["widget"].is_object(), "{shared}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_owner_link_does_not_publish_billing_widgets_added_later(pool: PgPool) {
    let org = seed(&pool).await;
    seed_credits(&pool, org).await;
    let owner = member_app(&pool, org, "owner", false).await;

    let dashboard = create(&owner, json!({"name": "visibility"})).await;
    let widget = json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi"});
    let (status, body) = call(&owner, "POST", &url(&dashboard, "/widgets"), Some(widget)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, link) = call(&owner, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");

    let (status, body) = call(
        &owner,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(credit_widget()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let public = link["url"].as_str().expect("url").to_string();
    let (status, _, shared) = send(&owner, "GET", &public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_withheld(
        &shared,
        "owner link created before the billing widget",
        true,
    );
    assert!(shared["widgets"][0]["widget"].is_object(), "{shared}");

    let stored: Vec<Vec<String>> =
        sqlx::query_scalar("SELECT authorized_capabilities FROM dashboard_share_links")
            .fetch_all(&pool)
            .await
            .expect("capabilities");
    assert_eq!(stored, [Vec::<String>::new()]);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_billing_link_withholds_billing_widgets_added_later(pool: PgPool) {
    let org = seed(&pool).await;
    seed_credits(&pool, org).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let dashboard = create(&owner, json!({"name": "credits"})).await;
    let widgets = url(&dashboard, "/widgets");
    let (status, body) = call(&owner, "POST", &widgets, Some(credit_widget())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let plain =
        json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi", "title": "Plain"});
    let (status, body) = call(&owner, "POST", &widgets, Some(plain)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, link) = call(&owner, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");

    let mut later = credit_widget();
    later["title"] = json!("Later credits");
    later["params"] = json!({"window_days": 7});
    let (status, body) = call(&owner, "POST", &widgets, Some(later)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let public = link["url"].as_str().expect("url");
    let (status, _, shared) = send(&owner, "GET", public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_rendered(&shared, "the billing widget present at creation");
    let rendered = shared["widgets"].as_array().expect("widgets");
    assert_eq!(rendered.len(), 3, "{shared}");
    let withheld: Vec<&Value> = rendered.iter().filter(|w| w["widget"].is_null()).collect();
    assert_eq!(withheld.len(), 1, "{shared}");
    let withheld = withheld[0];
    assert_eq!(withheld["error"], json!({"code": "billing_forbidden"}));
    assert_eq!(withheld["title"], Value::Null);
    assert_eq!(withheld["options"], json!({}));
    assert!(!shared.to_string().contains("Later credits"), "{shared}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_share_link_never_exceeds_its_creators_capabilities(pool: PgPool) {
    let org = seed(&pool).await;
    seed_credits(&pool, org).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", true).await;

    let dashboard = create(&operator, json!({"name": "visibility"})).await;
    let widget = json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi"});
    let (status, body) = call(
        &operator,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(widget),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let links = url(&dashboard, "/share-links");
    let (status, operators) = call(&operator, "POST", &links, None).await;
    assert_eq!(status, StatusCode::CREATED, "{operators}");

    let widgets = url(&dashboard, "/widgets");
    let (status, body) = call(&owner, "POST", &widgets, Some(credit_widget())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, owners) = call(&owner, "POST", &links, None).await;
    assert_eq!(status, StatusCode::CREATED, "{owners}");

    let public = |link: &Value| link["url"].as_str().expect("url").to_string();
    let (status, _, shared) = send(&owner, "GET", &public(&operators), None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_withheld(&shared, "operator link", true);
    assert!(shared["widgets"][0]["widget"].is_object(), "{shared}");

    let (status, _, shared) = send(&owner, "GET", &public(&owners), None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_rendered(&shared, "owner link");

    let stored: Vec<Vec<String>> = sqlx::query_scalar(
        "SELECT authorized_capabilities FROM dashboard_share_links ORDER BY created_at",
    )
    .fetch_all(&pool)
    .await
    .expect("capabilities");
    assert_eq!(stored, [vec![], vec!["billing:read".to_string()]]);
}

// ---------------------------------------------------------------------------
// Server-derived permissions
// ---------------------------------------------------------------------------

/// `permissions` as reported by both the list and the single-dashboard read.
async fn read_permissions(app: &Router, dashboard: &Value, who: &str) -> Value {
    let (status, list) = call(app, "GET", "/api/v1/dashboards", None).await;
    assert_eq!(status, StatusCode::OK, "{who}: {list}");
    let (status, one) = call(app, "GET", &url(dashboard, ""), None).await;
    assert_eq!(status, StatusCode::OK, "{who}: {one}");
    let listed = list["dashboards"]
        .as_array()
        .expect("dashboards")
        .iter()
        .find(|d| d["id"] == dashboard["id"])
        .expect("listed dashboard");
    assert_eq!(listed["permissions"], one["permissions"], "{who}");
    assert_eq!(
        list["permissions"]["can_write"], one["permissions"]["can_write"],
        "{who}"
    );
    assert_eq!(
        list["permissions"]["can_view_billing"], one["permissions"]["can_view_billing"],
        "{who}"
    );
    one["permissions"].clone()
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn reads_report_the_callers_permissions(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let dashboard = create(&owner, json!({"name": "d"})).await;

    for (role, can_write, can_view_billing) in [
        ("owner", true, true),
        ("admin", true, true),
        ("operator", true, false),
        ("billing", false, true),
        ("viewer", false, false),
    ] {
        let app = member_app(&pool, org, role, false).await;
        assert_eq!(
            read_permissions(&app, &dashboard, role).await,
            json!({"can_write": can_write, "can_view_billing": can_view_billing, "can_share": can_write, "can_duplicate": can_write, "permissions_unavailable": false}),
            "{role}"
        );
    }
}

/// Allows reading, and cannot tell about anything else.
struct ReadOnlyLookup;

#[async_trait::async_trait]
impl anseo_core::access::AccessPolicy for ReadOnlyLookup {
    async fn authorize(
        &self,
        _ctx: &anseo_core::access::CallerContext,
        cap: &str,
    ) -> anseo_core::access::Decision {
        if cap == anseo_core::access::caps::ORG_READ {
            anseo_core::access::Decision::Allow { role: None }
        } else {
            anseo_core::access::Decision::Unavailable
        }
    }

    async fn can_access_brand(
        &self,
        _ctx: &anseo_core::access::CallerContext,
        _brand_id: Uuid,
    ) -> anseo_core::access::Decision {
        anseo_core::access::Decision::Unavailable
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn unknown_permissions_are_reported_as_false(pool: PgPool) {
    let org = seed(&pool).await;
    let dashboard = create(&app(&pool, org), json!({"name": "d"})).await;
    let app = router(
        state(&pool)
            .with_policy(Arc::new(ReadOnlyLookup))
            .with_caller_resolver(caller(org, None)),
    );
    assert_eq!(
        read_permissions(&app, &dashboard, "unavailable").await,
        json!({"can_write": false, "can_view_billing": false, "can_share": false, "can_duplicate": false, "permissions_unavailable": true})
    );
}

/// Allows everything except `failing`, which cannot be decided. Brand checks
/// answer with `brand`.
struct PartialLookup {
    failing: &'static [&'static str],
    brand: fn() -> anseo_core::access::Decision,
}

#[async_trait::async_trait]
impl anseo_core::access::AccessPolicy for PartialLookup {
    async fn authorize(
        &self,
        _ctx: &anseo_core::access::CallerContext,
        cap: &str,
    ) -> anseo_core::access::Decision {
        if self.failing.contains(&cap) {
            anseo_core::access::Decision::Unavailable
        } else {
            anseo_core::access::Decision::Allow { role: None }
        }
    }

    async fn can_access_brand(
        &self,
        _ctx: &anseo_core::access::CallerContext,
        _brand_id: Uuid,
    ) -> anseo_core::access::Decision {
        (self.brand)()
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unavailable_check_is_reported_apart_from_a_denial(pool: PgPool) {
    use anseo_core::access::{caps, Decision};

    let org = seed(&pool).await;
    let owner = app(&pool, org);
    let dashboard = create(&owner, json!({"name": "d"})).await;
    let (status, widget) = call(
        &owner,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(json!({"recipe_id": "provider_sov_comparison", "widget_type": "provider_bar"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{widget}");

    let allow: fn() -> Decision = || Decision::Allow { role: None };
    let unavailable: fn() -> Decision = || Decision::Unavailable;
    let deny: fn() -> Decision = || Decision::Deny {
        detail: "brand denied".into(),
    };
    for (who, failing, brand, can_share, can_duplicate, flagged) in [
        ("all decided", &[][..], allow, true, true, false),
        ("brand denied", &[][..], deny, false, true, false),
        ("brand unavailable", &[][..], unavailable, false, true, true),
        // Billing is also a recipe capability, so the grants lookup fails too.
        (
            "billing unavailable",
            &[caps::BILLING_READ][..],
            allow,
            false,
            false,
            true,
        ),
    ] {
        let app = router(
            state(&pool)
                .with_policy(Arc::new(PartialLookup { failing, brand }))
                .with_caller_resolver(caller(org, None)),
        );
        let permissions = read_permissions(&app, &dashboard, who).await;
        assert_eq!(permissions["can_share"], can_share, "{who}: {permissions}");
        assert_eq!(
            permissions["can_duplicate"], can_duplicate,
            "{who}: {permissions}"
        );
        assert_eq!(
            permissions["permissions_unavailable"], flagged,
            "{who}: {permissions}"
        );
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_api_key_holds_every_permission(pool: PgPool) {
    seed_project(&pool, None).await;
    let app = router(state(&pool));
    let dashboard = create(&app, json!({"name": "d"})).await;
    assert_eq!(
        read_permissions(&app, &dashboard, "api key").await,
        json!({"can_write": true, "can_view_billing": true, "can_share": true, "can_duplicate": true, "permissions_unavailable": false})
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_share_link_renders_the_global_filters_captured_at_creation(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    sqlx::query("UPDATE projects SET site_url = 'https://docs.example' WHERE id = $1")
        .bind(brand_uuid())
        .execute(&pool)
        .await
        .expect("site url");

    let dashboard = create(
        &app,
        json!({"name": "Filtered", "global_filters": {"domain": "docs.example", "window_days": 7}}),
    )
    .await;
    let (status, link) = call(&app, "POST", &url(&dashboard, "/share-links"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");
    let public = link["url"].as_str().expect("url").to_string();

    let snapshot: Option<Value> =
        sqlx::query_scalar("SELECT snapshot_global_filters FROM dashboard_share_links")
            .fetch_one(&pool)
            .await
            .expect("snapshot");
    assert_eq!(
        snapshot.as_ref().and_then(|v| v.get("domain")),
        Some(&json!("docs.example")),
        "{snapshot:?}"
    );

    let (status, body) = call(
        &app,
        "PATCH",
        &url(&dashboard, ""),
        Some(json!({"name": "Renamed", "global_filters": {"window_days": 30}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, shared) = send(&app, "GET", &public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_eq!(
        shared["global_filters"]["domain"], "docs.example",
        "{shared}"
    );
    assert_eq!(shared["global_filters"]["window_days"], 7, "{shared}");
    // Name and description stay live.
    assert_eq!(shared["name"], "Renamed", "{shared}");

    // A link created before snapshots existed does not disclose or apply the live domain.
    sqlx::query("UPDATE dashboard_share_links SET snapshot_global_filters = NULL")
        .execute(&pool)
        .await
        .expect("clear snapshot");
    let (status, body) = call(
        &app,
        "PATCH",
        &url(&dashboard, ""),
        Some(json!({"global_filters": {"domain": "docs.example", "window_days": 14}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, shared) = send(&app, "GET", &public, None, false).await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert!(
        shared["global_filters"].get("domain").is_none(),
        "legacy link must not fall back to the live domain: {shared}"
    );
    assert_eq!(shared["global_filters"]["window_days"], 14, "{shared}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn dashboard_error_bodies_include_every_error_schema_field(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", true).await;
    let viewer = member_app(&pool, org, "viewer", true).await;
    let dashboard = create(&owner, json!({"name": "errors"})).await;

    let (status, bad) = call(
        &owner,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi", "params": {"window_days": 999}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    assert_eq!(bad["error"], "invalid_parameters", "{bad}");
    assert!(
        bad["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{bad}"
    );

    let (status, denied) = call(
        &operator,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(credit_widget()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["error"], "auth_forbidden", "{denied}");
    assert!(
        denied["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{denied}"
    );
    assert!(denied["detail"].as_str().is_some(), "{denied}");

    let (status, viewer_denied) = call(
        &viewer,
        "POST",
        "/api/v1/dashboards",
        Some(json!({"name": "no"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{viewer_denied}");
    assert_eq!(viewer_denied["error"], "auth_forbidden", "{viewer_denied}");
    assert!(
        viewer_denied["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "{viewer_denied}"
    );
    assert!(
        viewer_denied["detail"].as_str().is_some(),
        "{viewer_denied}"
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn share_and_duplicate_flags_follow_widget_capabilities(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", true).await;
    let dashboard = create(&owner, json!({"name": "credits"})).await;
    let (status, widget) = call(
        &owner,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(credit_widget()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{widget}");

    let owner_permissions = read_permissions(&owner, &dashboard, "owner").await;
    assert_eq!(owner_permissions["can_share"], true, "{owner_permissions}");
    assert_eq!(
        owner_permissions["can_duplicate"], true,
        "{owner_permissions}"
    );

    let operator_permissions = read_permissions(&operator, &dashboard, "operator").await;
    assert_eq!(
        operator_permissions["can_write"], true,
        "{operator_permissions}"
    );
    assert_eq!(
        operator_permissions["can_view_billing"], false,
        "{operator_permissions}"
    );
    assert_eq!(
        operator_permissions["can_share"], false,
        "{operator_permissions}"
    );
    assert_eq!(
        operator_permissions["can_duplicate"], false,
        "{operator_permissions}"
    );

    let (status, denied) = call(
        &operator,
        "POST",
        &url(&dashboard, "/share-links"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    let (status, denied) = call(&operator, "POST", &url(&dashboard, "/duplicate"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn data_filter_override_is_validated_and_not_persisted(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(
        &app,
        json!({"name": "filters", "global_filters": {"window_days": 30}}),
    )
    .await;

    let (status, data) = call(
        &app,
        "GET",
        &format!("{}?window_days=7", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_eq!(data["global_filters"]["window_days"], 7, "{data}");

    let (status, saved) = call(&app, "GET", &url(&dashboard, ""), None).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["global_filters"]["window_days"], 30, "{saved}");

    let (status, bad) = call(
        &app,
        "GET",
        &format!("{}?window_days=999", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    let (status, unknown) = call(
        &app,
        "GET",
        &format!("{}?surprise=1", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{unknown}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn invalid_path_parameters_return_documented_json(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let (status, _, body) = send(&app, "GET", "/api/v1/dashboards/%FF", None, true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().is_some(), "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{body}"
    );

    let (status, headers, body) =
        send(&app, "GET", "/api/v1/shared/dashboards/%FF", None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body["error"].as_str().is_some(), "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{body}"
    );
    assert_share_headers(&headers);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn run_recipe_invalid_path_matches_parameter_error_schema(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let (status, _, body) = send(
        &app,
        "POST",
        "/api/v1/analytics/recipes/%FF/run",
        Some(json!({"parameters": {}})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_parameters", "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{body}"
    );
    for field in ["missing_parameters", "unused_parameters", "type_mismatches"] {
        assert!(body[field].as_array().is_some(), "{field}: {body}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn oversized_dashboard_bodies_return_documented_error_json(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let viewer = member_app(&pool, org, "viewer", true).await;
    let dashboard = create(&owner, json!({"name": "limits"})).await;
    let huge = "x".repeat(3 * 1024 * 1024);
    let payload = format!("{{\"name\":\"{huge}\"}}");
    let routes = [
        ("POST", "/api/v1/dashboards".to_string()),
        ("PATCH", url(&dashboard, "")),
        ("POST", url(&dashboard, "/widgets")),
        ("PUT", url(&dashboard, "/layout")),
        ("POST", url(&dashboard, "/share-links")),
    ];
    for (method, uri) in routes {
        let request = Request::builder()
            .method(method)
            .uri(&uri)
            .header("x-anseo-api-key", org_admin::PROJECT_KEY)
            .header("x-anseo-project", BRAND)
            .header("content-type", "application/json")
            .body(Body::from(payload.clone()))
            .expect("request");
        let response = owner.clone().oneshot(request).await.expect("infallible");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(
            status,
            StatusCode::PAYLOAD_TOO_LARGE,
            "{method} {uri}: {body}"
        );
        assert_eq!(body["error"], "payload_too_large", "{body}");
        assert!(
            body["message"].as_str().is_some_and(|m| !m.is_empty()),
            "{body}"
        );
    }

    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/dashboards")
        .header("x-anseo-api-key", org_admin::PROJECT_KEY)
        .header("x-anseo-project", BRAND)
        .header("content-type", "application/json")
        .body(Body::from(payload))
        .expect("request");
    let response = viewer.oneshot(request).await.expect("infallible");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], "auth_forbidden", "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn nul_characters_in_dashboard_text_are_rejected(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let (status, body) = call(
        &owner,
        "POST",
        "/api/v1/dashboards",
        Some(json!({"name": "a\u{0}b"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_request", "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{body}"
    );

    let dashboard = create(&owner, json!({"name": "nul"})).await;
    let (status, body) = call(
        &owner,
        "PATCH",
        &url(&dashboard, ""),
        Some(json!({"description": "bad\u{0}text"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_request", "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn share_flag_is_false_without_a_widget_brand_grant(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", false).await;
    let dashboard = create(&owner, json!({"name": "brand"})).await;
    let (status, widget) = call(
        &owner,
        "POST",
        &url(&dashboard, "/widgets"),
        Some(json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{widget}");

    let permissions = read_permissions(&operator, &dashboard, "operator without brand").await;
    assert_eq!(permissions["can_write"], true, "{permissions}");
    assert_eq!(permissions["can_share"], false, "{permissions}");
    assert_eq!(permissions["can_duplicate"], true, "{permissions}");

    let (status, denied) = call(
        &operator,
        "POST",
        &url(&dashboard, "/share-links"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["error"], "brand_forbidden", "{denied}");

    let (status, copy) = call(&operator, "POST", &url(&dashboard, "/duplicate"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{copy}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn unregistered_widget_brand_gates_share_but_not_duplicate(pool: PgPool) {
    let org = seed(&pool).await;
    let owner = member_app(&pool, org, "owner", false).await;
    let operator = member_app(&pool, org, "operator", false).await;
    let dashboard = create(&owner, json!({"template_id": "multi_llm_sov"})).await;
    let widgets = dashboard["widgets"].as_array().expect("widgets");
    let kept = widgets
        .iter()
        .find(|w| w["recipe_id"] == "provider_sov_trend")
        .expect("trend widget");
    retire_widget(&pool, id(kept)).await;
    for widget in widgets
        .iter()
        .filter(|w| w["recipe_id"] != "provider_sov_trend")
    {
        let (status, body) = call(
            &owner,
            "DELETE",
            &url(&dashboard, &format!("/widgets/{}", id(widget))),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let (_, remaining) = call(&owner, "GET", &url(&dashboard, ""), None).await;
    let remaining = remaining["widgets"].as_array().expect("widgets");
    assert_eq!(remaining.len(), 1);
    let brand = remaining[0]["params"]["brand_id"].clone();
    assert!(brand.is_string(), "{remaining:?}");

    let owner_permissions = read_permissions(&owner, &dashboard, "owner").await;
    assert_eq!(owner_permissions["can_share"], true, "{owner_permissions}");
    assert_eq!(
        owner_permissions["can_duplicate"], true,
        "{owner_permissions}"
    );

    let permissions = read_permissions(&operator, &dashboard, "operator without brand").await;
    assert_eq!(permissions["can_share"], false, "{permissions}");
    assert_eq!(permissions["can_duplicate"], true, "{permissions}");

    let (status, denied) = call(
        &operator,
        "POST",
        &url(&dashboard, "/share-links"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["error"], "brand_forbidden", "{denied}");

    let (status, copy) = call(&operator, "POST", &url(&dashboard, "/duplicate"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{copy}");
    assert_eq!(copy["widgets"][0]["params"]["brand_id"], brand, "{copy}");
    assert_eq!(copy["permissions"]["can_share"], false, "{copy}");
    assert_eq!(copy["permissions"]["can_duplicate"], true, "{copy}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn session_override_accepts_only_previous_period_or_no_comparison(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(&app, json!({"name": "compare"})).await;
    for compare in ["previous_period", "none"] {
        let (status, body) = call(
            &app,
            "GET",
            &url(
                &dashboard,
                &format!("/data?override=true&compare={compare}"),
            ),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["compare"]["requested"], compare, "{body}");
        assert_eq!(body["compare"]["applied"], compare, "{body}");
    }
    for compare in ["previous_year", "forever"] {
        let (status, body) = call(
            &app,
            "GET",
            &url(
                &dashboard,
                &format!("/data?override=true&compare={compare}"),
            ),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "invalid_global_filters", "{body}");
        assert!(body["message"].is_string(), "{body}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn empty_session_override_clears_saved_filters_and_is_not_persisted(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let dashboard = create(
        &app,
        json!({"name": "filters", "global_filters": {"window_days": 7}}),
    )
    .await;

    let (status, saved) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["global_filters"]["window_days"], 7, "{saved}");

    let (status, cleared) = call(
        &app,
        "GET",
        &format!("{}?override=true", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(
        cleared["global_filters"].get("window_days").is_none(),
        "{cleared}"
    );

    let (status, partial) = call(
        &app,
        "GET",
        &format!("{}?override=true&window_days=30", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{partial}");
    assert_eq!(partial["global_filters"]["window_days"], 30, "{partial}");

    let (status, after) = call(&app, "GET", &url(&dashboard, ""), None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["global_filters"]["window_days"], 7, "{after}");

    let (status, bad) = call(
        &app,
        "GET",
        &format!("{}?override=no", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    assert_eq!(bad["error"], "invalid_global_filters", "{bad}");
    assert!(
        bad["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{bad}"
    );

    let (status, disabled) = call(
        &app,
        "GET",
        &format!("{}?override=false", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    assert_eq!(disabled["global_filters"]["window_days"], 7, "{disabled}");

    let (status, conflict) = call(
        &app,
        "GET",
        &format!("{}?override=false&window_days=30", url(&dashboard, "/data")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{conflict}");
    assert_eq!(conflict["error"], "invalid_global_filters", "{conflict}");
}

// ---------------------------------------------------------------------------
// Story 69.5 — share-of-voice trend and apex / www parity
// ---------------------------------------------------------------------------

const TREND: &str = "provider_sov_trend";
const PARITY: &str = "apex_www_parity_evidence";

/// Widgets of dashboards instantiated while the two recipes were unregistered
/// hold recipe version 1, a window and the brand. They render without changes.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn template_widgets_stored_before_the_recipes_existed_render_data(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(&pool, org);
    let prompt: Uuid = sqlx::query_scalar(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'best-tools', 'best tools?', $3) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(brand_uuid())
    .bind(org)
    .fetch_one(&pool)
    .await
    .expect("prompt");
    seed_run(&pool, org, prompt, 1, 3).await;
    // In the previous 30-day period, so the trend has a comparison.
    seed_run(&pool, org, prompt, 35, 1).await;
    sqlx::query(
        "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, report, \
         org_id) VALUES ($1, $2, 'https://docs.example', 50, 1, '{}'::jsonb, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(brand_uuid())
    .bind(org)
    .execute(&pool)
    .await
    .expect("audit");

    for (template, recipe, days) in [
        ("multi_llm_sov", TREND, 30),
        ("technical_readiness_apex_parity", PARITY, 90),
    ] {
        let dashboard = create(&app, json!({"template_id": template})).await;
        // The stored shape of the earlier release, written directly.
        let updated = sqlx::query(
            "UPDATE dashboard_widgets SET recipe_version = 1, \
             params = jsonb_build_object('window_days', $3::int, 'brand_id', $4::text) \
             WHERE dashboard_id = $1::uuid AND recipe_id = $2",
        )
        .bind(id(&dashboard))
        .bind(recipe)
        .bind(days)
        .bind(brand_uuid().to_string())
        .execute(&pool)
        .await
        .expect("legacy widget");
        assert_eq!(updated.rows_affected(), 1, "{recipe}");

        let (status, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
        assert_eq!(status, StatusCode::OK, "{data}");
        let spec = &data["widgets"]
            .as_array()
            .expect("data")
            .iter()
            .find(|w| w["widget"]["recipe_id"] == recipe)
            .expect("widget")["widget"];
        assert_eq!(spec["status"], "ok", "{spec}");
        assert_eq!(spec["recipe_version"], 1);
        if recipe == TREND {
            assert_eq!(
                spec["table"]["rows"],
                json!([["openai", 1, 1, 1, 100.0]]),
                "{spec}"
            );
            assert_eq!(spec["kpi_summary"][0]["delta"].as_f64(), Some(0.0));
            let filters = json!({"global_filters": {"compare": "none"}});
            let (status, body) = call(&app, "PATCH", &url(&dashboard, ""), Some(filters)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let (_, data) = call(&app, "GET", &url(&dashboard, "/data"), None).await;
            let uncompared = &data["widgets"]
                .as_array()
                .expect("data")
                .iter()
                .find(|w| w["widget"]["recipe_id"] == TREND)
                .expect("widget")["widget"];
            assert_eq!(uncompared["kpi_summary"][0]["delta"], Value::Null);
            assert_eq!(uncompared["series"], spec["series"]);
        } else {
            assert_eq!(spec["table"]["rows"][0][0], "docs.example", "{spec}");
            assert_eq!(spec["table"]["rows"][0][7], 4, "{spec}");
        }
    }
}

/// Run a recipe with its defaults. The run route takes only a JSON content type.
async fn run_analytics_recipe(app: &Router, recipe: &str) -> (StatusCode, Value) {
    let request = Request::post(format!("/v1/analytics/recipes/{recipe}/run"))
        .header("x-anseo-api-key", org_admin::PROJECT_KEY)
        .header("x-anseo-project", BRAND)
        .header("content-type", "application/json")
        .body(Body::from(json!({"parameters": {}}).to_string()))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("infallible");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn trend_and_parity_runs_need_a_brand_grant(pool: PgPool) {
    let org = seed(&pool).await;
    for role in ["operator", "viewer"] {
        let granted = member_app(&pool, org, role, true).await;
        let ungranted = member_app(&pool, org, role, false).await;
        for recipe in [TREND, PARITY] {
            let (status, answer) = run_analytics_recipe(&granted, recipe).await;
            assert_eq!(status, StatusCode::OK, "{role} {recipe}: {answer}");
            assert_eq!(answer["recipe_id"], recipe);
            let (status, answer) = run_analytics_recipe(&ungranted, recipe).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{role} {recipe}: {answer}");
            assert_eq!(answer["error"], "brand_forbidden", "{role} {recipe}");
        }
    }
}
