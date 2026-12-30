//! Story 61.1 — `POST /v1/projects/:project_id/prompts/bulk`.
//!
//! Imports up to 100 tracked prompts with their metadata and engines, puts
//! them on one cadence schedule per distinct cadence (`bulk-<cadence>`) and
//! returns a monthly run-credit estimate. The import never runs a prompt: runs
//! happen only when the dispatcher reaches a schedule slot, through the credit
//! gate.
//!
//! A batch is all or nothing. Every item is validated, and every problem is
//! reported, before anything is written; the writes then share one transaction
//! scoped to the project's organization.

use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

use anseo_billing::{
    estimate, plan_limits, price_engine, Cadence, EngineSpec, Estimate, EstimateMode, Plan,
    PromptGroup,
};
use anseo_core::{prompt_id_for, ProjectId, ProviderName, Secret};
use anseo_scheduler::cadence::{recurrence_for, EngineSelection};
use anseo_storage::tenant::{current_org, lookup_project_org, with_org};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::AppState;

pub fn v1_router() -> Router<AppState> {
    Router::new().route("/projects/:project_id/prompts/bulk", post(bulk_import))
}

pub const MAX_PROMPTS_PER_BATCH: usize = 100;
const MAX_IDEMPOTENCY_KEY_BYTES: usize = 200;
const DERIVED_NAME_CHARS: usize = 48;

/// ISO 3166-1 alpha-2, all officially assigned codes.
const COUNTRY_CODES: &str = "\
AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ \
BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ \
CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ \
DE DJ DK DM DO DZ \
EC EE EG EH ER ES ET \
FI FJ FK FM FO FR \
GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY \
HK HM HN HR HT HU \
ID IE IL IM IN IO IQ IR IS IT \
JE JM JO JP \
KE KG KH KI KM KN KP KR KW KY KZ \
LA LB LC LI LK LR LS LT LU LV LY \
MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ \
NA NC NE NF NG NI NL NO NP NR NU NZ \
OM \
PA PE PF PG PH PK PL PM PN PR PS PT PW PY \
QA \
RE RO RS RU RW \
SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ \
TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ \
UA UG UM US UY UZ \
VA VC VE VG VI VN VU \
WF WS \
YE YT \
ZA ZM ZW";

fn is_country_code(code: &str) -> bool {
    code.len() == 2 && COUNTRY_CODES.split_ascii_whitespace().any(|c| c == code)
}

type ApiError = (StatusCode, Json<Value>);

fn err(status: StatusCode, error: &str, message: impl Into<String>) -> ApiError {
    (
        status,
        Json(json!({ "error": error, "message": message.into() })),
    )
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(event = "api.prompt_bulk.storage_error", error = %error);
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "the import could not be processed",
    )
}

/// One refused field. `index` is the position in `prompts`, absent for a
/// problem with the batch itself.
#[derive(Debug, Serialize)]
struct FieldError {
    index: Option<usize>,
    field: &'static str,
    code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

fn field_error(index: usize, field: &'static str, code: &'static str) -> FieldError {
    FieldError {
        index: Some(index),
        field,
        code,
        message: None,
    }
}

fn invalid(mut errors: Vec<FieldError>) -> ApiError {
    errors.sort_by_key(|e| (e.index, e.field, e.code));
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({
            "error": "validation_failed",
            "message": "the batch was rejected and nothing was written",
            "errors": errors,
        })),
    )
}

#[derive(Debug, Deserialize)]
struct BulkRequest {
    #[serde(default)]
    dry_run: bool,
    idempotency_key: Option<String>,
    credential_mode: Option<String>,
    prompts: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct PromptInput {
    name: Option<String>,
    text: Option<String>,
    topic_tag: Option<String>,
    persona: Option<String>,
    country_code: Option<String>,
    cadence: Option<String>,
    #[serde(default)]
    engines: Vec<EngineInput>,
}

#[derive(Debug, Deserialize)]
struct EngineInput {
    provider: String,
    model: Option<String>,
    #[serde(default)]
    search: Option<bool>,
}

/// A prompt that passed every check that needs no database.
struct PromptDraft {
    index: usize,
    name: Option<String>,
    text: String,
    topic_tag: Option<String>,
    persona: Option<String>,
    country_code: Option<String>,
    cadence: Cadence,
    engines: Vec<EngineSelection>,
}

#[derive(Debug, Serialize)]
struct ScheduleView {
    id: Uuid,
    name: String,
    cadence: String,
}

#[derive(Debug, Serialize)]
struct BulkResponse {
    dry_run: bool,
    prompts_saved: usize,
    schedules: Vec<ScheduleView>,
    /// Absent only on an idempotent replay whose engines the plan no longer
    /// permits.
    estimate: Option<Estimate>,
}

/// The organization's current plan, after applying any subscription change
/// that has come due.
pub(crate) async fn current_plan(
    state: &AppState,
    org_id: Uuid,
) -> Result<Plan, anseo_storage::Error> {
    with_org(org_id, async {
        if let Ok(mut tx) = state.storage.begin_in_org(org_id).await {
            let billing =
                anseo_storage::repositories::billing::BillingRepo::new(state.storage.pool());
            let _ = billing.expire_due_topups_in_tx(&mut tx, org_id).await;
            let _ = billing
                .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
                .await;
            let _ = tx.commit().await;
        }
        let entitlement = state.storage.org_entitlements().get(org_id).await?;
        Ok(entitlement
            .and_then(|e| e.plan.parse().ok())
            .unwrap_or(Plan::Free))
    })
    .await
}

/// For information in the estimate; an unreadable balance is left out.
async fn remaining_qcr(state: &AppState, org_id: Uuid) -> Option<i64> {
    match with_org(org_id, state.storage.credits().get_balance(org_id)).await {
        Ok(balance) => {
            balance.map(|b| i64::from(b.monthly_remaining_qcr) + i64::from(b.topup_remaining_qcr))
        }
        Err(error) => {
            tracing::warn!(event = "api.prompt_bulk.balance_unavailable", error = %error);
            None
        }
    }
}

/// Must match the credit gate's reading of the same variable.
fn allow_managed_frontier() -> bool {
    std::env::var("ANSEO_ALLOW_MANAGED_FRONTIER_MODELS")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false)
}

/// JSON with object keys in order, so equal bodies hash equally.
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<_, _> = map.iter().collect();
            out.push('{');
            for (i, (key, value)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push(':');
                canonical_json(value, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

fn request_sha256(body: &Value) -> String {
    let mut canonical = String::new();
    canonical_json(body, &mut canonical);
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

fn optional_text(
    index: usize,
    field: &'static str,
    value: Option<String>,
    errors: &mut Vec<FieldError>,
) -> Option<String> {
    let value = value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    if value.as_deref().is_some_and(|v| v.contains('\0')) {
        errors.push(field_error(index, field, "invalid_characters"));
    }
    value
}

/// Resolve one requested engine to what the run will actually send, and check
/// that it can be both charged and executed.
fn resolve_engine(
    input: &EngineInput,
    plan: Plan,
    mode: EstimateMode,
    allow_frontier: bool,
) -> Result<EngineSelection, (&'static str, &'static str, Option<String>)> {
    let provider = match ProviderName::parse(input.provider.trim()) {
        Some(
            p @ (ProviderName::Openai
            | ProviderName::Anthropic
            | ProviderName::Gemini
            | ProviderName::Perplexity
            | ProviderName::Grok
            | ProviderName::Mistral
            | ProviderName::Openrouter),
        ) => p,
        _ => return Err(("engines.provider", "unknown_provider", None)),
    };
    let requested = input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    let model = match requested {
        Some(model) => model.to_string(),
        // A BYO-key run costs the same whatever the model, so the provider's
        // default is safe to fill in. A managed run is never defaulted: the
        // classifier refuses the empty model.
        None if mode == EstimateMode::ByoKey && provider != ProviderName::Openrouter => {
            provider.default_model().to_string()
        }
        None => String::new(),
    };
    let engine = EngineSelection {
        provider: provider.as_wire_str().to_string(),
        model,
        search: input.search.unwrap_or(false),
    };
    price_engine(plan, mode, &engine_spec(&engine), allow_frontier)
        .map_err(|e| ("engines.model", e.code(), Some(e.to_string())))?;

    // The secret is never used: only the adapter's model list is consulted.
    let Some(adapter) = anseo_providers::registry::build_byo_provider(
        &provider,
        Secret::new("model-validation-only"),
    ) else {
        return Err(("engines.provider", "unknown_provider", None));
    };
    adapter.validate_model(&engine.model).map_err(|e| {
        (
            "engines.model",
            "unsupported_model",
            Some(e.message.clone()),
        )
    })?;
    if engine.search && !adapter.supports_web_search() {
        return Err(("engines.search", "search_not_supported", None));
    }
    Ok(engine)
}

fn engine_spec(engine: &EngineSelection) -> EngineSpec {
    EngineSpec {
        provider: engine.provider.clone(),
        model: engine.model.clone(),
        search: engine.search,
    }
}

/// Check every item that can be checked without the database. All problems are
/// collected; a draft is produced for each item whose text and cadence are
/// usable, so the duplicate checks cover it too.
fn validate_items(
    items: &[Value],
    plan: Plan,
    mode: EstimateMode,
    allow_frontier: bool,
    errors: &mut Vec<FieldError>,
) -> Vec<PromptDraft> {
    let mut drafts = Vec::new();
    let mut texts = HashSet::new();
    let mut names = HashSet::new();
    for (index, item) in items.iter().enumerate() {
        let input: PromptInput = match serde_json::from_value(item.clone()) {
            Ok(input) => input,
            Err(e) => {
                errors.push(FieldError {
                    message: Some(e.to_string()),
                    ..field_error(index, "prompt", "invalid_item")
                });
                continue;
            }
        };

        let text = input.text.unwrap_or_default().trim().to_string();
        if text.is_empty() {
            errors.push(field_error(index, "text", "required"));
        } else if text.contains('\0') {
            errors.push(field_error(index, "text", "invalid_characters"));
        } else if !texts.insert(text.clone()) {
            errors.push(field_error(index, "text", "duplicate_in_batch"));
        }

        let name = optional_text(index, "name", input.name, errors);
        if let Some(name) = &name {
            // Prompt ids are derived from the lower-cased name.
            if !names.insert(name.to_lowercase()) {
                errors.push(field_error(index, "name", "duplicate_in_batch"));
            }
        }
        let topic_tag = optional_text(index, "topic_tag", input.topic_tag, errors);
        let persona = optional_text(index, "persona", input.persona, errors);
        if input
            .country_code
            .as_deref()
            .is_some_and(|c| !is_country_code(c))
        {
            errors.push(field_error(index, "country_code", "invalid_country_code"));
        }
        let cadence = input.cadence.as_deref().and_then(Cadence::parse);
        if cadence.is_none() {
            errors.push(field_error(index, "cadence", "invalid_cadence"));
        }

        if input.engines.is_empty() {
            errors.push(field_error(index, "engines", "required"));
        }
        let mut engines: Vec<EngineSelection> = Vec::new();
        for engine in &input.engines {
            match resolve_engine(engine, plan, mode, allow_frontier) {
                Ok(engine) if engines.contains(&engine) => {
                    errors.push(field_error(index, "engines", "duplicate_engine"));
                }
                Ok(engine) => engines.push(engine),
                Err((field, code, message)) => errors.push(FieldError {
                    message,
                    ..field_error(index, field, code)
                }),
            }
        }

        if let Some(cadence) = cadence.filter(|_| !text.is_empty()) {
            drafts.push(PromptDraft {
                index,
                name,
                text,
                topic_tag,
                persona,
                country_code: input.country_code,
                cadence,
                engines,
            });
        }
    }
    drafts
}

/// A name for a prompt imported without one.
fn derived_name(text: &str, taken: &HashSet<String>) -> String {
    let mut slug = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if slug.chars().count() >= DERIVED_NAME_CHARS {
            break;
        }
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "prompt" } else { slug };
    let mut name = slug.to_string();
    let mut suffix = 1;
    while taken.contains(&name) {
        suffix += 1;
        name = format!("{slug}-{suffix}");
    }
    name
}

struct Replay {
    prompts_saved: usize,
    schedule_ids: Vec<Uuid>,
}

/// The earlier import recorded under `key`, or 409 when it had another body.
async fn find_replay(
    tx: &mut Transaction<'static, Postgres>,
    org_id: Uuid,
    project_id: Uuid,
    key: &str,
    sha256: &str,
) -> Result<Option<Replay>, ApiError> {
    let Some(row) = sqlx::query(
        "SELECT request_sha256, cardinality(prompt_ids) AS prompts, schedule_ids \
         FROM prompt_bulk_imports \
         WHERE org_id = $1 AND project_id = $2 AND idempotency_key = $3",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?
    else {
        return Ok(None);
    };
    if row
        .try_get::<String, _>("request_sha256")
        .map_err(internal)?
        != sha256
    {
        return Err(err(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "this idempotency_key was used with a different request body",
        ));
    }
    let prompts: i32 = row.try_get("prompts").map_err(internal)?;
    Ok(Some(Replay {
        prompts_saved: usize::try_from(prompts).unwrap_or(0),
        schedule_ids: row.try_get("schedule_ids").map_err(internal)?,
    }))
}

/// The estimate of an already accepted body, as far as it can still be priced.
fn replay_estimate(
    items: &[Value],
    plan: Plan,
    mode: EstimateMode,
    remaining: Option<i64>,
) -> Option<Estimate> {
    let mut errors = Vec::new();
    let drafts = validate_items(items, plan, mode, allow_managed_frontier(), &mut errors);
    if !errors.is_empty() {
        return None;
    }
    estimate_drafts(&drafts, plan, mode, remaining).ok()
}

fn estimate_drafts(
    drafts: &[PromptDraft],
    plan: Plan,
    mode: EstimateMode,
    remaining: Option<i64>,
) -> Result<Estimate, ApiError> {
    let groups: Vec<PromptGroup> = drafts
        .iter()
        .map(|d| PromptGroup {
            prompt_count: 1,
            cadence: d.cadence,
            engines: d.engines.iter().map(engine_spec).collect(),
        })
        .collect();
    estimate(plan, mode, &groups, allow_managed_frontier(), remaining).map_err(|e| {
        let status =
            StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY);
        err(status, e.code(), e.to_string())
    })
}

async fn schedule_views(
    tx: &mut Transaction<'static, Postgres>,
    ids: &[Uuid],
) -> Result<Vec<ScheduleView>, ApiError> {
    let rows = sqlx::query(
        "SELECT s.id, s.name, s.cadence \
         FROM unnest($1::uuid[]) WITH ORDINALITY AS wanted(id, position) \
         JOIN schedules s ON s.id = wanted.id \
         ORDER BY wanted.position",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    rows.iter()
        .map(|r| {
            Ok(ScheduleView {
                id: r.try_get("id").map_err(internal)?,
                name: r.try_get("name").map_err(internal)?,
                cadence: r
                    .try_get::<Option<String>, _>("cadence")
                    .map_err(internal)?
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// Create the cadence's `bulk-<cadence>` schedule, or add to it.
async fn upsert_schedule(
    tx: &mut Transaction<'static, Postgres>,
    org_id: Uuid,
    project_id: Uuid,
    cadence: Cadence,
    credential_mode: &str,
    prompts: &[String],
    providers: &[String],
) -> Result<Uuid, ApiError> {
    let name = format!("bulk-{}", cadence.as_str());
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO schedules \
             (id, project_id, name, cron, prompts, providers, credential_mode, cadence, org_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (project_id, name) DO UPDATE SET \
             prompts = (SELECT COALESCE(jsonb_agg(DISTINCT v), '[]'::jsonb) \
                        FROM jsonb_array_elements(schedules.prompts || EXCLUDED.prompts) v), \
             providers = (SELECT COALESCE(jsonb_agg(DISTINCT v), '[]'::jsonb) \
                          FROM jsonb_array_elements(schedules.providers || EXCLUDED.providers) v) \
         WHERE schedules.cadence = EXCLUDED.cadence \
           AND schedules.credential_mode = EXCLUDED.credential_mode \
         RETURNING id",
    )
    .bind(Uuid::from_u128(ulid::Ulid::new().0))
    .bind(project_id)
    .bind(&name)
    .bind(recurrence_for(cadence))
    .bind(json!(prompts))
    .bind(json!(providers))
    .bind(credential_mode)
    .bind(cadence.as_str())
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    id.ok_or_else(|| {
        err(
            StatusCode::CONFLICT,
            "schedule_conflict",
            format!(
                "a schedule named `{name}` already exists with another cadence or credential_mode"
            ),
        )
    })
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

async fn bulk_import(
    State(state): State<AppState>,
    Path(raw_project): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<BulkResponse>, ApiError> {
    let project_not_found = || {
        err(
            StatusCode::NOT_FOUND,
            "project_not_found",
            "no such project",
        )
    };
    // OpenAPI documents project_id as a UUID. Project ids are also written as
    // ULIDs. Accept both, as the caller-identity middleware does.
    let project = Uuid::parse_str(&raw_project)
        .map(|u| ProjectId::from_ulid(ulid::Ulid::from_bytes(*u.as_bytes())))
        .ok()
        .or_else(|| ProjectId::from_str(&raw_project).ok())
        .ok_or_else(project_not_found)?;
    let project_id = Uuid::from_bytes(project.0.to_bytes());

    let Json(body) = body.map_err(|e| err(e.status(), "invalid_request", e.body_text()))?;
    let sha256 = request_sha256(&body);
    let request: BulkRequest = serde_json::from_value(body).map_err(|e| {
        err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            e.to_string(),
        )
    })?;

    let credential_mode = request.credential_mode.as_deref().unwrap_or("managed");
    let mode = match credential_mode {
        "managed" => EstimateMode::Managed,
        "byo_key" => EstimateMode::ByoKey,
        _ => {
            return Err(invalid(vec![FieldError {
                index: None,
                field: "credential_mode",
                code: "invalid_credential_mode",
                message: None,
            }]))
        }
    };
    if request.prompts.is_empty() || request.prompts.len() > MAX_PROMPTS_PER_BATCH {
        return Err(invalid(vec![FieldError {
            index: None,
            field: "prompts",
            code: "batch_size",
            message: Some(format!("send 1 to {MAX_PROMPTS_PER_BATCH} prompts")),
        }]));
    }
    let key = request.idempotency_key.as_deref();
    if key.is_some_and(|k| k.is_empty() || k.len() > MAX_IDEMPOTENCY_KEY_BYTES || k.contains('\0'))
    {
        return Err(invalid(vec![FieldError {
            index: None,
            field: "idempotency_key",
            code: "invalid_idempotency_key",
            message: None,
        }]));
    }
    // A dry run neither records nor replays.
    let key = key.filter(|_| !request.dry_run);

    // The organization is the one authentication scoped the request to, else
    // (self-host) the project's owner.
    let org_id = match current_org() {
        Some(org_id) => org_id,
        None => lookup_project_org(state.storage.pool(), project_id)
            .await
            .map_err(internal)?
            .ok_or_else(project_not_found)?,
    };

    // Everything read outside the write transaction is read first.
    let plan = current_plan(&state, org_id).await.map_err(internal)?;
    let remaining = remaining_qcr(&state, org_id).await;

    let mut tx = state.storage.begin_in_org(org_id).await.map_err(internal)?;
    let brand: String = sqlx::query_scalar(
        "SELECT name FROM projects WHERE id = $1 AND org_id = $2 AND archived_at IS NULL",
    )
    .bind(project_id)
    .bind(org_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?
    .ok_or_else(project_not_found)?;

    if state.auth_provider.is_workos() {
        if let Some(max_sites) = plan_limits(plan).max_sites {
            let sites: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM projects WHERE org_id = $1 AND archived_at IS NULL",
            )
            .bind(org_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            if sites > i64::from(max_sites) {
                return Err(err(
                    StatusCode::FORBIDDEN,
                    "site_limit_reached",
                    "the organization has more sites than its plan allows",
                ));
            }
        }
    }

    // Imports of one project run one at a time, so the replay and duplicate
    // checks below still hold when the rows are written.
    if !request.dry_run {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 610))")
            .bind(project_id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
    }
    // A replay answers from the record: the plan or the model list may have
    // changed since the import was accepted.
    if let Some(key) = key {
        if let Some(replay) = find_replay(&mut tx, org_id, project_id, key, &sha256).await? {
            return Ok(Json(BulkResponse {
                dry_run: false,
                prompts_saved: replay.prompts_saved,
                schedules: schedule_views(&mut tx, &replay.schedule_ids).await?,
                estimate: replay_estimate(&request.prompts, plan, mode, remaining),
            }));
        }
    }

    if mode == EstimateMode::ByoKey && !plan_limits(plan).byok_enabled {
        return Err(err(
            StatusCode::FORBIDDEN,
            "byok_not_allowed",
            "BYO-key runs require an Agency or Enterprise plan",
        ));
    }
    let mut errors = Vec::new();
    let mut drafts = validate_items(
        &request.prompts,
        plan,
        mode,
        allow_managed_frontier(),
        &mut errors,
    );

    // Duplicates of what the project already has.
    let existing = sqlx::query("SELECT name, text FROM prompts WHERE project_id = $1")
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
    let mut taken_names = HashSet::new();
    let mut taken_texts = HashSet::new();
    for row in &existing {
        let name: String = row.try_get("name").map_err(internal)?;
        let text: String = row.try_get("text").map_err(internal)?;
        taken_names.insert(name.trim().to_lowercase());
        taken_texts.insert(text.trim().to_string());
    }
    for draft in &drafts {
        if taken_texts.contains(&draft.text) {
            errors.push(field_error(draft.index, "text", "duplicate_existing"));
        }
        if draft
            .name
            .as_ref()
            .is_some_and(|n| taken_names.contains(&n.to_lowercase()))
        {
            errors.push(field_error(draft.index, "name", "duplicate_existing"));
        }
    }
    if !errors.is_empty() {
        return Err(invalid(errors));
    }

    let estimate = estimate_drafts(&drafts, plan, mode, remaining)?;
    if request.dry_run {
        return Ok(Json(BulkResponse {
            dry_run: true,
            prompts_saved: 0,
            schedules: Vec::new(),
            estimate: Some(estimate),
        }));
    }

    // Given names are reserved before any name is derived.
    taken_names.extend(
        drafts
            .iter()
            .filter_map(|d| d.name.as_ref().map(|n| n.to_lowercase())),
    );
    for draft in &mut drafts {
        if draft.name.is_none() {
            let name = derived_name(&draft.text, &taken_names);
            taken_names.insert(name.clone());
            draft.name = Some(name);
        }
    }

    let mut prompt_ids = Vec::with_capacity(drafts.len());
    let mut schedules: BTreeMap<Cadence, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for draft in &drafts {
        let name = draft.name.clone().unwrap_or_default();
        let id = Uuid::from_bytes(prompt_id_for(&brand, &name).into_ulid().to_bytes());
        sqlx::query(
            "INSERT INTO prompts \
                 (id, project_id, name, text, created_at, org_id, \
                  topic_tag, persona, country_code, cadence, engines) \
             VALUES ($1, $2, $3, $4, now(), $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind(project_id)
        .bind(&name)
        .bind(&draft.text)
        .bind(org_id)
        .bind(&draft.topic_tag)
        .bind(&draft.persona)
        .bind(&draft.country_code)
        .bind(draft.cadence.as_str())
        .bind(json!(draft.engines))
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            if is_unique_violation(&e) {
                err(
                    StatusCode::CONFLICT,
                    "prompt_conflict",
                    format!("a prompt named `{name}` was created meanwhile"),
                )
            } else {
                internal(e)
            }
        })?;
        prompt_ids.push(id);

        let (names, providers) = schedules.entry(draft.cadence).or_default();
        names.push(name);
        for engine in &draft.engines {
            let provider = engine.schedule_provider();
            if !providers.contains(&provider) {
                providers.push(provider);
            }
        }
    }

    let mut schedule_ids = Vec::with_capacity(schedules.len());
    for (cadence, (names, providers)) in &schedules {
        schedule_ids.push(
            upsert_schedule(
                &mut tx,
                org_id,
                project_id,
                *cadence,
                credential_mode,
                names,
                providers,
            )
            .await?,
        );
    }

    if let Some(key) = key {
        sqlx::query(
            "INSERT INTO prompt_bulk_imports \
                 (org_id, project_id, idempotency_key, request_sha256, prompt_ids, schedule_ids) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(org_id)
        .bind(project_id)
        .bind(key)
        .bind(&sha256)
        .bind(&prompt_ids)
        .bind(&schedule_ids)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    }

    let views = schedule_views(&mut tx, &schedule_ids).await?;
    tx.commit().await.map_err(internal)?;
    Ok(Json(BulkResponse {
        dry_run: false,
        prompts_saved: prompt_ids.len(),
        schedules: views,
        estimate: Some(estimate),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_list_is_complete() {
        let codes: HashSet<&str> = COUNTRY_CODES.split_ascii_whitespace().collect();
        assert_eq!(codes.len(), 249);
        assert_eq!(codes.len(), COUNTRY_CODES.split_ascii_whitespace().count());
        for code in ["IT", "US", "GB", "AQ", "SS", "BQ"] {
            assert!(is_country_code(code), "{code}");
        }
        for code in ["UK", "EU", "XK", "it", "ITA", "", "ZZ"] {
            assert!(!is_country_code(code), "{code}");
        }
    }

    #[test]
    fn body_hash_ignores_key_order_only() {
        let a = json!({"a": 1, "b": [{"d": "x", "c": null}]});
        let b: Value = serde_json::from_str(r#"{"b":[{"c":null,"d":"x"}],"a":1}"#).unwrap();
        assert_eq!(request_sha256(&a), request_sha256(&b));
        assert_ne!(
            request_sha256(&a),
            request_sha256(&json!({"a": 2, "b": []}))
        );
    }

    #[test]
    fn derived_names_are_slugs_and_unique() {
        let mut taken = HashSet::new();
        let first = derived_name("Best CRM for start-ups?", &taken);
        assert_eq!(first, "best-crm-for-start-ups");
        taken.insert(first);
        assert_eq!(
            derived_name("best crm for start ups", &taken),
            "best-crm-for-start-ups-2"
        );
        assert_eq!(derived_name("???", &taken), "prompt");
        assert!(derived_name(&"a".repeat(500), &taken).len() <= DERIVED_NAME_CHARS);
    }
}
