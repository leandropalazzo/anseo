//! Story 27.6 — Governed admin impersonation grants repository.
//!
//! impersonation_grants is under row-level security keyed on target_org_id
//! (migration 20261214210000). Every method runs in a transaction scoped to
//! the grant's target org and also filters on target_org_id explicitly.

use crate::tenant::TenantPool;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::repositories::org_scope::begin_in_org;

type GrantRow = (
    Uuid,
    Uuid,
    Uuid,
    Uuid,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    String,
    DateTime<Utc>,
);

#[derive(Debug, Clone, serde::Serialize)]
pub struct ImpersonationGrant {
    pub id: Uuid,
    pub support_operator_id: Uuid,
    pub target_org_id: Uuid,
    pub granted_by: Uuid,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub reason: String,
    pub created_at: DateTime<Utc>,
}

pub struct ImpersonationRepo<'a> {
    pool: TenantPool<'a>,
}

impl<'a> ImpersonationRepo<'a> {
    pub fn new(pool: impl Into<TenantPool<'a>>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn create(
        &self,
        support_operator_id: Uuid,
        target_org_id: Uuid,
        granted_by: Uuid,
        expires_at: DateTime<Utc>,
        reason: &str,
    ) -> Result<ImpersonationGrant, sqlx::Error> {
        let mut tx = begin_in_org(self.pool, target_org_id).await?;
        let row: GrantRow = sqlx::query_as(
            r#"
                INSERT INTO impersonation_grants
                    (support_operator_id, target_org_id, granted_by, expires_at, reason)
                VALUES ($1, $2, $3, $4, $5)
                RETURNING id, support_operator_id, target_org_id, granted_by,
                          expires_at, revoked_at, reason, created_at
                "#,
        )
        .bind(support_operator_id)
        .bind(target_org_id)
        .bind(granted_by)
        .bind(expires_at)
        .bind(reason)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(ImpersonationGrant {
            id: row.0,
            support_operator_id: row.1,
            target_org_id: row.2,
            granted_by: row.3,
            expires_at: row.4,
            revoked_at: row.5,
            reason: row.6,
            created_at: row.7,
        })
    }

    /// Find a valid (non-expired, non-revoked) grant for a support operator
    /// in the target org.
    pub async fn find_active(
        &self,
        grant_id: Uuid,
        support_operator_id: Uuid,
        target_org_id: Uuid,
    ) -> Result<Option<ImpersonationGrant>, sqlx::Error> {
        let mut tx = begin_in_org(self.pool, target_org_id).await?;
        let row: Option<GrantRow> = sqlx::query_as(
            r#"
                SELECT id, support_operator_id, target_org_id, granted_by,
                       expires_at, revoked_at, reason, created_at
                FROM impersonation_grants
                WHERE id = $1
                  AND support_operator_id = $2
                  AND target_org_id = $3
                  AND expires_at > now()
                  AND revoked_at IS NULL
                "#,
        )
        .bind(grant_id)
        .bind(support_operator_id)
        .bind(target_org_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(row.map(|r| ImpersonationGrant {
            id: r.0,
            support_operator_id: r.1,
            target_org_id: r.2,
            granted_by: r.3,
            expires_at: r.4,
            revoked_at: r.5,
            reason: r.6,
            created_at: r.7,
        }))
    }

    /// Revoke an active grant of the support operator in the target org.
    /// Returns false when no such grant exists in that org.
    pub async fn revoke(
        &self,
        grant_id: Uuid,
        support_operator_id: Uuid,
        target_org_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = begin_in_org(self.pool, target_org_id).await?;
        let result = sqlx::query(
            r#"
            UPDATE impersonation_grants
            SET revoked_at = now()
            WHERE id = $1
              AND support_operator_id = $2
              AND target_org_id = $3
              AND revoked_at IS NULL
            "#,
        )
        .bind(grant_id)
        .bind(support_operator_id)
        .bind(target_org_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_for_org(
        &self,
        target_org_id: Uuid,
        limit: i64,
    ) -> Result<Vec<ImpersonationGrant>, sqlx::Error> {
        let mut tx = begin_in_org(self.pool, target_org_id).await?;
        let rows: Vec<GrantRow> = sqlx::query_as(
            r#"
                SELECT id, support_operator_id, target_org_id, granted_by,
                       expires_at, revoked_at, reason, created_at
                FROM impersonation_grants
                WHERE target_org_id = $1
                ORDER BY created_at DESC
                LIMIT $2
                "#,
        )
        .bind(target_org_id)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(rows
            .into_iter()
            .map(|r| ImpersonationGrant {
                id: r.0,
                support_operator_id: r.1,
                target_org_id: r.2,
                granted_by: r.3,
                expires_at: r.4,
                revoked_at: r.5,
                reason: r.6,
                created_at: r.7,
            })
            .collect())
    }
}
