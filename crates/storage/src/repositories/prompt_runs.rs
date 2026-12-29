use crate::tenant::TenantPool;
use anseo_core::ids::{PromptId, PromptRunId};
use sqlx::{Postgres, Transaction};

use crate::error::Error;
use crate::models::PromptRunRow;

pub struct PromptRunRepo<'a> {
    pool: TenantPool<'a>,
}

impl<'a> PromptRunRepo<'a> {
    pub fn new(pool: impl Into<TenantPool<'a>>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn insert(&self, row: &PromptRunRow) -> Result<PromptRunId, Error> {
        let mut tx = self.pool.begin().await?;
        let id = self.insert_in_tx(&mut tx, row).await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn insert_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        row: &PromptRunRow,
    ) -> Result<PromptRunId, Error> {
        sqlx::query!(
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
                organization_id,
                tenant_id,
                created_at,
                org_id
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                COALESCE((SELECT org_id FROM prompts WHERE id = $2), default_org_id())
            )
            "#,
            row.id as PromptRunId,
            row.prompt_id as PromptId,
            row.provider,
            row.provider_model_version,
            row.provider_region,
            row.started_at,
            row.finished_at,
            row.raw_response,
            row.request_parameters,
            row.status,
            row.error_kind,
            row.organization_id,
            row.tenant_id,
            row.created_at,
        )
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
                   status, error_kind, organization_id, tenant_id, created_at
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
        let row = sqlx::query_as!(
            PromptRunRow,
            r#"
            SELECT
                id                     AS "id: PromptRunId",
                prompt_id              AS "prompt_id: PromptId",
                provider,
                provider_model_version,
                provider_region,
                started_at,
                finished_at,
                raw_response,
                request_parameters,
                status,
                error_kind,
                organization_id,
                tenant_id,
                created_at
            FROM prompt_runs
            WHERE id = $1
            "#,
            id as PromptRunId,
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }
}
