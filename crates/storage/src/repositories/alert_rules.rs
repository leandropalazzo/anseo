//! Story 31-1 — Alert-rules repository.
//!
//! Runtime `sqlx::query_as` / `query` (no compile-time `query!` macros), to
//! match the workspace's no-offline-cache discipline for the newer tables.
//! Borrows `&PgPool` like the sibling repos (`PromptRepo`, `ProjectRepo`).

use crate::tenant::TenantPool;
use anseo_core::ids::ProjectId;
use sqlx::types::Json;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AlertRuleRecord {
    pub id: Uuid,
    pub name: String,
    /// Maps to the UI `on` condition-expression field.
    pub condition: String,
    pub target: String,
    pub channels: Json<Vec<String>>,
    pub status: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub struct AlertRulesRepo<'a> {
    pool: TenantPool<'a>,
}

impl<'a> AlertRulesRepo<'a> {
    pub fn new(pool: impl Into<TenantPool<'a>>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn list(&self, project_id: ProjectId) -> Result<Vec<AlertRuleRecord>, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRecord>(
            "SELECT id, name, condition, target, channels, status, created_at \
             FROM alert_rules WHERE project_id = $1 ORDER BY created_at DESC",
        )
        .bind(project_id)
        .fetch_all(self.pool)
        .await
    }

    pub async fn create(
        &self,
        project_id: ProjectId,
        name: &str,
        condition: &str,
        target: &str,
        channels: &[String],
    ) -> Result<AlertRuleRecord, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRecord>(
            "INSERT INTO alert_rules (project_id, name, condition, target, channels, org_id) \
             VALUES ($1, $2, $3, $4, $5, \
                     COALESCE((SELECT org_id FROM projects WHERE id = $1), default_org_id())) \
             RETURNING id, name, condition, target, channels, status, created_at",
        )
        .bind(project_id)
        .bind(name)
        .bind(condition)
        .bind(target)
        .bind(Json(channels.to_vec()))
        .fetch_one(self.pool)
        .await
    }

    pub async fn set_status(
        &self,
        project_id: ProjectId,
        name: &str,
        status: &str,
    ) -> Result<Option<AlertRuleRecord>, sqlx::Error> {
        sqlx::query_as::<_, AlertRuleRecord>(
            "UPDATE alert_rules SET status = $3 WHERE project_id = $1 AND name = $2 \
             RETURNING id, name, condition, target, channels, status, created_at",
        )
        .bind(project_id)
        .bind(name)
        .bind(status)
        .fetch_optional(self.pool)
        .await
    }

    pub async fn delete(&self, project_id: ProjectId, name: &str) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM alert_rules WHERE project_id = $1 AND name = $2")
            .bind(project_id)
            .bind(name)
            .execute(self.pool)
            .await?;
        Ok(res.rows_affected())
    }
}
