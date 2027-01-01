use anseo_core::ids::{PromptId, PromptRunId};
use sqlx::{PgPool, Postgres, Transaction};

use crate::error::Error;
use crate::models::PromptRunRow;

pub struct PromptRunRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> PromptRunRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert(&self, row: &PromptRunRow) -> Result<PromptRunId, Error> {
        let mut tx = self.pool.begin().await?;
        let id = self.insert_in_tx(&mut tx, row).await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Runtime query (not the compile-time macro), like the other
    /// `prompt_runs` writers, so the offline `.sqlx/` cache does not track this
    /// table's column list. `source` is always written explicitly: the column
    /// default (`'live'`) is never relied on from Rust. The same holds for
    /// `example_prompt`.
    pub async fn insert_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        row: &PromptRunRow,
    ) -> Result<PromptRunId, Error> {
        sqlx::query(
            r#"
            INSERT INTO prompt_runs (
                id,
                prompt_id,
                provider,
                provider_model_version,
                provider_region,
                started_at,
                finished_at,
                raw_response,
                request_parameters,
                status,
                error_kind,
                source,
                example_prompt,
                organization_id,
                tenant_id,
                created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
            "#,
        )
        .bind(row.id)
        .bind(row.prompt_id)
        .bind(&row.provider)
        .bind(&row.provider_model_version)
        .bind(&row.provider_region)
        .bind(row.started_at)
        .bind(row.finished_at)
        .bind(&row.raw_response)
        .bind(&row.request_parameters)
        .bind(&row.status)
        .bind(&row.error_kind)
        .bind(row.source.as_wire_str())
        .bind(row.example_prompt)
        .bind(row.organization_id)
        .bind(row.tenant_id)
        .bind(row.created_at)
        .execute(&mut **tx)
        .await?;
        Ok(row.id)
    }

    /// Prompt Runs for a prompt with `started_at >= since` (Story 19.6
    /// EngineInput window aggregation). Runtime `query_as` to keep the offline
    /// `.sqlx/` cache untouched.
    pub async fn list_by_prompt_since(
        &self,
        prompt_id: PromptId,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<PromptRunRow>, Error> {
        let pid = uuid::Uuid::from_bytes(prompt_id.into_ulid().to_bytes());
        let rows = sqlx::query_as::<_, PromptRunRow>(
            r#"
            SELECT id, prompt_id, provider, provider_model_version, provider_region,
                   started_at, finished_at, raw_response, request_parameters,
                   status, error_kind, source, example_prompt,
                   organization_id, tenant_id, created_at
            FROM prompt_runs
            WHERE prompt_id = $1 AND started_at >= $2
            ORDER BY started_at, id
            "#,
        )
        .bind(pid)
        .bind(since)
        .fetch_all(self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn get(&self, id: PromptRunId) -> Result<Option<PromptRunRow>, Error> {
        let row = sqlx::query_as::<_, PromptRunRow>(
            r#"
            SELECT id, prompt_id, provider, provider_model_version, provider_region,
                   started_at, finished_at, raw_response, request_parameters,
                   status, error_kind, source, example_prompt,
                   organization_id, tenant_id, created_at
            FROM prompt_runs
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }
}
