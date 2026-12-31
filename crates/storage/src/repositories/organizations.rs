//! Story 20.8 — Organizations CRUD substrate.
//!
//! Provides basic CRUD operations for the `organizations` table. This is
//! the storage substrate for the `/v1/orgs` API surface (Epic 20 Phase 4).
//! Auth/RBAC enforcement is added in subsequent stories (21.1, 22.x).

use crate::tenant::TenantPool;
use anseo_core::ids::ProjectId;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::repositories::org_scope::{
    begin_in_org, is_row_security_violation, is_unique_violation_on,
};
use crate::Error;

/// Partial unique index enforcing one portal brand per operator
/// (migration 20260618220000_portal_grants.sql).
const PORTAL_UNIQUE_INDEX: &str = "brand_grants_portal_unique";

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrgRow {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub region: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct OrgsRepo<'a> {
    pool: TenantPool<'a>,
}

impl<'a> OrgsRepo<'a> {
    pub fn new(pool: impl Into<TenantPool<'a>>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn list(&self) -> Result<Vec<OrgRow>, Error> {
        let rows = sqlx::query_as::<_, OrgRow>(
            "SELECT id, slug, name, region, created_at, updated_at \
             FROM organizations \
             ORDER BY created_at ASC",
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<OrgRow>, Error> {
        let row = sqlx::query_as::<_, OrgRow>(
            "SELECT id, slug, name, region, created_at, updated_at \
             FROM organizations \
             WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }

    pub async fn get_by_slug(&self, slug: &str) -> Result<Option<OrgRow>, Error> {
        let row = sqlx::query_as::<_, OrgRow>(
            "SELECT id, slug, name, region, created_at, updated_at \
             FROM organizations \
             WHERE slug = $1",
        )
        .bind(slug)
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }

    pub async fn create(
        &self,
        slug: &str,
        name: &str,
        region: Option<&str>,
    ) -> Result<OrgRow, Error> {
        let row = sqlx::query_as::<_, OrgRow>(
            "INSERT INTO organizations (slug, name, region) \
             VALUES ($1, $2, $3) \
             RETURNING id, slug, name, region, created_at, updated_at",
        )
        .bind(slug)
        .bind(name)
        .bind(region)
        .fetch_one(self.pool)
        .await?;
        Ok(row)
    }

    /// List all projects (brands) belonging to a given org.
    /// Uses the `brands` VIEW which exposes `brand_id` as an alias for `id`.
    pub async fn list_brands(&self, org_id: Uuid) -> Result<Vec<OrgBrandRow>, Error> {
        let rows = sqlx::query_as::<_, OrgBrandRow>(
            "SELECT id, brand_id, name, site_url, created_at, archived_at \
             FROM brands \
             WHERE org_id = $1 AND archived_at IS NULL \
             ORDER BY created_at ASC",
        )
        .bind(org_id)
        .fetch_all(self.pool)
        .await?;
        Ok(rows)
    }

    /// True when an operator has a live grant for a brand in the org.
    ///
    /// Story 22.3: this is intentionally checked at request/list time, never
    /// cached at login, so revocations apply on the next request.
    pub async fn has_brand_grant(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        project_id: ProjectId,
    ) -> Result<bool, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (\
                SELECT 1 FROM brand_grants \
                WHERE org_id = $1 AND operator_id = $2 AND project_id = $3\
             )",
        )
        .bind(org_id)
        .bind(operator_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(exists)
    }

    /// List only brands granted to the operator. Owner/Admin callers should use
    /// [`list_brands`] instead; this method is for Operator/Viewer scoping.
    pub async fn list_brands_granted_to(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
    ) -> Result<Vec<OrgBrandRow>, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let rows = sqlx::query_as::<_, OrgBrandRow>(
            "SELECT b.id, b.brand_id, b.name, b.site_url, b.created_at, b.archived_at \
             FROM brands b \
             JOIN brand_grants g \
               ON g.project_id = b.brand_id \
              AND g.org_id = b.org_id \
              AND g.operator_id = $2 \
             WHERE b.org_id = $1 AND b.archived_at IS NULL \
             ORDER BY b.created_at ASC",
        )
        .bind(org_id)
        .bind(operator_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// Creates a project in `org_id` and grants it to `operator_id` in one
    /// transaction, so a failed grant leaves no project behind.
    pub async fn create_project_with_grant(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        brand: &anseo_core::BrandConfig,
    ) -> Result<ProjectId, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let id = crate::repositories::projects::insert_project(&mut *tx, brand).await?;
        ensure_brand_in_org(&mut tx, org_id, id).await?;
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id, granted_by) \
             VALUES ($1, $2, $3, $1)",
        )
        .bind(operator_id)
        .bind(id)
        .bind(org_id)
        .execute(&mut *tx)
        .await
        .map_err(map_grant_write_error)?;
        tx.commit().await?;
        Ok(id)
    }

    /// Story 61.1 — create a project only while the organization has fewer
    /// than `max_sites` non-archived projects, granting it to `grantee` when
    /// given. `Ok(None)` when the limit is reached. The count and the insert
    /// share one transaction under a per-organization lock, so concurrent
    /// creates cannot pass the limit together.
    pub async fn create_project_within_limit(
        &self,
        org_id: Uuid,
        max_sites: u32,
        grantee: Option<Uuid>,
        brand: &anseo_core::BrandConfig,
    ) -> Result<Option<ProjectId>, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 611))")
            .bind(org_id)
            .execute(&mut *tx)
            .await?;
        let active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM projects WHERE org_id = $1 AND archived_at IS NULL",
        )
        .bind(org_id)
        .fetch_one(&mut *tx)
        .await?;
        if active >= i64::from(max_sites) {
            return Ok(None);
        }
        let id = crate::repositories::projects::insert_project(&mut *tx, brand).await?;
        ensure_brand_in_org(&mut tx, org_id, id).await?;
        if let Some(operator_id) = grantee {
            sqlx::query(
                "INSERT INTO brand_grants (operator_id, project_id, org_id, granted_by) \
                 VALUES ($1, $2, $3, $1)",
            )
            .bind(operator_id)
            .bind(id)
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .map_err(map_grant_write_error)?;
        }
        tx.commit().await?;
        Ok(Some(id))
    }

    /// Grant an operator access to a brand of the org. Idempotent for repeated
    /// grants within the same org.
    ///
    /// Errors:
    /// - [Error::NotFound] when the brand does not belong to the org.
    /// - [Error::Conflict] when the operator already holds a grant for this
    ///   brand recorded under another org; that row is left unchanged.
    pub async fn grant_brand(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        project_id: ProjectId,
        granted_by: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        ensure_brand_in_org(&mut tx, org_id, project_id).await?;
        let result = sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id, granted_by) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (operator_id, project_id) DO UPDATE \
             SET granted_by = EXCLUDED.granted_by, \
                 granted_at = now() \
             WHERE brand_grants.org_id = EXCLUDED.org_id",
        )
        .bind(operator_id)
        .bind(project_id)
        .bind(org_id)
        .bind(granted_by)
        .execute(&mut *tx)
        .await
        .map_err(map_grant_write_error)?;
        if result.rows_affected() == 0 {
            return Err(Error::Conflict(
                "brand grant belongs to another organization",
            ));
        }
        tx.commit().await?;
        Ok(())
    }

    /// Revoke an operator's brand access within the org. Idempotent; returns
    /// true when a row was actually removed. Grants recorded under another
    /// org are never touched.
    pub async fn revoke_brand_grant(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        project_id: ProjectId,
    ) -> Result<bool, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let result = sqlx::query(
            "DELETE FROM brand_grants \
             WHERE org_id = $1 AND operator_id = $2 AND project_id = $3",
        )
        .bind(org_id)
        .bind(operator_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    /// Story 25.3 — grant portal access to a brand.
    ///
    /// Sets is_portal=true, replacing any prior portal grant for this operator
    /// within the org (one portal brand per operator — enforced by partial
    /// unique index). The operator must already hold the Viewer role in the
    /// org; role management is the caller's responsibility.
    ///
    /// Errors:
    /// - [Error::NotFound] when the brand does not belong to the org.
    /// - [Error::Conflict] when the operator's portal grant, or a grant for
    ///   this brand, is recorded under another org; nothing is changed.
    pub async fn grant_portal_brand(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        project_id: ProjectId,
        granted_by: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        ensure_brand_in_org(&mut tx, org_id, project_id).await?;
        // Clear this operator's existing portal grant in this org first.
        sqlx::query(
            "DELETE FROM brand_grants \
             WHERE org_id = $1 AND operator_id = $2 AND is_portal = true",
        )
        .bind(org_id)
        .bind(operator_id)
        .execute(&mut *tx)
        .await?;
        let result = sqlx::query(
            "INSERT INTO brand_grants \
             (operator_id, project_id, org_id, granted_by, is_portal) \
             VALUES ($1, $2, $3, $4, true) \
             ON CONFLICT (operator_id, project_id) DO UPDATE \
             SET granted_by = EXCLUDED.granted_by, \
                 granted_at = now(), \
                 is_portal = true \
             WHERE brand_grants.org_id = EXCLUDED.org_id",
        )
        .bind(operator_id)
        .bind(project_id)
        .bind(org_id)
        .bind(granted_by)
        .execute(&mut *tx)
        .await
        .map_err(map_grant_write_error)?;
        if result.rows_affected() == 0 {
            return Err(Error::Conflict(
                "brand grant belongs to another organization",
            ));
        }
        tx.commit().await?;
        Ok(())
    }

    /// Story 25.3 — revoke a portal brand grant.
    ///
    /// Deletes the org's is_portal grant row. Returns true when a row was
    /// removed. Revocation takes effect immediately on the next request (no
    /// cache). Grants recorded under another org are never touched.
    pub async fn revoke_portal_brand(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        project_id: ProjectId,
    ) -> Result<bool, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let result = sqlx::query(
            "DELETE FROM brand_grants \
             WHERE org_id = $1 AND operator_id = $2 AND project_id = $3 \
               AND is_portal = true",
        )
        .bind(org_id)
        .bind(operator_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    /// Story 27.1 — create an operator with email/password credentials.
    ///
    /// Returns the new operator's UUID. `login` is typically set to `email` for
    /// the email/password signup path. `password_hash` is stored as SHA-256 hex
    /// in this mock phase; production uses Argon2id (Story 27.2).
    pub async fn create_operator(
        &self,
        login: &str,
        email: &str,
        password_hash: &str,
    ) -> Result<Uuid, Error> {
        let (id,): (Uuid,) = sqlx::query_as(
            "INSERT INTO operators (login, email, password_hash) \
             VALUES ($1, $2, $3) \
             RETURNING id",
        )
        .bind(login)
        .bind(email)
        .bind(password_hash)
        .fetch_one(self.pool)
        .await?;
        Ok(id)
    }

    /// Story 27.1 — add an operator to an org with the given role.
    ///
    /// `role` must be a valid `org_role` enum value (owner/admin/operator/viewer/billing).
    /// Uses ON CONFLICT DO NOTHING so this is idempotent. The membership is
    /// written in a transaction scoped to org_id.
    pub async fn add_member(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        role: &str,
    ) -> Result<(), Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, $3::org_role) \
             ON CONFLICT (operator_id, org_id) DO NOTHING",
        )
        .bind(operator_id)
        .bind(org_id)
        .bind(role)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The operator's role in the org as its org_role text, or None when the
    /// operator is not a member. Read in a transaction scoped to org_id.
    pub async fn member_role(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
    ) -> Result<Option<String>, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let role: Option<String> = sqlx::query_scalar(
            "SELECT role::text FROM operator_org_roles \
             WHERE org_id = $1 AND operator_id = $2",
        )
        .bind(org_id)
        .bind(operator_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(role)
    }

    /// Story 27.1 — set the org lifecycle state.
    ///
    /// `state` must be a valid `org_state` enum value (unconfigured/trial/active).
    pub async fn set_state(&self, org_id: Uuid, state: &str) -> Result<(), Error> {
        sqlx::query(
            "UPDATE organizations SET state = $1::org_state, updated_at = now() \
             WHERE id = $2",
        )
        .bind(state)
        .bind(org_id)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Story 25.3 — returns the operator's portal brand (project_id) in the
    /// org, if any.
    ///
    /// Used to verify portal scoping: if is_portal=true, the operator may only
    /// access this single brand. Absence means no portal grant in this org.
    pub async fn portal_brand_for(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
    ) -> Result<Option<ProjectId>, Error> {
        let mut tx = begin_in_org(self.pool, org_id).await?;
        let row: Option<(ProjectId,)> = sqlx::query_as::<_, (ProjectId,)>(
            "SELECT project_id FROM brand_grants \
             WHERE org_id = $1 AND operator_id = $2 AND is_portal = true \
             LIMIT 1",
        )
        .bind(org_id)
        .bind(operator_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row.map(|(id,)| id))
    }
}

/// [Error::NotFound] unless the brand (project) belongs to the org. Runs on
/// the caller's org-scoped transaction.
async fn ensure_brand_in_org(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    org_id: Uuid,
    project_id: ProjectId,
) -> Result<(), Error> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2)")
            .bind(project_id)
            .bind(org_id)
            .fetch_one(&mut **tx)
            .await?;
    if exists {
        Ok(())
    } else {
        Err(Error::NotFound)
    }
}

/// Map a brand_grants write failure: a row-level-security rejection (the
/// conflicting row belongs to another org) and the one-portal-brand index
/// (the operator's portal grant lives in another org) become
/// [Error::Conflict]; anything else is returned unchanged.
fn map_grant_write_error(err: sqlx::Error) -> Error {
    if is_row_security_violation(&err) || is_unique_violation_on(&err, PORTAL_UNIQUE_INDEX) {
        Error::Conflict("brand grant belongs to another organization")
    } else {
        Error::Sqlx(err)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrgBrandRow {
    pub id: Uuid,
    pub brand_id: Uuid,
    pub name: String,
    pub site_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}
