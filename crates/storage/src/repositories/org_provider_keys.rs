//! Story 60.3 — Encrypted BYO API key vault repository.
//!
//! Each row's payload is AES-256-GCM encrypted with a master key read from
//! `ANSEO_PROVIDER_KEY_MASTER_KEY`.  The AAD binds the ciphertext to the
//! row's identity (`id`, `org_id`, `project_id`, `provider`) so moving
//! ciphertext to a different row causes decryption to fail.
//!
//! All queries run runtime SQL (not compile-time macros) for `SQLX_OFFLINE=true`
//! compatibility. Every mutating query sets `app.org` via `begin_in_org` for RLS.

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use anseo_core::vault_cipher::{self, VaultCipherError};
use anseo_core::Secret;

use crate::repositories::org_scope::begin_in_org;

// ---------------------------------------------------------------------------
// Public domain types
// ---------------------------------------------------------------------------

/// Metadata returned by GET/list (never includes plaintext key or ciphertext).
#[derive(Debug, Clone)]
pub struct ProviderKeyRow {
    pub id: Uuid,
    pub org_id: Uuid,
    pub project_id: Option<Uuid>,
    pub provider: String,
    pub key_hint: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum OrgProviderKeyError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("encryption/decryption error: {0}")]
    Cipher(#[from] VaultCipherError),
    #[error("invalid provider '{0}': must be one of openai/anthropic/gemini/perplexity/grok/mistral/openrouter")]
    InvalidProvider(String),
    #[error("key must be 8–4096 printable ASCII without whitespace")]
    InvalidKeyFormat,
}

/// Move a project's own keys to its new id inside the caller's transaction.
/// The ciphertext is bound to the project id, so each key is encrypted again
/// for the new one. Any failure leaves the transaction to roll back.
pub(crate) async fn move_project_keys(
    conn: &mut sqlx::PgConnection,
    old_project: Uuid,
    new_project: Uuid,
) -> Result<(), crate::Error> {
    let rows = sqlx::query(
        "SELECT id, org_id, provider, ciphertext, nonce FROM org_provider_keys \
         WHERE project_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(old_project)
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let master_key = vault_cipher::master_key_from_env()?;
    for row in rows {
        let id: Uuid = row.try_get("id")?;
        let org_id: Uuid = row.try_get("org_id")?;
        let provider: String = row.try_get("provider")?;
        let ciphertext: Vec<u8> = row.try_get("ciphertext")?;
        let nonce: Vec<u8> = row.try_get("nonce")?;
        let plaintext = vault_cipher::decrypt_key(
            &master_key,
            id,
            org_id,
            Some(old_project),
            &provider,
            &ciphertext,
            &nonce,
        )?;
        let (ciphertext, nonce) = vault_cipher::encrypt_key(
            &master_key,
            id,
            org_id,
            Some(new_project),
            &provider,
            &plaintext,
        )?;
        sqlx::query(
            "UPDATE org_provider_keys SET project_id = $2, ciphertext = $3, nonce = $4 WHERE id = $1",
        )
        .bind(id)
        .bind(new_project)
        .bind(&ciphertext)
        .bind(&nonce as &[u8])
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// OrgProviderKeysRepo
// ---------------------------------------------------------------------------

pub struct OrgProviderKeysRepo<'a> {
    pool: &'a sqlx::PgPool,
}

impl<'a> OrgProviderKeysRepo<'a> {
    pub fn new(pool: &'a sqlx::PgPool) -> Self {
        Self { pool }
    }

    // -----------------------------------------------------------------------
    // Upsert (create or rotate)
    // -----------------------------------------------------------------------

    /// Create a new BYO key (returns `true`) or atomically rotate an existing
    /// one (returns `false`).  Returns `(ProviderKeyRow, was_created)`.
    pub async fn upsert(
        &self,
        org_id: Uuid,
        project_id: Option<Uuid>,
        provider: &str,
        plaintext_key: &Secret,
    ) -> Result<(ProviderKeyRow, bool), OrgProviderKeyError> {
        validate_provider(provider)?;
        validate_key_format(plaintext_key.expose())?;

        let master_key = vault_cipher::master_key_from_env()?;
        let key_hint = last_four(plaintext_key.expose());
        let plaintext_bytes = plaintext_key.expose().as_bytes();

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        // Check for existing row (take a row lock to handle concurrent rotations).
        let existing: Option<Uuid> = match project_id {
            Some(pid) => {
                sqlx::query_scalar(
                    r#"SELECT id FROM org_provider_keys
                   WHERE org_id=$1 AND project_id=$2 AND provider=$3 FOR UPDATE"#,
                )
                .bind(org_id)
                .bind(pid)
                .bind(provider)
                .fetch_optional(&mut *tx)
                .await?
            }
            None => {
                sqlx::query_scalar(
                    r#"SELECT id FROM org_provider_keys
                   WHERE org_id=$1 AND project_id IS NULL AND provider=$2 FOR UPDATE"#,
                )
                .bind(org_id)
                .bind(provider)
                .fetch_optional(&mut *tx)
                .await?
            }
        };

        let result = if let Some(existing_id) = existing {
            // Rotation — re-encrypt with the EXISTING row's id as AAD.
            let (new_ct, new_nonce) = vault_cipher::encrypt_key(
                &master_key,
                existing_id,
                org_id,
                project_id,
                provider,
                plaintext_bytes,
            )?;

            let row = sqlx::query(
                r#"UPDATE org_provider_keys
                   SET ciphertext=$2, nonce=$3, key_hint=$4, updated_at=now()
                   WHERE id=$1
                   RETURNING id, org_id, project_id, provider, key_hint, created_at, updated_at"#,
            )
            .bind(existing_id)
            .bind(&new_ct)
            .bind(&new_nonce as &[u8])
            .bind(&key_hint)
            .fetch_one(&mut *tx)
            .await?;

            (map_row(&row)?, false)
        } else {
            // New row — generate a fresh id and encrypt with it as AAD.
            let new_id = Uuid::new_v4();
            let (ct, nonce) = vault_cipher::encrypt_key(
                &master_key,
                new_id,
                org_id,
                project_id,
                provider,
                plaintext_bytes,
            )?;

            let row = sqlx::query(
                r#"INSERT INTO org_provider_keys
                       (id, org_id, project_id, provider, ciphertext, nonce, key_hint)
                   VALUES ($1,$2,$3,$4,$5,$6,$7)
                   RETURNING id, org_id, project_id, provider, key_hint, created_at, updated_at"#,
            )
            .bind(new_id)
            .bind(org_id)
            .bind(project_id)
            .bind(provider)
            .bind(&ct)
            .bind(&nonce as &[u8])
            .bind(&key_hint)
            .fetch_one(&mut *tx)
            .await?;

            (map_row(&row)?, true)
        };

        tx.commit().await?;
        Ok(result)
    }

    // -----------------------------------------------------------------------
    // Read metadata
    // -----------------------------------------------------------------------

    /// List key metadata for a project's own keys plus the org-wide defaults.
    /// Never returns ciphertext or plaintext.
    pub async fn list_for_project(
        &self,
        org_id: Uuid,
        project_id: Uuid,
    ) -> Result<Vec<ProviderKeyRow>, OrgProviderKeyError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let rows = sqlx::query(
            r#"SELECT id, org_id, project_id, provider, key_hint, created_at, updated_at
               FROM org_provider_keys
               WHERE org_id=$1 AND (project_id=$2 OR project_id IS NULL)
                 AND provider <> 'analytics_llm'
               ORDER BY provider, project_id NULLS LAST"#,
        )
        .bind(org_id)
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.rollback().await.ok();

        rows.iter().map(map_row).collect()
    }

    // -----------------------------------------------------------------------
    // Runtime decrypt for dispatch
    // -----------------------------------------------------------------------

    /// Resolve and decrypt the best key for a (org, project, provider) run.
    ///
    /// A project-scoped key takes precedence over the org-wide default.
    /// Returns `None` when no key is stored; returns `Err` on cipher failure.
    pub async fn decrypt_for_run(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<Option<Secret>, OrgProviderKeyError> {
        validate_provider(provider)?;
        let master_key = vault_cipher::master_key_from_env()?;

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let maybe_row = sqlx::query(
            r#"SELECT id, org_id, project_id, provider, ciphertext, nonce
               FROM org_provider_keys
               WHERE org_id=$1 AND provider=$2
                 AND (project_id=$3 OR project_id IS NULL)
               ORDER BY project_id NULLS LAST
               LIMIT 1"#,
        )
        .bind(org_id)
        .bind(provider)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.rollback().await.ok();

        let Some(row) = maybe_row else {
            return Ok(None);
        };

        let row_id: Uuid = row.try_get("id")?;
        let row_org_id: Uuid = row.try_get("org_id")?;
        let row_project_id: Option<Uuid> = row.try_get("project_id")?;
        let row_provider: String = row.try_get("provider")?;
        let ciphertext: Vec<u8> = row.try_get("ciphertext")?;
        let nonce: Vec<u8> = row.try_get("nonce")?;

        let plaintext = vault_cipher::decrypt_key(
            &master_key,
            row_id,
            row_org_id,
            row_project_id,
            &row_provider,
            &ciphertext,
            &nonce,
        )?;

        let s = String::from_utf8(plaintext).map_err(|_| VaultCipherError::DecryptFailed)?;
        Ok(Some(Secret::new(s)))
    }

    // -----------------------------------------------------------------------
    // Delete
    // -----------------------------------------------------------------------

    /// Hard-delete a specific key. Returns `true` if deleted, `false` if not found.
    /// Deleting a project-scoped key never touches the org-wide key.
    pub async fn delete(
        &self,
        org_id: Uuid,
        project_id: Option<Uuid>,
        provider: &str,
    ) -> Result<bool, OrgProviderKeyError> {
        validate_provider(provider)?;

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let result = match project_id {
            Some(pid) => sqlx::query(
                "DELETE FROM org_provider_keys WHERE org_id=$1 AND project_id=$2 AND provider=$3",
            )
            .bind(org_id)
            .bind(pid)
            .bind(provider)
            .execute(&mut *tx)
            .await?,
            None => sqlx::query(
                "DELETE FROM org_provider_keys WHERE org_id=$1 AND project_id IS NULL AND provider=$2",
            )
            .bind(org_id)
            .bind(provider)
            .execute(&mut *tx)
            .await?,
        };

        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    // -----------------------------------------------------------------------
    // Utility
    // -----------------------------------------------------------------------

    /// Check whether any BYO key (project-scoped OR org-wide) exists for the
    /// given `provider` without decrypting it or checking plan eligibility.
    /// Used by `"auto"` credential mode to decide whether BYOK resolution should
    /// be attempted.
    ///
    /// Runs inside `begin_in_org` so the RLS policy on `org_provider_keys`
    /// (`FORCE ROW LEVEL SECURITY`) is enforced correctly under the production
    /// `NOSUPERUSER NOBYPASSRLS` role. Without this, the query always returns
    /// false in production.
    pub async fn has_key_for_provider(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<bool, OrgProviderKeyError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM org_provider_keys \
             WHERE org_id = $1 AND provider = $2 \
             AND (project_id = $3 OR project_id IS NULL)",
        )
        .bind(org_id)
        .bind(provider)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.rollback().await.ok();
        Ok(count > 0)
    }

    /// Returns `true` if any key exists for the given (org, project_or_org_wide, provider).
    pub async fn has_key(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<bool, OrgProviderKeyError> {
        validate_provider(provider)?;
        let master_key = vault_cipher::master_key_from_env()?;
        let _ = master_key; // just validate it's present

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM org_provider_keys
               WHERE org_id=$1 AND provider=$2
                 AND (project_id=$3 OR project_id IS NULL)"#,
        )
        .bind(org_id)
        .bind(provider)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.rollback().await.ok();
        Ok(count > 0)
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn map_row(row: &sqlx::postgres::PgRow) -> Result<ProviderKeyRow, OrgProviderKeyError> {
    Ok(ProviderKeyRow {
        id: row.try_get("id")?,
        org_id: row.try_get("org_id")?,
        project_id: row.try_get("project_id")?,
        provider: row.try_get("provider")?,
        key_hint: row.try_get("key_hint")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn last_four(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() >= 4 {
        chars[chars.len() - 4..].iter().collect()
    } else {
        s.to_string()
    }
}

fn validate_key_format(key: &str) -> Result<(), OrgProviderKeyError> {
    let n = key.len();
    if !(8..=4096).contains(&n) {
        return Err(OrgProviderKeyError::InvalidKeyFormat);
    }
    for c in key.chars() {
        if !c.is_ascii() || c.is_ascii_whitespace() || c.is_ascii_control() {
            return Err(OrgProviderKeyError::InvalidKeyFormat);
        }
    }
    Ok(())
}

const VALID_PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "gemini",
    "perplexity",
    "grok",
    "mistral",
    "openrouter",
];

fn validate_provider(provider: &str) -> Result<(), OrgProviderKeyError> {
    if VALID_PROVIDERS.contains(&provider) {
        Ok(())
    } else {
        Err(OrgProviderKeyError::InvalidProvider(provider.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_four_long() {
        assert_eq!(last_four("sk-abcdefgh"), "efgh");
    }

    #[test]
    fn last_four_short() {
        assert_eq!(last_four("abc"), "abc");
    }

    #[test]
    fn validate_key_too_short() {
        assert!(matches!(
            validate_key_format("short"),
            Err(OrgProviderKeyError::InvalidKeyFormat)
        ));
    }

    #[test]
    fn validate_key_with_whitespace() {
        assert!(matches!(
            validate_key_format("sk-abc defg"),
            Err(OrgProviderKeyError::InvalidKeyFormat)
        ));
    }

    #[test]
    fn validate_key_valid() {
        assert!(validate_key_format("sk-abcdefgh").is_ok());
    }

    #[test]
    fn validate_provider_valid() {
        for p in VALID_PROVIDERS {
            assert!(validate_provider(p).is_ok());
        }
    }

    #[test]
    fn validate_provider_invalid() {
        assert!(matches!(
            validate_provider("plugin:foo"),
            Err(OrgProviderKeyError::InvalidProvider(_))
        ));
    }
}
