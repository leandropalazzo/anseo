//! Story 66.1 — external identity (WorkOS) to Anseo identity resolution.
//!
//! `operators` and `organizations` are not under row-level security.
//! Membership lives in `operator_org_roles`, which is, so every membership
//! read here is scoped to one organization at a time.

use anseo_core::ids::ProjectId;
use sqlx::PgPool;
use uuid::Uuid;

use crate::repositories::org_scope::begin_in_org;
use crate::Error;

/// An operator linked to a WorkOS user.
#[derive(Debug, Clone, Copy, sqlx::FromRow)]
pub struct LinkedOperator {
    pub id: Uuid,
    pub deactivated: bool,
}

/// Row-security posture of the role the pool connects as.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbRole {
    pub rolname: String,
    pub rolsuper: bool,
    pub rolbypassrls: bool,
    /// The role owns the tenant tables, directly or as a member of their owner.
    pub owns_tenant_tables: bool,
    /// The role may create tables in `public`, as a migration role must.
    pub can_create_tables: bool,
}

impl DbRole {
    /// True when PostgreSQL exempts this role from row-level security.
    pub fn bypasses_row_security(&self) -> bool {
        self.rolsuper || self.rolbypassrls
    }

    /// True for the least-privilege runtime role: row security applies to it
    /// and it does not own the tenant tables. A self-host owner role is not
    /// restricted, although FORCE ROW LEVEL SECURITY binds it too.
    pub fn is_restricted(&self) -> bool {
        !self.bypasses_row_security() && !self.owns_tenant_tables
    }
}

#[derive(Debug, Clone)]
pub struct IdentityRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> IdentityRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    pub async fn operator_by_workos_user_id(
        &self,
        workos_user_id: &str,
    ) -> Result<Option<LinkedOperator>, Error> {
        Ok(sqlx::query_as(
            "SELECT id, deactivated_at IS NOT NULL AS deactivated \
             FROM operators WHERE workos_user_id = $1",
        )
        .bind(workos_user_id)
        .fetch_optional(self.pool)
        .await?)
    }

    pub async fn org_by_workos_org_id(&self, workos_org_id: &str) -> Result<Option<Uuid>, Error> {
        Ok(
            sqlx::query_scalar("SELECT id FROM organizations WHERE workos_org_id = $1")
                .bind(workos_org_id)
                .fetch_optional(self.pool)
                .await?,
        )
    }

    /// Organizations the operator belongs to, at most `limit`.
    pub async fn member_orgs(&self, operator_id: Uuid, limit: i64) -> Result<Vec<Uuid>, Error> {
        Ok(
            sqlx::query_scalar("SELECT org_id FROM operator_member_orgs($1) LIMIT $2")
                .bind(operator_id)
                .bind(limit)
                .fetch_all(self.pool)
                .await?,
        )
    }

    /// True when the project (brand) belongs to the organization.
    pub async fn project_in_org(&self, org_id: Uuid, project_id: ProjectId) -> Result<bool, Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        // Same ownership rule as the storage layer (Story 70.2): `org_id` is
        // the owning organization. A row whose hosted binding contradicts it
        // belongs to nobody.
        let found: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM projects \
             WHERE id = $1 AND org_id = $2 AND COALESCE(organization_id, $2) = $2)",
        )
        .bind(project_id)
        .bind(org_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(found)
    }

    /// True when the operator holds a grant for the project (brand) in the
    /// organization. Read on every request, so revocation is immediate.
    pub async fn has_brand_grant(
        &self,
        org_id: Uuid,
        operator_id: Uuid,
        project_id: ProjectId,
    ) -> Result<bool, Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let granted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM brand_grants \
             WHERE org_id = $1 AND operator_id = $2 AND project_id = $3)",
        )
        .bind(org_id)
        .bind(operator_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(granted)
    }

    pub async fn current_db_role(&self) -> Result<DbRole, Error> {
        Ok(sqlx::query_as(
            "SELECT r.rolname::text AS rolname, r.rolsuper, r.rolbypassrls, \
             EXISTS (SELECT 1 FROM pg_class c \
                      WHERE c.oid IN (to_regclass('projects'), to_regclass('api_keys')) \
                        AND pg_has_role(r.oid, c.relowner, 'MEMBER')) AS owns_tenant_tables, \
             has_schema_privilege(r.oid, 'public', 'CREATE') AS can_create_tables \
             FROM pg_roles r WHERE r.rolname = current_user",
        )
        .fetch_one(self.pool)
        .await?)
    }
}
