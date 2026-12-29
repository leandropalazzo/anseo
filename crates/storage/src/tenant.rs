//! Request-scoped tenant context and the pool handle that honours it
//! (Story 66.1).
//!
//! An authenticated hosted request runs inside [`with_org`]. While it does,
//! every statement issued through a [`TenantPool`] runs in its own transaction
//! whose first statement is `SELECT set_config('app.org', $1, true)`. The
//! setting is transaction-local, so a pooled connection never carries it past
//! COMMIT or ROLLBACK (including the rollback queued when a request future is
//! dropped).
//!
//! Outside [`with_org`] (self-host, API-key, operator and public routes) a
//! [`TenantPool`] behaves exactly like the underlying [`PgPool`].
//!
//! The scope is task-local: a task started with `tokio::spawn` does not inherit
//! it, and therefore sees no tenant rows under a row-security-enforcing role.

use std::future::Future;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream, StreamExt, TryStreamExt};
use sqlx::postgres::{PgQueryResult, PgRow, PgStatement, PgTypeInfo};
use sqlx::{Describe, Either, Execute, Executor, PgPool, Postgres, Transaction};
use uuid::Uuid;

tokio::task_local! {
    static TENANT_ORG: Uuid;
}

/// Run `fut` with `org_id` as the tenant organization.
pub async fn with_org<F: Future>(org_id: Uuid, fut: F) -> F::Output {
    TENANT_ORG.scope(org_id, fut).await
}

/// The tenant organization of the current task, if any.
pub fn current_org() -> Option<Uuid> {
    TENANT_ORG.try_with(|org| *org).ok()
}

/// Carry the caller's tenant scope into a future that will run elsewhere, for
/// example on a `tokio::spawn`ed task (Story 70.2). The organization is read
/// when this is called, not when the future is polled.
pub fn inherit_scope<F: Future>(fut: F) -> impl Future<Output = F::Output> {
    let org = current_org();
    async move {
        match org {
            Some(org) => with_org(org, fut).await,
            None => fut.await,
        }
    }
}

/// Background work that can be discovered across organizations before any
/// tenant is known (`discover_background_work`, Story 70.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// Active owned projects; the work id is the project id.
    Project,
    /// Active projects whose `organization_id` contradicts their `org_id`, so
    /// no organization owns them. Callers log and skip them.
    UnownedProject,
    /// Projects with an unpaused schedule; the work id is the project id.
    ScheduleProject,
    /// Pending webhook deliveries that are due; the work id is the delivery id.
    WebhookDelivery,
    /// Ticks claimed before the cutoff and never completed; the work id is the
    /// tick id.
    StaleTick,
}

impl WorkKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::UnownedProject => "unowned_project",
            Self::ScheduleProject => "schedule_project",
            Self::WebhookDelivery => "webhook_delivery",
            Self::StaleTick => "stale_tick",
        }
    }
}

/// One piece of discovered work: identifiers and timestamps, no tenant content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct DiscoveredWork {
    pub work_id: Uuid,
    pub org_id: Uuid,
}

/// Discover work of `kind` across organizations, oldest first. `limit` bounds
/// the result. Inside a tenant scope only that organization's work is returned.
///
/// Works under a role subject to row security without any extra privilege.
pub async fn discover_background_work(
    pool: &PgPool,
    kind: WorkKind,
    before: DateTime<Utc>,
    limit: Option<i64>,
) -> Result<Vec<DiscoveredWork>, sqlx::Error> {
    sqlx::query_as(
        "SELECT work_id, org_id FROM discover_background_work($1, $2, $3) \
         WHERE $4::uuid IS NULL OR org_id = $4 \
         ORDER BY due_at NULLS FIRST, queued_at, work_id \
         LIMIT $3",
    )
    .bind(kind.as_str())
    .bind(before)
    .bind(limit)
    .bind(current_org())
    .fetch_all(pool)
    .await
}

/// The organization that owns a project, or `None` when the project does not
/// exist or its `organization_id` contradicts its `org_id`. Runs before any
/// organization is known.
pub async fn lookup_project_org(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT lookup_project_org($1)")
        .bind(project_id)
        .fetch_one(pool)
        .await
}

/// A borrowed pool that applies the current tenant scope.
#[derive(Debug, Clone, Copy)]
pub struct TenantPool<'c>(&'c PgPool);

impl<'c> From<&'c PgPool> for TenantPool<'c> {
    fn from(pool: &'c PgPool) -> Self {
        Self(pool)
    }
}

async fn begin_scoped(
    pool: &PgPool,
    org: Option<Uuid>,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if let Some(org) = org {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org.to_string())
            .execute(&mut *tx)
            .await?;
    }
    Ok(tx)
}

impl<'c> TenantPool<'c> {
    /// The unscoped pool. Callers must scope their own transaction.
    pub fn raw(self) -> &'c PgPool {
        self.0
    }

    /// Begin a transaction already scoped to the current tenant, if any.
    pub async fn begin(self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        begin_scoped(self.0, current_org()).await
    }
}

impl<'c> Executor<'c> for TenantPool<'c> {
    type Database = Postgres;

    fn fetch_many<'e, 'q: 'e, E>(
        self,
        query: E,
    ) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, sqlx::Error>>
    where
        'c: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        let Some(org) = current_org() else {
            return self.0.fetch_many(query);
        };
        let pool = self.0;
        stream::once(async move {
            let mut tx = begin_scoped(pool, Some(org)).await?;
            let items: Vec<_> = (&mut *tx).fetch_many(query).try_collect().await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(stream::iter(items.into_iter().map(Ok)))
        })
        .try_flatten()
        .boxed()
    }

    fn fetch_optional<'e, 'q: 'e, E>(
        self,
        query: E,
    ) -> BoxFuture<'e, Result<Option<PgRow>, sqlx::Error>>
    where
        'c: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        let Some(org) = current_org() else {
            return self.0.fetch_optional(query);
        };
        let pool = self.0;
        Box::pin(async move {
            let mut tx = begin_scoped(pool, Some(org)).await?;
            let row = (&mut *tx).fetch_optional(query).await?;
            tx.commit().await?;
            Ok(row)
        })
    }

    fn prepare_with<'e, 'q: 'e>(
        self,
        sql: &'q str,
        parameters: &'e [PgTypeInfo],
    ) -> BoxFuture<'e, Result<PgStatement<'q>, sqlx::Error>>
    where
        'c: 'e,
    {
        self.0.prepare_with(sql, parameters)
    }

    fn describe<'e, 'q: 'e>(
        self,
        sql: &'q str,
    ) -> BoxFuture<'e, Result<Describe<Postgres>, sqlx::Error>>
    where
        'c: 'e,
    {
        self.0.describe(sql)
    }
}
