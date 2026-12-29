//! Story 69.1 — Analytics Agent persistence: the atomic per-org fair-use
//! counter and the organization's BYOK endpoint configuration.
//!
//! The BYOK key lives in the Story 60.3 AES-256-GCM vault
//! (`org_provider_keys`) as an organization-wide `analytics_llm` entry. The
//! generic vault routes reject that provider name, so it is only reachable
//! through this repository and its plan and capability gates.
//!
//! Every query runs inside `begin_in_org` and also carries an explicit
//! organization predicate. Runtime SQL (no macros) keeps the offline cache
//! unchanged.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use anseo_core::vault_cipher::{self, VaultCipherError};
use anseo_core::Secret;

use crate::repositories::org_scope::{begin_in_org, resolve_project_org};

pub const ANALYTICS_LLM_PROVIDER: &str = "analytics_llm";

/// BYOK configuration metadata. Never carries key material.
#[derive(Debug, Clone)]
pub struct AnalyticsLlmConfigRow {
    pub base_url: String,
    pub model: String,
    pub use_managed_default: bool,
    pub key_hint: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, thiserror::Error)]
pub enum AnalyticsAgentError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("encryption/decryption error: {0}")]
    Cipher(#[from] VaultCipherError),
    #[error("key must be 8–4096 printable ASCII without whitespace")]
    InvalidKeyFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FairUseWindow {
    pub limit: u32,
    pub used: u32,
    pub reset_at: DateTime<Utc>,
}

impl FairUseWindow {
    pub fn remaining(&self) -> u32 {
        self.limit.saturating_sub(self.used)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FairUseState {
    pub admitted: bool,
    pub hour: FairUseWindow,
    pub day: FairUseWindow,
    /// Database clock at admission time.
    pub now: DateTime<Utc>,
}

pub struct AnalyticsAgentRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> AnalyticsAgentRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// The organization owning `project_id`, or `None` when unknown.
    pub async fn project_org(&self, project_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        resolve_project_org(self.pool, project_id).await
    }

    /// Count one question against both windows, or neither. Concurrent callers
    /// serialize on the counter rows, so the limits cannot be exceeded.
    pub async fn admit(
        &self,
        org_id: Uuid,
        hourly_limit: u32,
        daily_limit: u32,
    ) -> Result<FairUseState, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let clock = sqlx::query(
            "SELECT now() AS now, \
             date_trunc('hour', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' AS hour_start, \
             date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' AS day_start",
        )
        .fetch_one(&mut *tx)
        .await?;
        let now: DateTime<Utc> = clock.try_get("now")?;
        let hour_start: DateTime<Utc> = clock.try_get("hour_start")?;
        let day_start: DateTime<Utc> = clock.try_get("day_start")?;

        // Always hour first, then day: a fixed lock order cannot deadlock.
        let hour = bump(&mut tx, org_id, "hour", hour_start, hourly_limit).await?;
        let day = match hour {
            Some(_) => bump(&mut tx, org_id, "day", day_start, daily_limit).await?,
            None => None,
        };
        let admitted = hour.is_some() && day.is_some();
        let (hour_used, day_used) = if admitted {
            sqlx::query("DELETE FROM analytics_fair_use WHERE org_id = $1 AND window_start < $2")
                .bind(org_id)
                .bind(day_start - chrono::Duration::days(2))
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            (hour.unwrap_or(hourly_limit), day.unwrap_or(daily_limit))
        } else {
            tx.rollback().await?;
            let mut tx = begin_in_org(self.pool.into(), org_id).await?;
            let hour_used = used(&mut tx, org_id, "hour", hour_start).await?;
            let day_used = used(&mut tx, org_id, "day", day_start).await?;
            tx.rollback().await?;
            (hour_used, day_used)
        };

        Ok(FairUseState {
            admitted,
            hour: FairUseWindow {
                limit: hourly_limit,
                used: hour_used,
                reset_at: hour_start + chrono::Duration::hours(1),
            },
            day: FairUseWindow {
                limit: daily_limit,
                used: day_used,
                reset_at: day_start + chrono::Duration::days(1),
            },
            now,
        })
    }

    pub async fn byok_config(
        &self,
        org_id: Uuid,
    ) -> Result<Option<AnalyticsLlmConfigRow>, AnalyticsAgentError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let row = sqlx::query(
            "SELECT c.base_url, c.model, c.use_managed_default, c.updated_at, k.key_hint \
             FROM analytics_llm_configs c \
             LEFT JOIN org_provider_keys k ON k.org_id = c.org_id AND k.project_id IS NULL \
               AND k.provider = $2 \
             WHERE c.org_id = $1",
        )
        .bind(org_id)
        .bind(ANALYTICS_LLM_PROVIDER)
        .fetch_optional(&mut *tx)
        .await?;
        tx.rollback().await.ok();
        row.map(|r| {
            Ok(AnalyticsLlmConfigRow {
                base_url: r.try_get("base_url")?,
                model: r.try_get("model")?,
                use_managed_default: r.try_get("use_managed_default")?,
                key_hint: r.try_get("key_hint")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    /// Store endpoint, model and encrypted key in one transaction.
    pub async fn upsert_byok(
        &self,
        org_id: Uuid,
        base_url: &str,
        model: &str,
        key: &Secret,
    ) -> Result<(), AnalyticsAgentError> {
        let plain = key.expose();
        if !(8..=4096).contains(&plain.len()) || !plain.chars().all(|c| c.is_ascii_graphic()) {
            return Err(AnalyticsAgentError::InvalidKeyFormat);
        }
        let master_key = vault_cipher::master_key_from_env()?;
        let hint = plain[plain.len() - 4..].to_string();

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        // Serialize writers for this organization before choosing the row id,
        // which is part of the ciphertext's authenticated data.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(format!("analytics_llm:{org_id}"))
            .execute(&mut *tx)
            .await?;
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM org_provider_keys \
             WHERE org_id = $1 AND project_id IS NULL AND provider = $2",
        )
        .bind(org_id)
        .bind(ANALYTICS_LLM_PROVIDER)
        .fetch_optional(&mut *tx)
        .await?;
        let id = existing.unwrap_or_else(Uuid::new_v4);
        let (ciphertext, nonce) = vault_cipher::encrypt_key(
            &master_key,
            id,
            org_id,
            None,
            ANALYTICS_LLM_PROVIDER,
            plain.as_bytes(),
        )?;
        let sql = if existing.is_some() {
            "UPDATE org_provider_keys SET ciphertext = $4, nonce = $5, key_hint = $6, \
             updated_at = now() WHERE id = $1 AND org_id = $2 AND provider = $3"
        } else {
            "INSERT INTO org_provider_keys \
             (id, org_id, project_id, provider, ciphertext, nonce, key_hint) \
             VALUES ($1, $2, NULL, $3, $4, $5, $6)"
        };
        sqlx::query(sql)
            .bind(id)
            .bind(org_id)
            .bind(ANALYTICS_LLM_PROVIDER)
            .bind(&ciphertext)
            .bind(&nonce as &[u8])
            .bind(&hint)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO analytics_llm_configs (org_id, base_url, model) VALUES ($1, $2, $3) \
             ON CONFLICT (org_id) DO UPDATE SET base_url = EXCLUDED.base_url, \
             model = EXCLUDED.model, use_managed_default = false, updated_at = now()",
        )
        .bind(org_id)
        .bind(base_url)
        .bind(model)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Decrypt the organization's analytics key. Callers must have checked the
    /// current plan first.
    pub async fn decrypt_byok_key(
        &self,
        org_id: Uuid,
    ) -> Result<Option<Secret>, AnalyticsAgentError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let row = sqlx::query(
            "SELECT id, ciphertext, nonce FROM org_provider_keys \
             WHERE org_id = $1 AND project_id IS NULL AND provider = $2",
        )
        .bind(org_id)
        .bind(ANALYTICS_LLM_PROVIDER)
        .fetch_optional(&mut *tx)
        .await?;
        tx.rollback().await.ok();
        let Some(row) = row else {
            return Ok(None);
        };
        let master_key = vault_cipher::master_key_from_env()?;
        let plaintext = vault_cipher::decrypt_key(
            &master_key,
            row.try_get("id")?,
            org_id,
            None,
            ANALYTICS_LLM_PROVIDER,
            &row.try_get::<Vec<u8>, _>("ciphertext")?,
            &row.try_get::<Vec<u8>, _>("nonce")?,
        )?;
        let text = String::from_utf8(plaintext).map_err(|_| VaultCipherError::DecryptFailed)?;
        Ok(Some(Secret::new(text)))
    }

    /// Delete configuration and key. Returns `false` when nothing was stored.
    pub async fn delete_byok(&self, org_id: Uuid) -> Result<bool, AnalyticsAgentError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let config = sqlx::query("DELETE FROM analytics_llm_configs WHERE org_id = $1")
            .bind(org_id)
            .execute(&mut *tx)
            .await?;
        let key = sqlx::query(
            "DELETE FROM org_provider_keys \
             WHERE org_id = $1 AND project_id IS NULL AND provider = $2",
        )
        .bind(org_id)
        .bind(ANALYTICS_LLM_PROVIDER)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(config.rows_affected() + key.rows_affected() > 0)
    }

    /// Route future questions to the managed default. Does not touch the key.
    pub async fn use_managed_default(&self, org_id: Uuid) -> Result<bool, AnalyticsAgentError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let result = sqlx::query(
            "UPDATE analytics_llm_configs SET use_managed_default = true, updated_at = now() \
             WHERE org_id = $1",
        )
        .bind(org_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }
}

async fn bump(
    tx: &mut Transaction<'static, Postgres>,
    org_id: Uuid,
    kind: &str,
    start: DateTime<Utc>,
    limit: u32,
) -> Result<Option<u32>, sqlx::Error> {
    if limit == 0 {
        return Ok(None);
    }
    let used: Option<i32> = sqlx::query_scalar(
        "INSERT INTO analytics_fair_use AS f (org_id, window_kind, window_start, used) \
         VALUES ($1, $2, $3, 1) \
         ON CONFLICT (org_id, window_kind, window_start) \
         DO UPDATE SET used = f.used + 1 WHERE f.used < $4 \
         RETURNING used",
    )
    .bind(org_id)
    .bind(kind)
    .bind(start)
    .bind(i32::try_from(limit).unwrap_or(i32::MAX))
    .fetch_optional(&mut **tx)
    .await?;
    Ok(used.map(|u| u.unsigned_abs()))
}

async fn used(
    tx: &mut Transaction<'static, Postgres>,
    org_id: Uuid,
    kind: &str,
    start: DateTime<Utc>,
) -> Result<u32, sqlx::Error> {
    let used: Option<i32> = sqlx::query_scalar(
        "SELECT used FROM analytics_fair_use \
         WHERE org_id = $1 AND window_kind = $2 AND window_start = $3",
    )
    .bind(org_id)
    .bind(kind)
    .bind(start)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(used.map(i32::unsigned_abs).unwrap_or(0))
}
