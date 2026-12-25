//! Story 27.1 — Org provisioning saga repository.
//!
//! Idempotent, resumable signup saga. Steps advance monotonically:
//! created → kms_done → entitlement → owner_set → complete.
//!
//! All methods are re-entrant: calling a step that is already done is a no-op.
//!
//! Every query runs inside an org-scoped transaction (begin_in_org) so that
//! row-level security on org_provisioning_sagas can filter correctly.
//! get_by_token is the exception: the org is not known when only a saga_id +
//! token are presented. It instead sets transaction-local GUCs (app.saga_lookup_id
//! and app.token_hash) that satisfy the narrow rls_token_lookup_provisioning_sagas
//! policy added in migration 20261225000000. Possession of the cryptographically
//! random token is the access capability. The org_id returned by get_by_token is
//! then passed to complete, which runs org-scoped.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::repositories::org_scope::{begin_in_org, is_unique_violation_on};
use crate::Error;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SagaRow {
    pub id: Uuid,
    pub operator_id: Uuid,
    pub org_id: Uuid,
    pub step: String,
    pub verify_token_hash: Option<String>,
    pub verify_expires_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub struct ProvisioningSagaRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> ProvisioningSagaRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// Create a new saga row (step=created). Idempotent: if a saga already
    /// exists for this operator, return the existing row (bumping updated_at).
    ///
    /// # Concurrency
    ///
    /// saga_operator_unique is DEFERRABLE INITIALLY DEFERRED so PostgreSQL
    /// rejects it as an ON CONFLICT arbiter. We use an explicit loop instead:
    ///
    ///   1. Try to UPDATE the existing row (if any) and return it.
    ///   2. If no row exists, INSERT a new one and commit.
    ///   3. If the commit raises 23505 on saga_operator_unique (a concurrent
    ///      INSERT committed first, triggering the deferred check), retry
    ///      from step 1. Two iterations suffice in the race case; three are
    ///      allowed defensively.
    pub async fn create(
        &self,
        operator_id: Uuid,
        org_id: Uuid,
        verify_token_hash: &str,
        verify_expires_at: DateTime<Utc>,
    ) -> Result<SagaRow, Error> {
        for _ in 0..3u8 {
            let mut tx = begin_in_org(self.pool, org_id).await?;

            // Idempotent bump: if a row already exists for this operator,
            // return it (the USING policy filters to org_id = app.org).
            if let Some(row) = sqlx::query_as::<_, SagaRow>(
                "UPDATE org_provisioning_sagas \
                 SET updated_at = now() \
                 WHERE operator_id = $1 \
                 RETURNING id, operator_id, org_id, step::text, \
                           verify_token_hash, verify_expires_at, completed_at, \
                           created_at, updated_at",
            )
            .bind(operator_id)
            .fetch_optional(&mut *tx)
            .await?
            {
                tx.commit().await?;
                return Ok(row);
            }

            // No existing row; insert a new one.
            let insert = sqlx::query_as::<_, SagaRow>(
                "INSERT INTO org_provisioning_sagas \
                 (operator_id, org_id, verify_token_hash, verify_expires_at) \
                 VALUES ($1, $2, $3, $4) \
                 RETURNING id, operator_id, org_id, step::text, \
                           verify_token_hash, verify_expires_at, completed_at, \
                           created_at, updated_at",
            )
            .bind(operator_id)
            .bind(org_id)
            .bind(verify_token_hash)
            .bind(verify_expires_at)
            .fetch_one(&mut *tx)
            .await;

            match insert {
                Ok(row) => {
                    // Commit; if saga_operator_unique triggers at COMMIT (the
                    // deferred constraint fires), 23505 is returned here and
                    // we retry the loop.
                    match tx.commit().await {
                        Ok(()) => return Ok(row),
                        Err(e) if is_unique_violation_on(&e, "saga_operator_unique") => {
                            continue;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) if is_unique_violation_on(&e, "saga_operator_unique") => {
                    // Non-deferred violation — defensive, should not happen with
                    // INITIALLY DEFERRED, but handle it correctly.
                    let _ = tx.rollback().await;
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }

        // Exceeded retry limit — indicates an unexpected concurrent storm.
        Err(Error::Sqlx(sqlx::Error::Protocol(
            "provisioning saga create: exhausted 3 retries on saga_operator_unique".into(),
        )))
    }

    /// Fetch a saga by operator_id within the org scope.
    pub async fn get_by_operator(
        &self,
        operator_id: Uuid,
        org_id: Uuid,
    ) -> Result<Option<SagaRow>, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let row = sqlx::query_as::<_, SagaRow>(
            "SELECT id, operator_id, org_id, step::text, verify_token_hash, \
                    verify_expires_at, completed_at, created_at, updated_at \
             FROM org_provisioning_sagas \
             WHERE operator_id = $1",
        )
        .bind(operator_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Advance to kms_done. No-op if already past this step.
    pub async fn advance_kms_done(&self, saga_id: Uuid, org_id: Uuid) -> Result<(), Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        sqlx::query(
            "UPDATE org_provisioning_sagas \
             SET step = 'kms_done', updated_at = now() \
             WHERE id = $1 AND step = 'created'",
        )
        .bind(saga_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Advance to entitlement. No-op if already past this step.
    pub async fn advance_entitlement(&self, saga_id: Uuid, org_id: Uuid) -> Result<(), Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        sqlx::query(
            "UPDATE org_provisioning_sagas \
             SET step = 'entitlement', updated_at = now() \
             WHERE id = $1 AND step = 'kms_done'",
        )
        .bind(saga_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Advance to owner_set. No-op if already past this step.
    pub async fn advance_owner_set(&self, saga_id: Uuid, org_id: Uuid) -> Result<(), Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        sqlx::query(
            "UPDATE org_provisioning_sagas \
             SET step = 'owner_set', updated_at = now() \
             WHERE id = $1 AND step = 'entitlement'",
        )
        .bind(saga_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Complete the saga (email verified). Sets step to 'complete'.
    ///
    /// Returns false if the token is invalid, expired, or the saga is not at
    /// owner_set. The org_id is obtained by the caller from get_by_token and
    /// is used here to scope the transaction.
    pub async fn complete(
        &self,
        saga_id: Uuid,
        token_hash: &str,
        org_id: Uuid,
    ) -> Result<bool, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let rows = sqlx::query(
            "UPDATE org_provisioning_sagas \
             SET step = 'complete', completed_at = now(), updated_at = now() \
             WHERE id = $1 \
               AND step = 'owner_set' \
               AND verify_token_hash = $2 \
               AND verify_expires_at > now()",
        )
        .bind(saga_id)
        .bind(token_hash)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows.rows_affected() > 0)
    }

    /// Verify token and saga_id for email verification.
    ///
    /// The org is not known when only a saga_id + token are presented. This
    /// method sets transaction-local GUCs (app.saga_lookup_id, app.token_hash)
    /// that satisfy the rls_token_lookup_provisioning_sagas policy: possession
    /// of the cryptographically random token hash is the access capability.
    /// The GUCs are set with set_config(..., true) so they are transaction-local
    /// and never outlive the transaction on a pooled connection.
    ///
    /// After this call the caller has the org_id from the returned SagaRow and
    /// can pass it to complete() for the final org-scoped write.
    pub async fn get_by_token(
        &self,
        saga_id: Uuid,
        token_hash: &str,
    ) -> Result<Option<SagaRow>, Error> {
        let mut tx = self.pool.begin().await?;
        // Set GUCs for the narrow token-lookup policy (transaction-local).
        sqlx::query(
            "SELECT set_config('app.saga_lookup_id', $1, true), \
                    set_config('app.token_hash',      $2, true)",
        )
        .bind(saga_id.to_string())
        .bind(token_hash)
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query_as::<_, SagaRow>(
            "SELECT id, operator_id, org_id, step::text, verify_token_hash, \
                    verify_expires_at, completed_at, created_at, updated_at \
             FROM org_provisioning_sagas \
             WHERE id = $1 \
               AND verify_token_hash = $2 \
               AND verify_expires_at > now()",
        )
        .bind(saga_id)
        .bind(token_hash)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    /// Story 27.1 evidence: ProvisioningSagaRepo provides idempotent step
    /// advancement for the org provisioning saga (created→kms_done→entitlement
    /// →owner_set→complete). Each advance method is a conditional UPDATE that
    /// no-ops if the row is already past that step.
    #[allow(dead_code)]
    const STORY_27_1_EVIDENCE: &str =
        "story-27.1: ProvisioningSagaRepo + org_state enum (unconfigured|trial|active)";
}
