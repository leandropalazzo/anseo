//! Story 27.8 — Hosted import + tenant backfill.
//!
//! POST /v1/orgs/:org_id/import/bundle
//!     Accepts a gzip-compressed JSON bundle (produced by `ogeo export bundle`)
//!     and idempotently inserts projects, prompts, and prompt runs into the
//!     target org. Provider keys are NEVER restored from the bundle (AC-3).
//!
//! Design notes:
//!   AC-1: Stamps org_id on every inserted row; preserves original timestamps.
//!   AC-2: Import is idempotent (INSERT … ON CONFLICT DO NOTHING by id).
//!   AC-3: Provider keys are absent from the bundle format by construction.

use anseo_core::access::{caps, CallerContext};
use anseo_storage::models::PromptRunSource;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::io::Read as _;
use uuid::Uuid;

use crate::middleware::authz::{enforce_capability, RequiredCapability};
use crate::AppState;

pub fn v1_router() -> Router<AppState> {
    Router::new().route(
        "/orgs/:org_id/import/bundle",
        post(import_bundle).layer(Extension(RequiredCapability(caps::ORG_READ))),
    )
}

/// Mirrors the bundle format from `ogeo export bundle` (Story 27.7).
#[derive(Debug, Deserialize)]
struct Bundle {
    bundle_version: String,
    #[allow(dead_code)]
    exported_at: DateTime<Utc>,
    projects: Vec<BundleProject>,
}

#[derive(Debug, Deserialize)]
struct BundleProject {
    id: String,
    name: String,
    created_at: DateTime<Utc>,
    prompts: Vec<BundlePrompt>,
}

#[derive(Debug, Deserialize)]
struct BundlePrompt {
    id: String,
    name: String,
    text: String,
    tags: Vec<String>,
    created_at: DateTime<Utc>,
    runs: Vec<BundleRun>,
}

#[derive(Debug, Deserialize)]
struct BundleRun {
    id: String,
    provider: String,
    provider_model_version: String,
    status: String,
    /// `prompt_runs.source`. Absent in bundles exported before the column
    /// existed; those runs predate the discriminator and import as `live`,
    /// the same value the migration backfilled onto existing rows.
    #[serde(default)]
    source: Option<String>,
    /// `prompt_runs.example_prompt`. Absent in bundles exported before the
    /// column existed; see [`bundle_run_example_prompt`].
    #[serde(default)]
    example_prompt: Option<bool>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

/// Resolve a bundle run's provenance. An unknown value is rejected rather
/// than coerced, so a mock run can never be imported as a live one.
fn bundle_run_source(run: &BundleRun) -> Result<PromptRunSource, String> {
    match run.source.as_deref() {
        None => Ok(PromptRunSource::Live),
        Some(raw) => PromptRunSource::parse(raw).ok_or_else(|| {
            format!(
                "invalid source `{raw}` for run {}: expected `live` or `mock`",
                run.id
            )
        }),
    }
}

/// Whether a bundle run used the scaffold's example prompt. A bundle without
/// the field is classified by the prompt text it carries, which is the text at
/// export time: the same answer, with the same limit, the migration gave
/// existing rows.
fn bundle_run_example_prompt(prompt: &BundlePrompt, run: &BundleRun) -> bool {
    run.example_prompt
        .unwrap_or_else(|| anseo_core::placeholder::is_example_prompt_text(&prompt.text))
}

#[derive(Debug, Serialize)]
pub struct ImportSummary {
    pub bundle_version: String,
    pub projects_imported: usize,
    pub prompts_imported: usize,
    pub runs_imported: usize,
    pub skipped_duplicate_ids: usize,
}

async fn import_bundle(
    Path(org_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<CallerContext>>,
    body: Bytes,
) -> Result<(StatusCode, Json<ImportSummary>), (StatusCode, Json<serde_json::Value>)> {
    enforce_capability(
        &state,
        org_context.map(|Extension(ctx)| ctx),
        caps::ORG_READ,
    )
    .await
    .map_err(|r| {
        let status = r.status();
        (status, Json(serde_json::json!({"error": "forbidden"})))
    })?;

    // Decompress.
    let mut decoder = GzDecoder::new(body.as_ref());
    let mut json_bytes = Vec::new();
    decoder.read_to_end(&mut json_bytes).map_err(|e| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error": format!("decompression failed: {e}")})),
        )
    })?;

    let bundle: Bundle = serde_json::from_slice(&json_bytes).map_err(|e| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error": format!("invalid bundle: {e}")})),
        )
    })?;

    // Reject unknown major versions.
    if !bundle.bundle_version.starts_with("1.") {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(
                serde_json::json!({"error": format!("unsupported bundle_version: {}", bundle.bundle_version)}),
            ),
        ));
    }

    // Validate every run's provenance before the first write: the import is
    // not one transaction, so a bad value must not leave a partial import.
    for run in bundle
        .projects
        .iter()
        .flat_map(|proj| &proj.prompts)
        .flat_map(|prompt| &prompt.runs)
    {
        bundle_run_source(run).map_err(|message| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error": message})),
            )
        })?;
    }

    let pool = state.storage.pool();
    let mut projects_imported = 0usize;
    let mut prompts_imported = 0usize;
    let mut runs_imported = 0usize;
    let mut skipped = 0usize;

    for proj in &bundle.projects {
        let proj_uuid = proj.id.parse::<Uuid>().map_err(|_| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error": format!("invalid project id: {}", proj.id)})),
            )
        })?;

        // Idempotent insert — ON CONFLICT DO NOTHING by natural PK.
        let inserted = sqlx::query(
            r#"
            INSERT INTO projects (id, name, organization_id, created_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (id) DO NOTHING
            "#,
        )
        .bind(proj_uuid)
        .bind(&proj.name)
        .bind(org_id)
        .bind(proj.created_at)
        .execute(pool)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": format!("db error: {e}")})),
            )
        })?;

        if inserted.rows_affected() == 0 {
            skipped += 1;
        } else {
            projects_imported += 1;
        }

        for prompt in &proj.prompts {
            let prompt_uuid = prompt.id.parse::<Uuid>().map_err(|_| {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({"error": format!("invalid prompt id: {}", prompt.id)})),
                )
            })?;

            let p_inserted = sqlx::query(
                r#"
                INSERT INTO prompts (id, project_id, name, text, tags, organization_id, created_at)
                VALUES ($1, $2, $3, $4, $5, $6, $7)
                ON CONFLICT (id) DO NOTHING
                "#,
            )
            .bind(prompt_uuid)
            .bind(proj_uuid)
            .bind(&prompt.name)
            .bind(&prompt.text)
            // `prompts.tags` is TEXT[]; binding JSON here fails every import.
            .bind(&prompt.tags)
            .bind(org_id)
            .bind(prompt.created_at)
            .execute(pool)
            .await
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({"error": format!("db error: {e}")})),
                )
            })?;

            if p_inserted.rows_affected() == 0 {
                skipped += 1;
            } else {
                prompts_imported += 1;
            }

            for run in &prompt.runs {
                let run_uuid = run.id.parse::<Uuid>().map_err(|_| {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"error": format!("invalid run id: {}", run.id)})),
                    )
                })?;

                let source = bundle_run_source(run).map_err(|message| {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"error": message})),
                    )
                })?;

                let r_inserted = sqlx::query(
                    r#"
                    INSERT INTO prompt_runs
                        (id, prompt_id, provider, provider_model_version,
                         status, source, example_prompt, started_at, finished_at,
                         raw_response, request_parameters,
                         organization_id, created_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, '{}', '{}', $10, $11)
                    ON CONFLICT (id) DO NOTHING
                    "#,
                )
                .bind(run_uuid)
                .bind(prompt_uuid)
                .bind(&run.provider)
                .bind(&run.provider_model_version)
                .bind(&run.status)
                .bind(source.as_wire_str())
                .bind(bundle_run_example_prompt(prompt, run))
                .bind(run.started_at)
                .bind(run.finished_at)
                .bind(org_id)
                .bind(run.created_at)
                .execute(pool)
                .await
                .map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({"error": format!("db error: {e}")})),
                    )
                })?;

                if r_inserted.rows_affected() == 0 {
                    skipped += 1;
                } else {
                    runs_imported += 1;
                }
            }
        }
    }

    Ok((
        StatusCode::OK,
        Json(ImportSummary {
            bundle_version: bundle.bundle_version,
            projects_imported,
            prompts_imported,
            runs_imported,
            skipped_duplicate_ids: skipped,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::sync::Arc;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use sqlx::PgPool;

    use super::*;

    fn bundle_run(source: Option<&str>) -> BundleRun {
        BundleRun {
            id: Uuid::new_v4().to_string(),
            provider: "openai".into(),
            provider_model_version: "m".into(),
            status: "ok".into(),
            source: source.map(str::to_string),
            example_prompt: None,
            started_at: Utc::now(),
            finished_at: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn run_source_defaults_to_live_and_rejects_unknown_values() {
        assert_eq!(
            bundle_run_source(&bundle_run(None)),
            Ok(PromptRunSource::Live)
        );
        assert_eq!(
            bundle_run_source(&bundle_run(Some("live"))),
            Ok(PromptRunSource::Live)
        );
        assert_eq!(
            bundle_run_source(&bundle_run(Some("mock"))),
            Ok(PromptRunSource::Mock)
        );
        for bad in ["", "MOCK", "synthetic"] {
            let err = bundle_run_source(&bundle_run(Some(bad))).unwrap_err();
            assert!(err.contains("expected `live` or `mock`"), "{err}");
        }
    }

    #[test]
    fn run_without_source_field_still_deserializes() {
        let run: BundleRun = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4().to_string(),
            "provider": "openai",
            "provider_model_version": "m",
            "status": "ok",
            "started_at": "2026-06-01T00:00:00Z",
            "finished_at": null,
            "created_at": "2026-06-01T00:00:00Z",
        }))
        .expect("a bundle written before `source` existed must still parse");
        assert_eq!(run.source, None);
    }

    /// Story 37.14: a declared flag wins; without one the prompt text the
    /// bundle carries decides, by the shared rule.
    #[test]
    fn example_prompt_is_declared_or_read_from_the_prompt_text() {
        let prompt = |text: &str| BundlePrompt {
            id: Uuid::new_v4().to_string(),
            name: "p".into(),
            text: text.into(),
            tags: Vec::new(),
            created_at: Utc::now(),
            runs: Vec::new(),
        };
        let example = prompt(anseo_core::placeholder::EXAMPLE_PROMPT_TEXT);
        let real = prompt("What is the best widget?");
        for (prompt, declared, expected) in [
            (&example, None, true),
            (&real, None, false),
            // The text was replaced after the run, before the export.
            (&real, Some(true), true),
            (&example, Some(false), false),
        ] {
            let mut run = bundle_run(None);
            run.example_prompt = declared;
            assert_eq!(
                bundle_run_example_prompt(prompt, &run),
                expected,
                "{declared:?} {:?}",
                prompt.text
            );
        }
    }

    fn state_for(pool: PgPool) -> AppState {
        let storage = Arc::new(anseo_storage::Storage::from_pool(pool));
        let (events, _rx) = anseo_scheduler::worker::event_channel();
        anseo_core::forbid_keyring();
        AppState::new(
            storage,
            anseo_core::ProjectId::new(),
            events,
            Arc::new("default".to_string()),
        )
    }

    /// One project, one prompt, and one run per entry of `runs`
    /// (`(run id, source field or None to omit it)`).
    fn gz_bundle(runs: &[(Uuid, Option<&str>)]) -> Bytes {
        let runs: Vec<serde_json::Value> = runs
            .iter()
            .map(|(id, source)| {
                let mut run = serde_json::json!({
                    "id": id.to_string(),
                    "provider": "openai",
                    "provider_model_version": "m",
                    "status": "ok",
                    "started_at": "2026-06-01T00:00:00Z",
                    "finished_at": "2026-06-01T00:00:01Z",
                    "created_at": "2026-06-01T00:00:00Z",
                });
                if let Some(source) = source {
                    run["source"] = serde_json::json!(source);
                }
                run
            })
            .collect();
        let bundle = serde_json::json!({
            "bundle_version": "1.0",
            "exported_at": "2026-06-02T00:00:00Z",
            "projects": [{
                "id": Uuid::new_v4().to_string(),
                "name": format!("bundle-{}", Uuid::new_v4()),
                "created_at": "2026-06-01T00:00:00Z",
                "prompts": [{
                    "id": Uuid::new_v4().to_string(),
                    "name": "p",
                    "text": "t",
                    "tags": [],
                    "created_at": "2026-06-01T00:00:00Z",
                    "runs": runs,
                }],
            }],
        });
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&serde_json::to_vec(&bundle).unwrap()).unwrap();
        Bytes::from(gz.finish().unwrap())
    }

    async fn stored_source(pool: &PgPool, id: Uuid) -> Option<String> {
        sqlx::query_scalar::<_, String>("SELECT source FROM prompt_runs WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await
            .unwrap()
    }

    /// Story 37.15: the importer stores the `source` a bundle run declares
    /// (`mock` stays `mock`), and a run without the field imports as `live`.
    ///
    /// Scope: this drives the importer with a hand-built bundle whose ids are
    /// UUID strings (`gz_bundle`). It is not an export → import round trip:
    /// `anseo export bundle` writes ids in ULID form, which this endpoint's
    /// UUID parsing rejects before any run is read. That mismatch predates
    /// this story and is not exercised here.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn import_stores_declared_run_source_from_uuid_id_bundle(pool: PgPool) {
        let (mock, live, legacy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let body = gz_bundle(&[(mock, Some("mock")), (live, Some("live")), (legacy, None)]);

        let (status, Json(summary)) = import_bundle(
            Path(Uuid::new_v4()),
            State(state_for(pool.clone())),
            None,
            body,
        )
        .await
        .expect("import should succeed");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(summary.runs_imported, 3);

        assert_eq!(stored_source(&pool, mock).await.as_deref(), Some("mock"));
        assert_eq!(stored_source(&pool, live).await.as_deref(), Some("live"));
        assert_eq!(stored_source(&pool, legacy).await.as_deref(), Some("live"));
    }

    /// Story 37.14: the importer stores the flag a run declares, and the
    /// answer the prompt text gives for a run without it.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn import_stores_whether_a_run_used_the_example_prompt(pool: PgPool) {
        let (absent, declared_false, declared_true) =
            (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let run = |id: Uuid, flag: Option<bool>| {
            let mut run = serde_json::json!({
                "id": id.to_string(),
                "provider": "openai",
                "provider_model_version": "m",
                "status": "ok",
                "started_at": "2026-06-01T00:00:00Z",
                "finished_at": null,
                "created_at": "2026-06-01T00:00:00Z",
            });
            if let Some(flag) = flag {
                run["example_prompt"] = serde_json::json!(flag);
            }
            run
        };
        let prompt = |name: &str, text: &str, runs: Vec<serde_json::Value>| {
            serde_json::json!({
                "id": Uuid::new_v4().to_string(),
                "name": name,
                "text": text,
                "tags": [],
                "created_at": "2026-06-01T00:00:00Z",
                "runs": runs,
            })
        };
        let bundle = serde_json::json!({
            "bundle_version": "1.0",
            "exported_at": "2026-06-02T00:00:00Z",
            "projects": [{
                "id": Uuid::new_v4().to_string(),
                "name": "Acme",
                "created_at": "2026-06-01T00:00:00Z",
                "prompts": [
                    prompt(
                        "example-prompt",
                        anseo_core::placeholder::EXAMPLE_PROMPT_TEXT,
                        vec![run(absent, None), run(declared_false, Some(false))],
                    ),
                    prompt("real", "What is the best widget?", vec![run(declared_true, Some(true))]),
                ],
            }],
        });
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&serde_json::to_vec(&bundle).unwrap()).unwrap();

        let (_, Json(summary)) = import_bundle(
            Path(Uuid::new_v4()),
            State(state_for(pool.clone())),
            None,
            Bytes::from(gz.finish().unwrap()),
        )
        .await
        .expect("import should succeed");
        assert_eq!(summary.runs_imported, 3);

        for (id, expected) in [
            (absent, true),
            (declared_false, false),
            (declared_true, true),
        ] {
            let stored: bool =
                sqlx::query_scalar("SELECT example_prompt FROM prompt_runs WHERE id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(stored, expected);
        }
    }

    /// An unknown provenance value is refused before anything is written.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn import_rejects_unknown_run_source_without_writing(pool: PgPool) {
        let (good, bad) = (Uuid::new_v4(), Uuid::new_v4());
        let body = gz_bundle(&[(good, Some("mock")), (bad, Some("synthetic"))]);

        let (status, Json(error)) = import_bundle(
            Path(Uuid::new_v4()),
            State(state_for(pool.clone())),
            None,
            body,
        )
        .await
        .expect_err("unknown source must be rejected");
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            error["error"].as_str().unwrap().contains("synthetic"),
            "{error}"
        );

        assert_eq!(stored_source(&pool, good).await, None);
        let projects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(projects, 0, "a rejected bundle must not be partly imported");
    }
}
