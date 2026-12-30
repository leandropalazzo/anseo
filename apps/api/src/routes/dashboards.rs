//! Story 69.2 — Citation Intelligence custom dashboards.
//!
//! Authenticated, organization-scoped routes (also under `/api/v1`):
//!   GET|POST        /dashboards
//!   GET|PATCH|DELETE /dashboards/:id
//!   POST            /dashboards/:id/{duplicate,pin,unpin}
//!   POST            /dashboards/:id/widgets
//!   PATCH|DELETE    /dashboards/:id/widgets/:widget_id
//!   PUT             /dashboards/:id/layout
//!   GET             /dashboards/:id/data
//!   GET|POST        /dashboards/:id/share-links
//!   DELETE          /dashboards/:id/share-links/:link_id
//!   GET             /dashboard-templates
//! Public: GET /shared/dashboards/:token, rate limited per link and per
//! organization before any widget renders.
//!
//! Reads require `org:read` (all five roles). Writes require `project:update`:
//! Owner, Admin and Operator; Billing and Viewer get 403. Capabilities are
//! enforced inside each handler. A non-UTF-8 path id is rejected with 400
//! before that check, so it does not become 403.
//!
//! A brand-scoped widget stores its `brand_id`, so it renders the same brand
//! for every reader, including a share link that has no project header. The
//! writer must be able to see that brand when the widget is bound, and each reader of `/data` is
//! checked again. Duplicating a dashboard copies stored bindings without a
//! new brand check; `/data` and share-link creation still check the grant.
//!
//! A recipe's `required_capability` is checked on top of that: when a widget is
//! bound or copied, when a dashboard is shared, and each time it is rendered.
//!
//! Creating a share link stores, from the dashboard under its row lock: the
//! capabilities its widgets require, the ids of those capability-gated
//! widgets, its brands, and its global filters. The shared view then renders
//! as follows:
//! - A capability-gated widget renders only when its id was stored and its
//!   capability is among the stored ones. Otherwise, for example when it was
//!   added later, it is withheld with `billing_forbidden` even if the link
//!   holds that capability.
//! - A brand-scoped widget on a brand outside the stored brands is withheld
//!   with `brand_forbidden`. Any other widget added later renders.
//! - The stored global filters apply. A link with no stored filters uses the
//!   live filters without `domain`.
//! - A withheld widget returns `title: null`, `options: {}` and `widget: null`.

use anseo_analytics::semantic::catalog::Recipe;
use anseo_analytics::semantic::widget::{
    Axes, Axis, Freshness, Lineage, Provenance, Table, WIDGET_SPEC_VERSION,
};
use anseo_analytics::semantic::{
    self, Catalog, PreflightReport, RecipeError, RunContext, Status, WidgetSpec,
};
use anseo_core::access::{caps, CallerContext, Decision};
use anseo_storage::repositories::dashboards::{
    DashboardError, DashboardPatch, DashboardRow, NewDashboard, NewShareLink, ShareLinkRow,
    WidgetPatch, WidgetPosition, WidgetRow, WidgetValues,
};
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{Extension, Path, RawQuery, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::dashboards::binding::{self, Compare, GlobalFilters};
use crate::dashboards::templates::{self, Template, TemplateWidget, TEMPLATES};
use crate::extractors::ProjectScope;
use crate::key_limit::{key_forbidden, names_domain, KeyLimit};
use crate::middleware::auth::AuthenticatedProject;
use crate::middleware::authz::{enforce_capability, RequiredCapability};
use crate::recipe_access::{enforce_recipe, forbidden, granted_capabilities};
use crate::AppState;

const READ: &str = caps::ORG_READ;
const WRITE: &str = caps::PROJECT_UPDATE;

const DEFAULT_SHARE_DAYS: i64 = 7;
const MAX_SHARE_DAYS: i64 = 30;
const TOKEN_BYTES: usize = 32;

type Caller = Option<Extension<CallerContext>>;
type Key = Option<Extension<AuthenticatedProject>>;
type Reply = Result<Response, Response>;

pub fn router() -> Router<AppState> {
    let read = || Extension(RequiredCapability(READ));
    let write = || Extension(RequiredCapability(WRITE));
    Router::new()
        .route("/dashboards", get(list).route_layer(read()))
        .route("/dashboards", post(create).route_layer(write()))
        .route("/dashboards/:id", get(read_one).route_layer(read()))
        .route("/dashboards/:id", patch(update).route_layer(write()))
        .route("/dashboards/:id", delete(remove).route_layer(write()))
        .route(
            "/dashboards/:id/duplicate",
            post(duplicate).route_layer(write()),
        )
        .route("/dashboards/:id/pin", post(pin).route_layer(write()))
        .route("/dashboards/:id/unpin", post(unpin).route_layer(write()))
        .route(
            "/dashboards/:id/widgets",
            post(add_widget).route_layer(write()),
        )
        .route(
            "/dashboards/:id/widgets/:widget_id",
            patch(update_widget).route_layer(write()),
        )
        .route(
            "/dashboards/:id/widgets/:widget_id",
            delete(remove_widget).route_layer(write()),
        )
        .route("/dashboards/:id/layout", put(layout).route_layer(write()))
        .route("/dashboards/:id/data", get(data).route_layer(read()))
        .route(
            "/dashboards/:id/share-links",
            get(list_share_links).route_layer(read()),
        )
        .route(
            "/dashboards/:id/share-links",
            post(create_share_link).route_layer(write()),
        )
        .route(
            "/dashboards/:id/share-links/:link_id",
            delete(revoke_share_link).route_layer(write()),
        )
        .route(
            "/dashboard-templates",
            get(list_templates).route_layer(read()),
        )
}

/// The unauthenticated read-only view. The token is the only authority.
pub fn public_router() -> Router<AppState> {
    Router::new().route(
        "/shared/dashboards/:token",
        // `layer`, not `route_layer`: the 405 response carries the headers too.
        get(shared).layer(axum::middleware::from_fn(share_headers)),
    )
}

async fn share_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": code, "message": message}))).into_response()
}

fn invalid(code: &str, message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, code, message)
}

fn internal(context: &'static str, e: impl std::fmt::Display) -> Response {
    tracing::error!(event = "dashboards.internal_error", context, error = %e);
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "the request could not be completed",
    )
}

fn not_found() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "dashboard_not_found",
        "dashboard not found",
    )
}

fn widget_not_found() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "widget_not_found",
        "widget not found",
    )
}

fn brand_not_found() -> Response {
    error(StatusCode::NOT_FOUND, "brand_not_found", "brand not found")
}

fn brand_unavailable() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "service_unavailable",
        "brand access could not be checked",
    )
}

fn storage_error(e: DashboardError) -> Response {
    match e {
        DashboardError::NotFound => not_found(),
        DashboardError::WidgetNotFound => widget_not_found(),
        DashboardError::DashboardLimit => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "dashboard_limit_exceeded",
            "an organization can hold at most 100 dashboards",
        ),
        DashboardError::WidgetLimit => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "widget_limit_exceeded",
            "a dashboard can hold at most 40 widgets",
        ),
        DashboardError::CapabilityForbidden => forbidden(
            "the dashboard includes a widget this operator is not permitted to copy or share",
        ),
        DashboardError::Database(e) => internal("storage", e),
    }
}

fn parameter_error(report: PreflightReport) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "invalid_parameters",
            "message": "invalid parameters",
            "missing_parameters": report.missing_parameters,
            "unused_parameters": report.unused_parameters,
            "type_mismatches": report.type_mismatches,
        })),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Request context and bodies
// ---------------------------------------------------------------------------

struct Actor {
    org_id: Uuid,
    operator_id: Option<Uuid>,
    caller: Option<CallerContext>,
}

/// Authenticate, check the capability, then find the organization.
async fn authorize(
    state: &AppState,
    caller: Caller,
    key: Key,
    cap: &str,
) -> Result<Actor, Response> {
    let caller = caller.map(|c| c.0);
    let key_project = key.map(|Extension(AuthenticatedProject(p))| project_uuid(p));
    if caller.is_none() && key_project.is_none() {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "auth_required",
            "an API key is required",
        ));
    }
    enforce_capability(state, caller, cap).await?;
    let org_id = match (caller, key_project) {
        (Some(ctx), _) => ctx.org_id,
        (None, Some(project)) => state
            .storage
            .dashboards()
            .project_org(project)
            .await
            .map_err(|e| internal("org_lookup", e))?
            .ok_or_else(|| {
                error(
                    StatusCode::NOT_FOUND,
                    "project_not_found",
                    "project not found",
                )
            })?,
        (None, None) => return Err(internal("authorize", "no organization")),
    };
    Ok(Actor {
        org_id,
        operator_id: caller.and_then(|c| c.operator_id),
        caller,
    })
}

fn project_uuid(id: anseo_core::ProjectId) -> Uuid {
    Uuid::from_bytes(id.into_ulid().to_bytes())
}

fn parse_id(raw: &str, missing: fn() -> Response) -> Result<Uuid, Response> {
    Uuid::parse_str(raw).map_err(|_| missing())
}

fn read_body(body: Result<Bytes, BytesRejection>) -> Result<Bytes, Response> {
    body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "the request body exceeds the size limit",
            )
        } else {
            invalid("invalid_request", "the request body could not be read")
        }
    })
}

fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(contains_nul),
        Value::Object(map) => map
            .iter()
            .any(|(key, item)| key.contains('\0') || contains_nul(item)),
        _ => false,
    }
}

/// Parse a JSON body, rejecting NUL characters and then SQL-carrying fields.
fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| invalid("invalid_request", "expected a JSON body"))?;
    if contains_nul(&value) {
        return Err(invalid(
            "invalid_request",
            "text fields must not contain NUL characters",
        ));
    }
    if binding::carries_sql(&value) {
        return Err(invalid(
            "sql_not_allowed",
            "`sql`, `query` and `raw_query` fields are not accepted",
        ));
    }
    serde_json::from_value(value).map_err(|_| {
        invalid(
            "invalid_request",
            "the body does not match the documented shape",
        )
    })
}

/// Distinguishes an absent field from an explicit `null`.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn catalog() -> Result<&'static Catalog, Response> {
    semantic::catalog().map_err(|e| internal("catalog", e))
}

fn check_name(raw: &str) -> Result<String, Response> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(invalid("invalid_name", "name must be 1 to 120 characters"));
    }
    Ok(name.to_string())
}

fn check_description(description: Option<String>) -> Result<Option<String>, Response> {
    if description
        .as_ref()
        .is_some_and(|d| d.chars().count() > 1000)
    {
        return Err(invalid(
            "invalid_description",
            "description must be at most 1000 characters",
        ));
    }
    Ok(description)
}

fn check_title(title: Option<String>) -> Result<Option<String>, Response> {
    if title.as_ref().is_some_and(|t| t.chars().count() > 120) {
        return Err(invalid(
            "invalid_title",
            "title must be at most 120 characters",
        ));
    }
    Ok(title)
}

fn check_widget_type(widget_type: &str) -> Result<(), Response> {
    if !binding::WIDGET_TYPES.contains(&widget_type) {
        return Err(invalid("invalid_widget_type", "unknown widget_type"));
    }
    Ok(())
}

fn check_position(x: i32, y: i32, w: i32, h: i32) -> Result<(), Response> {
    if !binding::valid_position(x, y, w, h) {
        return Err(invalid(
            "invalid_position",
            "position must satisfy x >= 0, w >= 1, x + w <= 12, 0 <= y <= 10000, 1 <= h <= 24",
        ));
    }
    Ok(())
}

fn check_options(options: &Value) -> Result<(), Response> {
    if !binding::valid_options(options) {
        return Err(invalid(
            "invalid_options",
            "options must be a JSON object of at most 8 KiB",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Hosted API keys (Story 70.3)
// ---------------------------------------------------------------------------

/// Whether a dashboard belongs to the hosted API key's project. Dashboards are
/// organization-wide, so a key sees only those with at least one widget whose
/// every widget reads its project. A dashboard without widgets belongs to no
/// project. Always true for other callers.
fn within_key_project<'a>(
    limit: KeyLimit,
    catalog: &Catalog,
    global_filters: &Value,
    widgets: impl IntoIterator<Item = (&'a str, &'a Value)>,
) -> bool {
    let project = match limit {
        KeyLimit::Unlimited => return true,
        KeyLimit::Project(project) => project,
        KeyLimit::Unbound => return false,
    };
    let mut widgets = widgets.into_iter().peekable();
    !names_domain(global_filters)
        && widgets.peek().is_some()
        && widgets.all(|(recipe_id, params)| {
            !names_domain(params)
                && params
                    .get("brand_id")
                    .and_then(Value::as_str)
                    .and_then(semantic::params::parse_id)
                    == Some(project)
                && catalog.recipe(recipe_id).is_none_or(|r| r.brand_scoped)
        })
}

/// The dashboard named in the path. A hosted API key that may not see it gets
/// the `404` of a dashboard that does not exist.
async fn dashboard_id(state: &AppState, actor: &Actor, raw: &str) -> Result<Uuid, Response> {
    let id = parse_id(raw, not_found)?;
    let limit = KeyLimit::of(state, actor.caller);
    if !limit.is_limited() {
        return Ok(id);
    }
    let (dashboard, widgets) = state
        .storage
        .dashboards()
        .get(actor.org_id, id)
        .await
        .map_err(storage_error)?;
    let bound = widgets.iter().map(|w| (w.recipe_id.as_str(), &w.params));
    if within_key_project(limit, catalog()?, &dashboard.global_filters, bound) {
        Ok(id)
    } else {
        Err(not_found())
    }
}

// ---------------------------------------------------------------------------
// Governed checks that need the database
// ---------------------------------------------------------------------------

/// The same ownership query the recipe engine runs.
async fn owned(
    state: &AppState,
    org_id: Uuid,
    template: &str,
    value: Owned<'_>,
) -> Result<bool, Response> {
    let sql = catalog()?
        .template(template)
        .ok_or_else(|| internal("catalog", "missing ownership template"))?;
    let mut tx =
        semantic::guarded_transaction(&state.storage, org_id, state.analytics_agent.engine)
            .await
            .map_err(|e| internal("ownership", e))?;
    let query = sqlx::query(sql);
    let query = match value {
        Owned::Brand(brand) => query.bind(brand).bind(org_id),
        Owned::Domain(domain) => query.bind(org_id).bind(domain),
    };
    let row = query
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| internal("ownership", e))?;
    Ok(row.is_some())
}

enum Owned<'a> {
    Brand(Uuid),
    Domain(&'a str),
}

async fn brand_decision(state: &AppState, caller: Option<CallerContext>, brand: Uuid) -> Decision {
    match caller {
        None => Decision::Allow { role: None },
        Some(ctx) => state.brand_access(&ctx, brand).await,
    }
}

async fn check_filters(
    state: &AppState,
    org_id: Uuid,
    limit: KeyLimit,
    value: Option<Value>,
) -> Result<Value, Response> {
    let filters: GlobalFilters = match value {
        None | Some(Value::Null) => GlobalFilters::default(),
        Some(value) => serde_json::from_value(value)
            .map_err(|_| invalid("invalid_global_filters", "unknown filter or wrong type"))?,
    };
    let filters = filters.validated(catalog()?).map_err(parameter_error)?;
    if let Some(domain) = &filters.domain {
        // A domain belongs to the organization, not to one project.
        if limit.is_limited() {
            return Err(key_forbidden());
        }
        if !owned(
            state,
            org_id,
            "shared.domain_ownership",
            Owned::Domain(domain),
        )
        .await?
        {
            return Err(error(
                StatusCode::NOT_FOUND,
                "domain_not_found",
                "domain not found",
            ));
        }
    }
    serde_json::to_value(filters).map_err(|e| internal("filters", e))
}

/// Store the project brand on a template widget whose recipe is not registered,
/// so a later brand-scoped registration still has a brand to render.
async fn pin_unregistered_brand(
    state: &AppState,
    actor: &Actor,
    parameters: Value,
    brand: Uuid,
) -> Result<Value, Response> {
    if !owned(
        state,
        actor.org_id,
        "shared.brand_ownership",
        Owned::Brand(brand),
    )
    .await?
    {
        return Err(brand_not_found());
    }
    match brand_decision(state, actor.caller, brand).await {
        Decision::Allow { .. } => {}
        Decision::Unavailable => return Err(brand_unavailable()),
        Decision::Deny { .. } => return Err(brand_not_found()),
    }
    let mut object = match parameters {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    object.insert("brand_id".into(), brand.to_string().into());
    Ok(Value::Object(object))
}

/// Validate a binding and pin its brand. Returns the parameters to store.
async fn bind_params(
    state: &AppState,
    actor: &Actor,
    recipe: &Recipe,
    parameters: Value,
    default_brand: Uuid,
) -> Result<Value, Response> {
    enforce_recipe(state, actor.caller, recipe).await?;
    if names_domain(&parameters) && KeyLimit::of(state, actor.caller).is_limited() {
        return Err(key_forbidden());
    }
    let validated =
        binding::check_params(catalog()?, recipe, &parameters).map_err(parameter_error)?;
    let mut object = match parameters {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    object.retain(|_, v| !v.is_null());
    if recipe.brand_scoped {
        let brand = validated.brand_id.unwrap_or(default_brand);
        if !owned(
            state,
            actor.org_id,
            "shared.brand_ownership",
            Owned::Brand(brand),
        )
        .await?
        {
            return Err(brand_not_found());
        }
        match brand_decision(state, actor.caller, brand).await {
            Decision::Allow { .. } => {}
            Decision::Unavailable => return Err(brand_unavailable()),
            Decision::Deny { .. } => return Err(brand_not_found()),
        }
        object.insert("brand_id".into(), brand.to_string().into());
    }
    Ok(Value::Object(object))
}

// ---------------------------------------------------------------------------
// Response shapes (`org_id` is never serialized)
// ---------------------------------------------------------------------------

fn dashboard_summary(d: &DashboardRow) -> Value {
    json!({
        "id": d.id,
        "name": d.name,
        "description": d.description,
        "template_id": d.template_id,
        "global_filters": d.global_filters,
        "is_pinned": d.is_pinned,
        "pinned_at": d.pinned_at,
        "created_by": d.created_by,
        "updated_by": d.updated_by,
        "created_at": d.created_at,
        "updated_at": d.updated_at,
    })
}

fn widget_json(w: &WidgetRow) -> Value {
    json!({
        "id": w.id,
        "recipe_id": w.recipe_id,
        "recipe_version": w.recipe_version,
        "params": w.params,
        "widget_type": w.widget_type,
        "title": w.title,
        "x": w.x,
        "y": w.y,
        "w": w.w,
        "h": w.h,
        "options": w.options,
        "created_at": w.created_at,
        "updated_at": w.updated_at,
    })
}

/// What the caller may do, so a client never has to guess it from a role
/// name. Same policy call as enforcement; anything but an explicit allow is
/// reported as `false`. Without a caller context (self-host single-tenant)
/// every capability is held.
struct CallerPermissions {
    can_write: bool,
    can_view_billing: bool,
    /// A check could not be completed, so a `false` above may not be a denial.
    unavailable: bool,
}

async fn caller_permissions(state: &AppState, caller: Option<CallerContext>) -> CallerPermissions {
    let Some(ctx) = caller else {
        return CallerPermissions {
            can_write: true,
            can_view_billing: true,
            unavailable: false,
        };
    };
    let write = state.policy.authorize(&ctx, WRITE).await;
    let billing = state.policy.authorize(&ctx, caps::BILLING_READ).await;
    CallerPermissions {
        can_write: matches!(write, Decision::Allow { .. }),
        can_view_billing: matches!(billing, Decision::Allow { .. }),
        unavailable: matches!(write, Decision::Unavailable)
            || matches!(billing, Decision::Unavailable),
    }
}

async fn permissions_json(state: &AppState, caller: Option<CallerContext>) -> Value {
    let permissions = caller_permissions(state, caller).await;
    json!({
        "can_write": permissions.can_write,
        "can_view_billing": permissions.can_view_billing,
    })
}

struct CallerGrants {
    permissions: CallerPermissions,
    granted: Vec<String>,
    grants_known: bool,
}

async fn caller_grants(state: &AppState, caller: Option<CallerContext>) -> CallerGrants {
    let permissions = caller_permissions(state, caller).await;
    let granted = granted_capabilities(state, caller).await;
    CallerGrants {
        permissions,
        grants_known: granted.is_ok(),
        granted: granted.unwrap_or_default(),
    }
}

fn brand_ids_from_params<'a>(params: impl IntoIterator<Item = &'a Value>) -> Vec<Uuid> {
    let mut brands: Vec<Uuid> = params
        .into_iter()
        .filter_map(|params| {
            params
                .get("brand_id")
                .and_then(Value::as_str)
                .and_then(semantic::params::parse_id)
        })
        .collect();
    brands.sort();
    brands.dedup();
    brands
}

/// Caller permissions plus whether this dashboard can be shared or duplicated.
/// Duplicate matches the duplicate route: write access and every widget recipe
/// capability. Share also requires a brand grant for every widget brand, which
/// share-link creation checks and duplicate does not.
async fn dashboard_permissions(
    state: &AppState,
    caller: Option<CallerContext>,
    grants: &CallerGrants,
    recipe_ids: &[String],
    brands: &[Uuid],
    brand_cache: &mut std::collections::HashMap<Uuid, Option<bool>>,
) -> Result<Value, Response> {
    let catalog = catalog()?;
    let holds_widgets = grants.grants_known
        && recipe_ids
            .iter()
            .all(|recipe_id| may_hold(catalog, recipe_id, &grants.granted));
    let mut holds_brands = true;
    let mut unavailable = grants.permissions.unavailable || !grants.grants_known;
    for brand in brands {
        // `None` when the brand check could not be completed.
        let allowed = if let Some(allowed) = brand_cache.get(brand) {
            *allowed
        } else {
            let allowed = match brand_decision(state, caller, *brand).await {
                Decision::Allow { .. } => Some(true),
                Decision::Deny { .. } => Some(false),
                Decision::Unavailable => None,
            };
            brand_cache.insert(*brand, allowed);
            allowed
        };
        holds_brands &= allowed == Some(true);
        unavailable |= allowed.is_none();
    }
    let can_duplicate = grants.permissions.can_write && holds_widgets;
    // Sharing is refused to hosted API keys.
    let can_share = can_duplicate && holds_brands && !KeyLimit::of(state, caller).is_limited();
    Ok(json!({
        "can_write": grants.permissions.can_write,
        "can_view_billing": grants.permissions.can_view_billing,
        "can_share": can_share,
        "can_duplicate": can_duplicate,
        "permissions_unavailable": unavailable,
    }))
}

async fn dashboard_json(
    state: &AppState,
    caller: Option<CallerContext>,
    (row, widgets): &(DashboardRow, Vec<WidgetRow>),
) -> Result<Value, Response> {
    let mut out = dashboard_summary(row);
    out["widgets"] = widgets.iter().map(widget_json).collect();
    let recipe_ids: Vec<String> = widgets.iter().map(|w| w.recipe_id.clone()).collect();
    let brands = widget_brands(widgets);
    let grants = caller_grants(state, caller).await;
    let mut brand_cache = std::collections::HashMap::new();
    out["permissions"] = dashboard_permissions(
        state,
        caller,
        &grants,
        &recipe_ids,
        &brands,
        &mut brand_cache,
    )
    .await?;
    Ok(out)
}

fn share_link_json(link: &ShareLinkRow) -> Value {
    json!({
        "id": link.id,
        "expires_at": link.expires_at,
        "revoked_at": link.revoked_at,
        "created_by": link.created_by,
        "created_at": link.created_at,
        "active": link.active,
    })
}

fn ok(value: Value) -> Response {
    Json(value).into_response()
}

fn created(value: Value) -> Response {
    (StatusCode::CREATED, Json(value)).into_response()
}

// ---------------------------------------------------------------------------
// Dashboards
// ---------------------------------------------------------------------------

async fn list(State(state): State<AppState>, caller: Caller, key: Key) -> Reply {
    let actor = authorize(&state, caller, key, READ).await?;
    let rows = state
        .storage
        .dashboards()
        .list(actor.org_id)
        .await
        .map_err(storage_error)?;
    let recipes = state
        .storage
        .dashboards()
        .widget_recipes(actor.org_id)
        .await
        .map_err(storage_error)?;
    let grants = caller_grants(&state, actor.caller).await;
    let mut brand_cache = std::collections::HashMap::new();
    let mut dashboards = Vec::with_capacity(rows.len());
    let limit = KeyLimit::of(&state, actor.caller);
    for r in &rows {
        if limit.is_limited() {
            let bound = recipes
                .iter()
                .filter(|(dashboard_id, _, _)| *dashboard_id == r.dashboard.id)
                .map(|(_, recipe_id, params)| (recipe_id.as_str(), params));
            if !within_key_project(limit, catalog()?, &r.dashboard.global_filters, bound) {
                continue;
            }
        }
        let mut out = dashboard_summary(&r.dashboard);
        out["widget_count"] = r.widget_count.into();
        let recipe_ids: Vec<String> = recipes
            .iter()
            .filter(|(dashboard_id, _, _)| *dashboard_id == r.dashboard.id)
            .map(|(_, recipe_id, _)| recipe_id.clone())
            .collect();
        let brands = brand_ids_from_params(
            recipes
                .iter()
                .filter(|(dashboard_id, _, _)| *dashboard_id == r.dashboard.id)
                .map(|(_, _, params)| params),
        );
        out["permissions"] = dashboard_permissions(
            &state,
            actor.caller,
            &grants,
            &recipe_ids,
            &brands,
            &mut brand_cache,
        )
        .await?;
        dashboards.push(out);
    }
    let permissions = permissions_json(&state, actor.caller).await;
    Ok(ok(
        json!({ "dashboards": dashboards, "permissions": permissions }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    name: Option<String>,
    description: Option<String>,
    template_id: Option<String>,
    global_filters: Option<Value>,
}

async fn create(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    scope: ProjectScope,
    body: Result<Bytes, BytesRejection>,
) -> Reply {
    let actor = authorize(&state, caller, key, WRITE).await?;
    let body = read_body(body)?;
    let request: CreateRequest = parse(&body)?;
    let template: Option<&Template> = match &request.template_id {
        None => None,
        Some(id) => Some(
            templates::template(id)
                .ok_or_else(|| invalid("unknown_template", "unknown template_id"))?,
        ),
    };
    let name = match (&request.name, template) {
        (Some(name), _) => check_name(name)?,
        (None, Some(t)) => t.name.to_string(),
        (None, None) => return Err(invalid("invalid_name", "name is required")),
    };
    let description = check_description(
        request
            .description
            .or_else(|| template.map(|t| t.description.to_string())),
    )?;
    let limit = KeyLimit::of(&state, actor.caller);
    let global_filters = check_filters(&state, actor.org_id, limit, request.global_filters).await?;

    let granted = granted_capabilities(&state, actor.caller).await?;
    let mut widgets = Vec::new();
    for w in permitted_widgets(
        catalog()?,
        template.map_or(&[][..], |t| t.widgets),
        &granted,
    )
    .filter(|w| {
        !limit.is_limited()
            || catalog().is_ok_and(|c| c.recipe(w.recipe_id).is_none_or(|r| r.brand_scoped))
    }) {
        let params = json!({"window_days": w.window_days});
        // An unregistered recipe is stored as specified and renders
        // `source_unavailable`; there is nothing to validate it against.
        let (version, params) = match catalog()?.recipe(w.recipe_id) {
            Some(recipe) => (
                recipe.version,
                bind_params(&state, &actor, recipe, params, project_uuid(scope.id())).await?,
            ),
            None => (
                templates::UNREGISTERED_RECIPE_VERSION,
                pin_unregistered_brand(&state, &actor, params, project_uuid(scope.id())).await?,
            ),
        };
        let (x, y, width, height) = w.position;
        widgets.push(WidgetValues {
            recipe_id: w.recipe_id.to_string(),
            recipe_version: version as i32,
            params,
            widget_type: w.widget_type.to_string(),
            title: Some(w.title.to_string()),
            x,
            y,
            w: width,
            h: height,
            options: json!({}),
        });
    }

    // A dashboard without widgets would belong to no project.
    if limit.is_limited() && widgets.is_empty() {
        return Err(key_forbidden());
    }

    let dashboard = state
        .storage
        .dashboards()
        .create(
            actor.org_id,
            actor.operator_id,
            &NewDashboard {
                name,
                description,
                template_id: request.template_id,
                global_filters,
                widgets,
            },
        )
        .await
        .map_err(storage_error)?;
    Ok(created(
        dashboard_json(&state, actor.caller, &dashboard).await?,
    ))
}

/// The template widgets a holder of `granted` may instantiate. The others are
/// left out instead of failing the whole template.
fn permitted_widgets<'a>(
    catalog: &'a Catalog,
    widgets: &'a [TemplateWidget],
    granted: &'a [String],
) -> impl Iterator<Item = &'a TemplateWidget> {
    widgets
        .iter()
        .filter(|w| may_hold(catalog, w.recipe_id, granted))
}

/// Brand ids stored on the given widgets, sorted and deduplicated.
fn widget_brands(widgets: &[WidgetRow]) -> Vec<Uuid> {
    let mut brands: Vec<Uuid> = widgets
        .iter()
        .filter_map(|w| {
            w.params
                .get("brand_id")
                .and_then(Value::as_str)
                .and_then(semantic::params::parse_id)
        })
        .collect();
    brands.sort();
    brands.dedup();
    brands
}

/// `None` when the creator may not see some widget. Otherwise the declared
/// capabilities required by the widgets present now, limited to those the
/// creator holds.
fn pinned_capabilities(
    catalog: &Catalog,
    widgets: &[WidgetRow],
    granted: &[String],
) -> Option<Vec<String>> {
    if !widgets
        .iter()
        .all(|w| may_hold(catalog, &w.recipe_id, granted))
    {
        return None;
    }
    let mut pinned: Vec<String> = widgets
        .iter()
        .filter_map(|w| catalog.recipe(&w.recipe_id))
        .filter_map(|r| match r.gate() {
            semantic::Gate::Requires { declared, .. } => Some(declared.to_string()),
            _ => None,
        })
        .filter(|c| granted.contains(c))
        .collect();
    pinned.sort();
    pinned.dedup();
    Some(pinned)
}

/// The ids of the capability-gated widgets present now.
fn gated_widgets(catalog: &Catalog, widgets: &[WidgetRow]) -> Vec<Uuid> {
    widgets
        .iter()
        .filter(|w| {
            catalog
                .recipe(&w.recipe_id)
                .is_some_and(|r| matches!(r.gate(), semantic::Gate::Requires { .. }))
        })
        .map(|w| w.id)
        .collect()
}

/// Whether a widget bound to `recipe_id` is within `granted`. An unregistered
/// recipe has no data to protect; rendering checks again once it is registered.
fn may_hold(catalog: &Catalog, recipe_id: &str, granted: &[String]) -> bool {
    catalog
        .recipe(recipe_id)
        .is_none_or(|r| r.permitted_by(granted))
}

async fn read_one(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, READ).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let dashboard = state
        .storage
        .dashboards()
        .get(actor.org_id, id)
        .await
        .map_err(storage_error)?;
    Ok(ok(dashboard_json(&state, actor.caller, &dashboard).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRequest {
    name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    description: Option<Option<String>>,
    global_filters: Option<Value>,
}

async fn update(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let body = read_body(body)?;
    let request: UpdateRequest = parse(&body)?;
    let patch = DashboardPatch {
        name: request.name.as_deref().map(check_name).transpose()?,
        description: request.description.map(check_description).transpose()?,
        global_filters: match request.global_filters {
            None => None,
            Some(value) => {
                let limit = KeyLimit::of(&state, actor.caller);
                Some(check_filters(&state, actor.org_id, limit, Some(value)).await?)
            }
        },
    };
    let dashboard = state
        .storage
        .dashboards()
        .update(actor.org_id, actor.operator_id, id, &patch)
        .await
        .map_err(storage_error)?;
    Ok(ok(dashboard_json(&state, actor.caller, &dashboard).await?))
}

async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    state
        .storage
        .dashboards()
        .soft_delete(actor.org_id, actor.operator_id, id)
        .await
        .map_err(storage_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn duplicate(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let granted = granted_capabilities(&state, actor.caller).await?;
    let catalog = catalog()?;
    let dashboard = state
        .storage
        .dashboards()
        .duplicate(actor.org_id, actor.operator_id, id, |widgets| {
            widgets
                .iter()
                .all(|w| may_hold(catalog, &w.recipe_id, &granted))
        })
        .await
        .map_err(storage_error)?;
    Ok(created(
        dashboard_json(&state, actor.caller, &dashboard).await?,
    ))
}

async fn set_pinned(state: AppState, caller: Caller, key: Key, id: String, pinned: bool) -> Reply {
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let dashboard = state
        .storage
        .dashboards()
        .set_pinned(actor.org_id, actor.operator_id, id, pinned)
        .await
        .map_err(storage_error)?;
    Ok(ok(dashboard_json(&state, actor.caller, &dashboard).await?))
}

async fn pin(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    set_pinned(state, caller, key, id, true).await
}

async fn unpin(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    set_pinned(state, caller, key, id, false).await
}

// ---------------------------------------------------------------------------
// Widgets and layout
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WidgetRequest {
    recipe_id: String,
    recipe_version: Option<u32>,
    params: Option<Value>,
    widget_type: String,
    title: Option<String>,
    x: Option<i32>,
    y: Option<i32>,
    w: Option<i32>,
    h: Option<i32>,
    options: Option<Value>,
}

async fn add_widget(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    scope: ProjectScope,
    id: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let body = read_body(body)?;
    let request: WidgetRequest = parse(&body)?;
    let recipe = catalog()?
        .recipe(&request.recipe_id)
        .ok_or_else(|| invalid("unknown_recipe", "unknown recipe_id"))?;
    if request.recipe_version.is_some_and(|v| v != recipe.version) {
        return Err(invalid(
            "unknown_recipe_version",
            "recipe_version is not current",
        ));
    }
    check_widget_type(&request.widget_type)?;
    let title = check_title(request.title)?;
    let options = request.options.unwrap_or_else(|| json!({}));
    check_options(&options)?;

    // Answer 404 before any parameter or brand error.
    state
        .storage
        .dashboards()
        .get(actor.org_id, id)
        .await
        .map_err(storage_error)?;
    // An omitted `y` places the widget under the others; storage picks the row
    // under the dashboard lock.
    let default_y_cap = request.y.is_none().then_some(binding::MAX_ROW);
    let (x, y, w, h) = (
        request.x.unwrap_or(0),
        request.y.unwrap_or(0),
        request.w.unwrap_or(6),
        request.h.unwrap_or(4),
    );
    check_position(x, y, w, h)?;
    let params = bind_params(
        &state,
        &actor,
        recipe,
        request.params.unwrap_or_else(|| json!({})),
        project_uuid(scope.id()),
    )
    .await?;

    let widget = state
        .storage
        .dashboards()
        .add_widget(
            actor.org_id,
            actor.operator_id,
            id,
            &WidgetValues {
                recipe_id: recipe.recipe_id.clone(),
                recipe_version: recipe.version as i32,
                params,
                widget_type: request.widget_type,
                title,
                x,
                y,
                w,
                h,
                options,
            },
            default_y_cap,
        )
        .await
        .map_err(storage_error)?;
    Ok(created(widget_json(&widget)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WidgetPatchRequest {
    params: Option<Value>,
    widget_type: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    title: Option<Option<String>>,
    x: Option<i32>,
    y: Option<i32>,
    w: Option<i32>,
    h: Option<i32>,
    options: Option<Value>,
}

async fn update_widget(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    scope: ProjectScope,
    ids: Result<Path<(String, String)>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Reply {
    let Path((id, widget_id)) =
        ids.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let widget_id = parse_id(&widget_id, widget_not_found)?;
    let body = read_body(body)?;
    let request: WidgetPatchRequest = parse(&body)?;
    if let Some(widget_type) = &request.widget_type {
        check_widget_type(widget_type)?;
    }
    if let Some(options) = &request.options {
        check_options(options)?;
    }
    let mut patch = WidgetPatch {
        widget_type: request.widget_type,
        title: request.title.map(check_title).transpose()?,
        x: request.x,
        y: request.y,
        w: request.w,
        h: request.h,
        options: request.options,
        binding: None,
    };
    // New parameters keep the widget's brand unless they name another.
    let keeps_brand = request
        .params
        .as_ref()
        .is_some_and(|p| p.get("brand_id").is_none_or(Value::is_null));

    loop {
        // Parameter checks query the database, so they run before the locked
        // write, which then confirms the brand they relied on.
        let mut relied_on = None;
        if let Some(params) = &request.params {
            let (_, widgets) = state
                .storage
                .dashboards()
                .get(actor.org_id, id)
                .await
                .map_err(storage_error)?;
            let current = widgets
                .into_iter()
                .find(|w| w.id == widget_id)
                .ok_or_else(widget_not_found)?;
            let recipe = catalog()?.recipe(&current.recipe_id).ok_or_else(|| {
                invalid("unknown_recipe", "this widget's recipe is not available")
            })?;
            let brand = stored_brand(&current);
            let default_brand = brand.unwrap_or_else(|| project_uuid(scope.id()));
            let bound = bind_params(&state, &actor, recipe, params.clone(), default_brand).await?;
            patch.binding = Some((recipe.version as i32, bound));
            if keeps_brand && recipe.brand_scoped {
                relied_on = Some(brand);
            }
        }

        let written = state
            .storage
            .dashboards()
            .update_widget(
                actor.org_id,
                actor.operator_id,
                id,
                widget_id,
                &patch,
                |current, merged| {
                    if relied_on.is_some_and(|brand| brand != stored_brand(current)) {
                        return Err(Rejected::BrandChanged);
                    }
                    check_position(merged.x, merged.y, merged.w, merged.h).map_err(Rejected::Reply)
                },
            )
            .await;
        match written {
            Ok(widget) => return Ok(ok(widget_json(&widget))),
            // Another request rebound the widget; validate against it.
            Err(Rejected::BrandChanged) => continue,
            Err(Rejected::Reply(response)) => return Err(response),
            Err(Rejected::Storage(e)) => return Err(storage_error(e)),
        }
    }
}

/// Why a locked widget write was abandoned.
enum Rejected {
    Storage(DashboardError),
    Reply(Response),
    BrandChanged,
}

impl From<DashboardError> for Rejected {
    fn from(e: DashboardError) -> Self {
        Self::Storage(e)
    }
}

fn stored_brand(widget: &WidgetRow) -> Option<Uuid> {
    widget
        .params
        .get("brand_id")
        .and_then(Value::as_str)
        .and_then(semantic::params::parse_id)
}

async fn remove_widget(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    ids: Result<Path<(String, String)>, PathRejection>,
) -> Reply {
    let Path((id, widget_id)) =
        ids.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let widget_id = parse_id(&widget_id, widget_not_found)?;
    let dashboards = state.storage.dashboards();
    if KeyLimit::of(&state, actor.caller).is_limited() {
        // Removing the last widget would leave a dashboard no key may see.
        let removed = dashboards
            .delete_widget_keeping_one(actor.org_id, actor.operator_id, id, widget_id)
            .await
            .map_err(storage_error)?;
        if !removed {
            return Err(key_forbidden());
        }
    } else {
        dashboards
            .delete_widget(actor.org_id, actor.operator_id, id, widget_id)
            .await
            .map_err(storage_error)?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PositionRequest {
    widget_id: Uuid,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

async fn layout(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let body = read_body(body)?;
    let request: Vec<PositionRequest> = parse(&body)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut positions = Vec::with_capacity(request.len());
    for p in &request {
        check_position(p.x, p.y, p.w, p.h)?;
        if !seen.insert(p.widget_id) {
            return Err(invalid("invalid_layout", "a widget is listed twice"));
        }
        positions.push(WidgetPosition {
            widget_id: p.widget_id,
            x: p.x,
            y: p.y,
            w: p.w,
            h: p.h,
        });
    }
    let dashboard = state
        .storage
        .dashboards()
        .set_layout(actor.org_id, actor.operator_id, id, &positions)
        .await
        .map_err(|e| match e {
            DashboardError::WidgetNotFound => invalid(
                "unknown_widget",
                "the layout names a widget that is not on this dashboard",
            ),
            e => storage_error(e),
        })?;
    Ok(ok(dashboard_json(&state, actor.caller, &dashboard).await?))
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// A widget whose recipe this deployment does not have.
fn unavailable_spec(catalog: &Catalog, widget: &WidgetRow) -> WidgetSpec {
    let axis = || Axis {
        field: String::new(),
        label: String::new(),
        kind: "category".into(),
    };
    WidgetSpec {
        widget_spec_version: WIDGET_SPEC_VERSION,
        recipe_id: widget.recipe_id.clone(),
        recipe_version: widget.recipe_version.max(0) as u32,
        catalog_version: catalog.version.clone(),
        title: widget.recipe_id.clone(),
        chart_type: "table".into(),
        axes: Axes {
            x: axis(),
            y: axis(),
        },
        series: vec![],
        kpi_summary: vec![],
        table: Table::default(),
        lineage: Lineage {
            metrics: vec![],
            sources: vec![],
            definitions: vec![],
        },
        freshness: Freshness {
            as_of: None,
            rule: "unavailable".into(),
        },
        parameters: widget.params.clone(),
        provenance: Provenance {
            sql_hashes: vec![],
            row_count: 0,
            truncated: false,
            executed_at: chrono::Utc::now().to_rfc3339(),
        },
        status: Status::SourceUnavailable,
        message: Some("This recipe is not available on this deployment.".into()),
    }
}

/// The recipes compare with the previous period only. `none` removes the
/// comparison.
fn without_comparison(mut spec: WidgetSpec) -> WidgetSpec {
    for kpi in &mut spec.kpi_summary {
        kpi.delta = None;
    }
    spec.series.retain(|s| s.id != "previous");
    // The domain-gap table names its columns after competitors, so a competitor
    // called "delta" must not be mistaken for a comparison.
    if spec.recipe_id != "citation_source_domain_gaps" {
        strip_comparison_columns(&mut spec.table);
    }
    spec
}

const COMPARISON_COLUMNS: &[&str] = &[
    "previous",
    "delta",
    "previous_value",
    "previous_period",
    "delta_pct",
];

fn strip_comparison_columns(table: &mut Table) {
    let keep: Vec<bool> = table
        .columns
        .iter()
        .map(|c| !COMPARISON_COLUMNS.contains(&c.as_str()))
        .collect();
    for row in &mut table.rows {
        let mut kept = keep.iter();
        row.retain(|_| kept.next().copied().unwrap_or(true));
    }
    let mut kept = keep.iter();
    table
        .columns
        .retain(|_| kept.next().copied().unwrap_or(true));
}

/// Run one widget through the guarded executor. `Err` is a per-widget code.
async fn run_widget(
    state: &AppState,
    org_id: Uuid,
    caller: Option<CallerContext>,
    granted: &[String],
    brands: Option<&[Uuid]>,
    filters: &GlobalFilters,
    widget: &WidgetRow,
) -> Result<Result<WidgetSpec, &'static str>, Response> {
    let catalog = catalog()?;
    let Some(recipe) = catalog.recipe(&widget.recipe_id) else {
        return Ok(Ok(unavailable_spec(catalog, widget)));
    };
    if !recipe.permitted_by(granted) {
        return Ok(Err("billing_forbidden"));
    }
    let mut default_brand = Uuid::nil();
    if recipe.brand_scoped {
        let Some(brand) = widget
            .params
            .get("brand_id")
            .and_then(Value::as_str)
            .and_then(semantic::params::parse_id)
        else {
            return Ok(Err("brand_not_found"));
        };
        if brands.is_some_and(|pinned| !pinned.contains(&brand)) {
            return Ok(Err("brand_forbidden"));
        }
        match brand_decision(state, caller, brand).await {
            Decision::Allow { .. } => default_brand = brand,
            Decision::Unavailable => return Err(brand_unavailable()),
            Decision::Deny { .. } => return Ok(Err("brand_forbidden")),
        }
    }
    let mut parameters = widget.params.clone();
    if !recipe.brand_scoped && !recipe.parameters.iter().any(|p| p.name == "brand_id") {
        if let Some(object) = parameters.as_object_mut() {
            object.remove("brand_id");
        }
    }
    let outcome = semantic::run_recipe(
        &state.storage,
        state.analytics_agent.engine,
        RunContext {
            org_id,
            default_brand,
        },
        &recipe.recipe_id,
        &filters.merge(recipe, &parameters),
    )
    .await;
    Ok(match outcome {
        Ok(outcome) => Ok(match filters.compare {
            None | Some(Compare::PreviousPeriod) => outcome.widget,
            Some(Compare::None) => without_comparison(outcome.widget),
        }),
        Err(RecipeError::InvalidParameters(_)) => Err("invalid_parameters"),
        Err(RecipeError::NotFound("domain")) => Err("domain_not_found"),
        Err(RecipeError::NotFound(_)) => Err("brand_not_found"),
        Err(RecipeError::Timeout) => Err("recipe_timeout"),
        Err(e) => {
            tracing::error!(event = "dashboards.recipe_failed", recipe = %recipe.recipe_id, error = %e);
            Err("recipe_failed")
        }
    })
}

fn saved_filters(dashboard: &DashboardRow) -> Result<GlobalFilters, Response> {
    serde_json::from_value(dashboard.global_filters.clone()).map_err(|e| internal("filters", e))
}

fn compare_json(filters: &GlobalFilters) -> Value {
    let requested = filters.compare.unwrap_or(Compare::PreviousPeriod);
    json!({"requested": requested, "applied": requested})
}

fn percent_decode(input: &str) -> Result<String, Response> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                let value = u8::from_str_radix(hex, 16).map_err(|_| {
                    invalid("invalid_global_filters", "unknown filter or wrong type")
                })?;
                out.push(value);
                i += 2;
            }
            b'%' => {
                return Err(invalid(
                    "invalid_global_filters",
                    "unknown filter or wrong type",
                ));
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8(out)
        .map_err(|_| invalid("invalid_global_filters", "unknown filter or wrong type"))
}

async fn override_filters(
    state: &AppState,
    org_id: Uuid,
    limit: KeyLimit,
    query: Option<String>,
) -> Result<Option<GlobalFilters>, Response> {
    let Some(query) = query.filter(|q| !q.is_empty()) else {
        return Ok(None);
    };
    let mut value = Map::new();
    let mut explicit = false;
    let mut disabled = false;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(key)?;
        let raw = percent_decode(raw)?;
        if key == "override" {
            match raw.as_str() {
                "true" | "1" => explicit = true,
                "false" | "0" => disabled = true,
                _ => {
                    return Err(invalid(
                        "invalid_global_filters",
                        "override must be a boolean",
                    ));
                }
            }
            continue;
        }
        match key.as_str() {
            "window_days" => {
                let days: i64 = raw.parse().map_err(|_| {
                    invalid("invalid_global_filters", "window_days must be an integer")
                })?;
                value.insert(key, days.into());
            }
            "providers" => {
                let providers: Vec<Value> = raw
                    .split(',')
                    .filter(|p| !p.is_empty())
                    .map(|p| Value::String(p.to_string()))
                    .collect();
                value.insert(key, Value::Array(providers));
            }
            "end_date" | "domain" | "compare" => {
                value.insert(key, Value::String(raw));
            }
            _ => {
                return Err(invalid(
                    "invalid_global_filters",
                    "unknown filter or wrong type",
                ));
            }
        }
    }
    if disabled && (explicit || !value.is_empty()) {
        return Err(invalid(
            "invalid_global_filters",
            "override=false cannot be combined with filter overrides",
        ));
    }
    if value.is_empty() && !explicit {
        return Ok(None);
    }
    let checked = check_filters(state, org_id, limit, Some(Value::Object(value))).await?;
    let filters = serde_json::from_value(checked).map_err(|e| internal("filters", e))?;
    Ok(Some(filters))
}

async fn data(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
    RawQuery(query): RawQuery,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, READ).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let (dashboard, widgets) = state
        .storage
        .dashboards()
        .get(actor.org_id, id)
        .await
        .map_err(storage_error)?;
    let limit = KeyLimit::of(&state, actor.caller);
    let filters = match override_filters(&state, actor.org_id, limit, query).await? {
        Some(filters) => filters,
        None => saved_filters(&dashboard)?,
    };
    let granted = granted_capabilities(&state, actor.caller).await?;
    let mut rendered = Vec::with_capacity(widgets.len());
    for w in &widgets {
        let mut out = json!({
            "widget_id": w.id,
            "widget_type": w.widget_type,
            "title": w.title,
            "x": w.x, "y": w.y, "w": w.w, "h": w.h,
            "options": w.options,
        });
        let outcome = run_widget(
            &state,
            actor.org_id,
            actor.caller,
            &granted,
            None,
            &filters,
            w,
        );
        match outcome.await? {
            Ok(spec) => out["widget"] = json!(spec),
            Err(code) => {
                out["widget"] = Value::Null;
                out["error"] = json!({ "code": code });
            }
        }
        rendered.push(out);
    }
    Ok(ok(json!({
        "dashboard_id": dashboard.id,
        "global_filters": serde_json::to_value(&filters).map_err(|e| internal("filters", e))?,
        "compare": compare_json(&filters),
        "widgets": rendered,
    })))
}

fn share_rate_limited(retry_after: u64) -> Response {
    let mut response = error(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "too many requests for this shared dashboard; retry later",
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after));
    response
}

async fn shared(
    State(state): State<AppState>,
    token: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(token) = token.map_err(|_| not_found())?;
    let token = URL_SAFE_NO_PAD
        .decode(&token)
        .ok()
        .filter(|bytes| bytes.len() == TOKEN_BYTES)
        .map(|_| token)
        .ok_or_else(not_found)?;
    let repo = state.storage.dashboards();
    let hash = Sha256::digest(token.as_bytes());
    let (org_id, dashboard_id, granted, brands, snapshot, pinned_widgets) = repo
        .resolve_share_link(&hash)
        .await
        .map_err(|e| internal("share_resolve", e))?
        .ok_or_else(not_found)?;
    let mut link_key = [0u8; 16];
    link_key.copy_from_slice(&hash[..16]);
    let _permit = state
        .share_rate_limit
        .admit(Uuid::from_bytes(link_key), org_id)
        .map_err(share_rate_limited)?;
    let (dashboard, widgets) = repo
        .get(org_id, dashboard_id)
        .await
        .map_err(storage_error)?;
    // Filter choice follows the share-link rules in the module documentation.
    let shared_filters = match snapshot {
        Some(value) => value,
        None => {
            let mut live = dashboard.global_filters.clone();
            if let Some(obj) = live.as_object_mut() {
                obj.remove("domain");
            }
            live
        }
    };
    let filters: GlobalFilters =
        serde_json::from_value(shared_filters.clone()).map_err(|e| internal("filters", e))?;
    let mut rendered = Vec::with_capacity(widgets.len());
    for w in &widgets {
        let mut out = json!({
            "widget_type": w.widget_type,
            "title": w.title,
            "x": w.x, "y": w.y, "w": w.w, "h": w.h,
            "options": w.options,
        });
        // Capability choice follows the share-link rules in the module documentation.
        let capabilities: &[String] = if pinned_widgets.contains(&w.id) {
            &granted
        } else {
            &[]
        };
        match run_widget(
            &state,
            org_id,
            None,
            capabilities,
            Some(&brands),
            &filters,
            w,
        )
        .await?
        {
            Ok(mut spec) => {
                if let Some(parameters) = spec.parameters.as_object_mut() {
                    parameters.remove("brand_id");
                }
                out["widget"] = json!(spec);
            }
            Err(code) => {
                // A withheld widget reveals neither its title nor its options.
                out["title"] = Value::Null;
                out["options"] = json!({});
                out["widget"] = Value::Null;
                out["error"] = json!({ "code": code });
            }
        }
        rendered.push(out);
    }
    Ok(ok(json!({
        "name": dashboard.name,
        "description": dashboard.description,
        "global_filters": shared_filters,
        "compare": compare_json(&filters),
        "widgets": rendered,
    })))
}

// ---------------------------------------------------------------------------
// Templates and share links
// ---------------------------------------------------------------------------

async fn list_templates(State(state): State<AppState>, caller: Caller, key: Key) -> Reply {
    authorize(&state, caller, key, READ).await?;
    let catalog = catalog()?;
    let templates: Vec<Value> = TEMPLATES
        .iter()
        .map(|t| {
            json!({
                "template_id": t.template_id,
                "version": t.version,
                "name": t.name,
                "description": t.description,
                "widgets": t.widgets.iter().map(|w| {
                    let (x, y, width, height) = w.position;
                    json!({
                        "recipe_id": w.recipe_id,
                        "recipe_version": catalog
                            .recipe(w.recipe_id)
                            .map_or(templates::UNREGISTERED_RECIPE_VERSION, |r| r.version),
                        "widget_type": w.widget_type,
                        "title": w.title,
                        "params": {"window_days": w.window_days},
                        "x": x, "y": y, "w": width, "h": height,
                    })
                }).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(ok(json!({ "templates": templates })))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareRequest {
    expires_in_days: Option<i64>,
}

async fn create_share_link(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let body = read_body(body)?;
    let request: ShareRequest = if body.is_empty() {
        ShareRequest::default()
    } else {
        parse(&body)?
    };
    let days = request.expires_in_days.unwrap_or(DEFAULT_SHARE_DAYS);
    if !(1..=MAX_SHARE_DAYS).contains(&days) {
        return Err(invalid(
            "invalid_expiry",
            "expires_in_days must be between 1 and 30",
        ));
    }
    // Policy lookups need their own pooled connection, so they run before the
    // dashboard is locked. Under the lock the widgets are re-read; if a brand
    // appeared that was not authorized, the lock is released and the check
    // repeats. The pinned sets are those of the widgets held under the lock.
    let repo = state.storage.dashboards();
    let catalog = catalog()?;
    let mut attempt = 0;
    let (tx, pinned, pinned_widgets, brands, snapshot_filters) = loop {
        attempt += 1;
        let (_, preview) = repo.get(actor.org_id, id).await.map_err(storage_error)?;
        let authorized = widget_brands(&preview);
        for brand in &authorized {
            match brand_decision(&state, actor.caller, *brand).await {
                Decision::Allow { .. } => {}
                Decision::Unavailable => return Err(brand_unavailable()),
                Decision::Deny { .. } => {
                    return Err(error(
                        StatusCode::FORBIDDEN,
                        "brand_forbidden",
                        "the dashboard includes a brand that is not visible to this operator",
                    ))
                }
            }
        }
        let granted = granted_capabilities(&state, actor.caller).await?;

        let (tx, locked_dashboard, widgets) = repo
            .lock_for_share_link(actor.org_id, id)
            .await
            .map_err(storage_error)?;
        let brands = widget_brands(&widgets);
        if brands.iter().any(|b| !authorized.contains(b)) {
            drop(tx);
            if attempt >= 5 {
                return Err(error(
                    StatusCode::CONFLICT,
                    "share_conflict",
                    "the dashboard changed while the share link was being created; retry",
                ));
            }
            continue;
        }
        let Some(pinned) = pinned_capabilities(catalog, &widgets, &granted) else {
            return Err(forbidden(
                "the dashboard includes a widget that needs a capability you lack",
            ));
        };
        let pinned_widgets = gated_widgets(catalog, &widgets);
        break (
            tx,
            pinned,
            pinned_widgets,
            brands,
            locked_dashboard.global_filters,
        );
    };

    let mut bytes = [0u8; TOKEN_BYTES];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| internal("csprng", e))?;
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let link = repo
        .insert_share_link(
            tx,
            actor.org_id,
            actor.operator_id,
            id,
            &NewShareLink {
                token_hash: &Sha256::digest(token.as_bytes()),
                ttl_days: days as i32,
                pinned_capabilities: &pinned,
                pinned_widget_ids: &pinned_widgets,
                pinned_brand_ids: &brands,
                snapshot_global_filters: &snapshot_filters,
            },
        )
        .await
        .map_err(storage_error)?;
    let mut out = share_link_json(&link);
    out["url"] = format!("/api/v1/shared/dashboards/{token}").into();
    out["token"] = token.into();
    let mut response = created(out);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn list_share_links(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    id: Result<Path<String>, PathRejection>,
) -> Reply {
    let Path(id) =
        id.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, READ).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let links = state
        .storage
        .dashboards()
        .list_share_links(actor.org_id, id)
        .await
        .map_err(storage_error)?;
    Ok(ok(
        json!({ "share_links": links.iter().map(share_link_json).collect::<Vec<_>>() }),
    ))
}

async fn revoke_share_link(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    ids: Result<Path<(String, String)>, PathRejection>,
) -> Reply {
    let Path((id, link_id)) =
        ids.map_err(|_| invalid("invalid_request", "path parameter is not valid UTF-8"))?;
    let actor = authorize(&state, caller, key, WRITE).await?;
    let id = dashboard_id(&state, &actor, &id).await?;
    let missing = || {
        error(
            StatusCode::NOT_FOUND,
            "share_link_not_found",
            "share link not found",
        )
    };
    let link_id = Uuid::parse_str(&link_id).map_err(|_| missing())?;
    let revoked = state
        .storage
        .dashboards()
        .revoke_share_link(actor.org_id, id, link_id)
        .await
        .map_err(storage_error)?;
    if !revoked {
        return Err(missing());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The API-key gate rejects with an empty 401. Dashboard and analytics clients
/// decode the documented Error schema, so an empty body is replaced here.
pub async fn json_unauthorized(request: Request<Body>, next: Next) -> Response {
    let response = next.run(request).await;
    if response.status() != StatusCode::UNAUTHORIZED {
        return response;
    }
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 64 * 1024)
        .await
        .unwrap_or_default();
    if !bytes.is_empty() {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "auth_required", "message": "an API key is required"})),
    )
        .into_response();
    for (name, value) in parts.headers.iter() {
        if name != header::CONTENT_TYPE && name != header::CONTENT_LENGTH {
            response.headers_mut().insert(name, value.clone());
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template_widget(recipe_id: &'static str) -> TemplateWidget {
        TemplateWidget {
            recipe_id,
            widget_type: "kpi",
            title: recipe_id,
            window_days: 30,
            position: (0, 0, 4, 2),
        }
    }

    #[test]
    fn templates_withhold_only_the_widgets_the_caller_may_not_hold() {
        let catalog = semantic::catalog().unwrap();
        let widgets = [
            template_widget("provider_sov_comparison"),
            template_widget("credit_burn_and_margin_forecast"),
            template_widget("apex_www_parity_evidence"),
        ];
        let kept = |granted: &[String]| -> Vec<&str> {
            permitted_widgets(catalog, &widgets, granted)
                .map(|w| w.recipe_id)
                .collect()
        };
        assert_eq!(
            kept(&[]),
            ["provider_sov_comparison", "apex_www_parity_evidence"]
        );
        assert_eq!(kept(&["billing:read".to_string()]).len(), 3);
    }
}
