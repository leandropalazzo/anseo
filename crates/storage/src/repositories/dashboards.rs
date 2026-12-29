//! Story 69.2 — custom dashboards, their widgets and share links.
//!
//! Queries that touch dashboard rows run inside `begin_in_org` and also carry
//! an explicit organization predicate. Two lookups run outside that helper:
//! [`DashboardsRepo::resolve_share_link`], which calls the
//! `resolve_dashboard_share_link` database function before any organization is
//! known, and `project_org`, which resolves a project's organization through
//! `resolve_project_org`. Ordinary reads of dashboard rows run in `READ ONLY`
//! transactions; share-link creation reads the locked dashboard in a read-write
//! transaction, and `resolve_share_link` reads through the database function. Runtime SQL
//! (no macros) keeps the offline cache unchanged.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::repositories::org_scope::{begin_in_org, resolve_project_org};

/// Active (not soft-deleted) dashboards per organization.
pub const MAX_DASHBOARDS_PER_ORG: i64 = 100;
pub const MAX_WIDGETS_PER_DASHBOARD: i64 = 40;

type Tx = Transaction<'static, Postgres>;

#[derive(Debug, thiserror::Error)]
pub enum DashboardError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("dashboard not found")]
    NotFound,
    #[error("widget not found")]
    WidgetNotFound,
    #[error("dashboard limit reached")]
    DashboardLimit,
    #[error("widget limit reached")]
    WidgetLimit,
    #[error("a widget needs a capability the caller lacks")]
    CapabilityForbidden,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DashboardRow {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub template_id: Option<String>,
    pub global_filters: Value,
    pub is_pinned: bool,
    pub pinned_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DashboardSummaryRow {
    #[sqlx(flatten)]
    pub dashboard: DashboardRow,
    pub widget_count: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WidgetRow {
    pub id: Uuid,
    pub recipe_id: String,
    pub recipe_version: i32,
    pub params: Value,
    pub widget_type: String,
    pub title: Option<String>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub options: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The writable columns of a widget.
#[derive(Debug, Clone)]
pub struct WidgetValues {
    pub recipe_id: String,
    pub recipe_version: i32,
    pub params: Value,
    pub widget_type: String,
    pub title: Option<String>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub options: Value,
}

/// A partial widget update. `None` leaves a column as the locked row has it.
#[derive(Debug, Clone, Default)]
pub struct WidgetPatch {
    pub widget_type: Option<String>,
    pub title: Option<Option<String>>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub w: Option<i32>,
    pub h: Option<i32>,
    pub options: Option<Value>,
    /// `(recipe_version, params)`, which only change together.
    pub binding: Option<(i32, Value)>,
}

impl WidgetPatch {
    fn apply(&self, current: &WidgetRow) -> WidgetValues {
        let (recipe_version, params) = self
            .binding
            .clone()
            .unwrap_or_else(|| (current.recipe_version, current.params.clone()));
        WidgetValues {
            recipe_id: current.recipe_id.clone(),
            recipe_version,
            params,
            widget_type: self
                .widget_type
                .clone()
                .unwrap_or_else(|| current.widget_type.clone()),
            title: self.title.clone().unwrap_or_else(|| current.title.clone()),
            x: self.x.unwrap_or(current.x),
            y: self.y.unwrap_or(current.y),
            w: self.w.unwrap_or(current.w),
            h: self.h.unwrap_or(current.h),
            options: self
                .options
                .clone()
                .unwrap_or_else(|| current.options.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WidgetPosition {
    pub widget_id: Uuid,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone)]
pub struct NewDashboard {
    pub name: String,
    pub description: Option<String>,
    pub template_id: Option<String>,
    pub global_filters: Value,
    pub widgets: Vec<WidgetValues>,
}

/// `None` leaves a column unchanged.
#[derive(Debug, Clone, Default)]
pub struct DashboardPatch {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub global_filters: Option<Value>,
}

/// Share link metadata. Never carries the token or its hash.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ShareLinkRow {
    pub id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub active: bool,
}

/// `(org_id, dashboard_id, authorized_capabilities, authorized_brand_ids,
/// snapshot_global_filters, authorized_widget_ids)`.
pub type ResolvedShareLink = (Uuid, Uuid, Vec<String>, Vec<Uuid>, Option<Value>, Vec<Uuid>);

/// What a new share link stores.
#[derive(Debug, Clone, Copy)]
pub struct NewShareLink<'a> {
    pub token_hash: &'a [u8],
    pub ttl_days: i32,
    /// Capabilities required by the widgets present at creation.
    pub pinned_capabilities: &'a [String],
    /// Ids of the capability-gated widgets present at creation.
    pub pinned_widget_ids: &'a [Uuid],
    /// Brands of the widgets present at creation.
    pub pinned_brand_ids: &'a [Uuid],
    /// Dashboard global filters at creation.
    pub snapshot_global_filters: &'a Value,
}

const DASHBOARD_COLUMNS: &str = "id, name, description, template_id, global_filters, is_pinned, \
     pinned_at, created_by, updated_by, created_at, updated_at";
const WIDGET_COLUMNS: &str = "id, recipe_id, recipe_version, params, widget_type, title, \
     x, y, w, h, options, created_at, updated_at";
const SHARE_COLUMNS: &str = "id, expires_at, revoked_at, created_by, created_at, \
     (revoked_at IS NULL AND expires_at > now()) AS active";

async fn fetch_dashboard(
    tx: &mut Tx,
    org_id: Uuid,
    id: Uuid,
    lock: bool,
) -> Result<DashboardRow, DashboardError> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    sqlx::query_as(&format!(
        "SELECT {DASHBOARD_COLUMNS} FROM custom_dashboards \
         WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL{lock}"
    ))
    .bind(org_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DashboardError::NotFound)
}

async fn fetch_widgets(
    tx: &mut Tx,
    org_id: Uuid,
    dashboard_id: Uuid,
) -> Result<Vec<WidgetRow>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT {WIDGET_COLUMNS} FROM dashboard_widgets \
         WHERE org_id = $1 AND dashboard_id = $2 ORDER BY y, x, created_at, id"
    ))
    .bind(org_id)
    .bind(dashboard_id)
    .fetch_all(&mut **tx)
    .await
}

async fn insert_widget(
    tx: &mut Tx,
    org_id: Uuid,
    dashboard_id: Uuid,
    widget: &WidgetValues,
) -> Result<WidgetRow, sqlx::Error> {
    sqlx::query_as(&format!(
        "INSERT INTO dashboard_widgets \
         (org_id, dashboard_id, recipe_id, recipe_version, params, widget_type, title, \
          x, y, w, h, options) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         RETURNING {WIDGET_COLUMNS}"
    ))
    .bind(org_id)
    .bind(dashboard_id)
    .bind(&widget.recipe_id)
    .bind(widget.recipe_version)
    .bind(&widget.params)
    .bind(&widget.widget_type)
    .bind(&widget.title)
    .bind(widget.x)
    .bind(widget.y)
    .bind(widget.w)
    .bind(widget.h)
    .bind(&widget.options)
    .fetch_one(&mut **tx)
    .await
}

async fn touch(
    tx: &mut Tx,
    org_id: Uuid,
    id: Uuid,
    actor: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE custom_dashboards SET updated_at = now(), updated_by = $3 \
         WHERE org_id = $1 AND id = $2",
    )
    .bind(org_id)
    .bind(id)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Serialize creations per organization so the cap cannot be raced past.
async fn reserve_dashboard_slot(tx: &mut Tx, org_id: Uuid) -> Result<(), DashboardError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("custom_dashboards:{org_id}"))
        .execute(&mut **tx)
        .await?;
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM custom_dashboards WHERE org_id = $1 AND deleted_at IS NULL",
    )
    .bind(org_id)
    .fetch_one(&mut **tx)
    .await?;
    if active >= MAX_DASHBOARDS_PER_ORG {
        return Err(DashboardError::DashboardLimit);
    }
    Ok(())
}

async fn insert_dashboard(
    tx: &mut Tx,
    org_id: Uuid,
    actor: Option<Uuid>,
    new: &NewDashboard,
) -> Result<(DashboardRow, Vec<WidgetRow>), sqlx::Error> {
    let row: DashboardRow = sqlx::query_as(&format!(
        "INSERT INTO custom_dashboards \
         (org_id, name, description, template_id, global_filters, created_by, updated_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING {DASHBOARD_COLUMNS}"
    ))
    .bind(org_id)
    .bind(&new.name)
    .bind(&new.description)
    .bind(&new.template_id)
    .bind(&new.global_filters)
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?;
    for widget in &new.widgets {
        insert_widget(tx, org_id, row.id, widget).await?;
    }
    let widgets = fetch_widgets(tx, org_id, row.id).await?;
    Ok((row, widgets))
}

pub struct DashboardsRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> DashboardsRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// The organization owning `project_id`, or `None` when unknown.
    pub async fn project_org(&self, project_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        resolve_project_org(self.pool, project_id).await
    }

    async fn read_tx(&self, org_id: Uuid) -> Result<Tx, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    /// Pinned first, then most recently updated.
    pub async fn list(&self, org_id: Uuid) -> Result<Vec<DashboardSummaryRow>, DashboardError> {
        let mut tx = self.read_tx(org_id).await?;
        let rows = sqlx::query_as(&format!(
            "SELECT {DASHBOARD_COLUMNS}, \
             (SELECT count(*) FROM dashboard_widgets w \
               WHERE w.org_id = d.org_id AND w.dashboard_id = d.id) AS widget_count \
             FROM custom_dashboards d \
             WHERE org_id = $1 AND deleted_at IS NULL \
             ORDER BY is_pinned DESC, updated_at DESC, id"
        ))
        .bind(org_id)
        .fetch_all(&mut *tx)
        .await?;
        Ok(rows)
    }

    /// Recipe ids and stored parameters of every widget, for capability and brand flags.
    pub async fn widget_recipes(
        &self,
        org_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Value)>, DashboardError> {
        let mut tx = self.read_tx(org_id).await?;
        let rows: Vec<(Uuid, String, Value)> = sqlx::query_as(
            "SELECT dashboard_id, recipe_id, params FROM dashboard_widgets WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_all(&mut *tx)
        .await?;
        Ok(rows)
    }

    pub async fn get(
        &self,
        org_id: Uuid,
        id: Uuid,
    ) -> Result<(DashboardRow, Vec<WidgetRow>), DashboardError> {
        let mut tx = self.read_tx(org_id).await?;
        let row = fetch_dashboard(&mut tx, org_id, id, false).await?;
        let widgets = fetch_widgets(&mut tx, org_id, id).await?;
        Ok((row, widgets))
    }

    pub async fn create(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        new: &NewDashboard,
    ) -> Result<(DashboardRow, Vec<WidgetRow>), DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        reserve_dashboard_slot(&mut tx, org_id).await?;
        let created = insert_dashboard(&mut tx, org_id, actor, new).await?;
        tx.commit().await?;
        Ok(created)
    }

    /// Deep copy of the dashboard, its widgets and filter preset. The copy is
    /// unpinned and has no share links. `permit` sees the widgets being copied
    /// under the source lock; `false` writes nothing.
    pub async fn duplicate(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        id: Uuid,
        permit: impl FnOnce(&[WidgetRow]) -> bool,
    ) -> Result<(DashboardRow, Vec<WidgetRow>), DashboardError> {
        const SUFFIX: &str = " (copy)";
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let source = fetch_dashboard(&mut tx, org_id, id, true).await?;
        reserve_dashboard_slot(&mut tx, org_id).await?;
        let widgets = fetch_widgets(&mut tx, org_id, id).await?;
        if !permit(&widgets) {
            return Err(DashboardError::CapabilityForbidden);
        }
        let stem: String = source.name.chars().take(120 - SUFFIX.len()).collect();
        let new = NewDashboard {
            name: format!("{}{SUFFIX}", stem.trim_end()),
            description: source.description,
            template_id: source.template_id,
            global_filters: source.global_filters,
            widgets: widgets
                .into_iter()
                .map(|w| WidgetValues {
                    recipe_id: w.recipe_id,
                    recipe_version: w.recipe_version,
                    params: w.params,
                    widget_type: w.widget_type,
                    title: w.title,
                    x: w.x,
                    y: w.y,
                    w: w.w,
                    h: w.h,
                    options: w.options,
                })
                .collect(),
        };
        let created = insert_dashboard(&mut tx, org_id, actor, &new).await?;
        tx.commit().await?;
        Ok(created)
    }

    pub async fn update(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        id: Uuid,
        patch: &DashboardPatch,
    ) -> Result<(DashboardRow, Vec<WidgetRow>), DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let row: DashboardRow = sqlx::query_as(&format!(
            "UPDATE custom_dashboards SET \
               name = COALESCE($3, name), \
               description = CASE WHEN $4 THEN $5 ELSE description END, \
               global_filters = COALESCE($6, global_filters), \
               updated_by = $7, updated_at = now() \
             WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL \
             RETURNING {DASHBOARD_COLUMNS}"
        ))
        .bind(org_id)
        .bind(id)
        .bind(&patch.name)
        .bind(patch.description.is_some())
        .bind(patch.description.clone().flatten())
        .bind(&patch.global_filters)
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DashboardError::NotFound)?;
        let widgets = fetch_widgets(&mut tx, org_id, id).await?;
        tx.commit().await?;
        Ok((row, widgets))
    }

    pub async fn set_pinned(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        id: Uuid,
        pinned: bool,
    ) -> Result<(DashboardRow, Vec<WidgetRow>), DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let row: DashboardRow = sqlx::query_as(&format!(
            "UPDATE custom_dashboards SET is_pinned = $3, \
               pinned_at = CASE WHEN $3 THEN COALESCE(pinned_at, now()) END, \
               updated_by = $4, updated_at = now() \
             WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL \
             RETURNING {DASHBOARD_COLUMNS}"
        ))
        .bind(org_id)
        .bind(id)
        .bind(pinned)
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DashboardError::NotFound)?;
        let widgets = fetch_widgets(&mut tx, org_id, id).await?;
        tx.commit().await?;
        Ok((row, widgets))
    }

    pub async fn soft_delete(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        id: Uuid,
    ) -> Result<(), DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let done = sqlx::query(
            "UPDATE custom_dashboards SET deleted_at = now(), updated_at = now(), updated_by = $3 \
             WHERE org_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(org_id)
        .bind(id)
        .bind(actor)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(DashboardError::NotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    /// With `default_y_cap`, `widget.y` is replaced by the first row below the
    /// other widgets, at most that cap.
    pub async fn add_widget(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        widget: &WidgetValues,
        default_y_cap: Option<i32>,
    ) -> Result<WidgetRow, DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        // The row lock serializes additions, so the cap holds. Default rows are
        // distinct until the bottom reaches the row cap, after which further
        // widgets added without `y` share that capped row.
        fetch_dashboard(&mut tx, org_id, dashboard_id, true).await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dashboard_widgets WHERE org_id = $1 AND dashboard_id = $2",
        )
        .bind(org_id)
        .bind(dashboard_id)
        .fetch_one(&mut *tx)
        .await?;
        if count >= MAX_WIDGETS_PER_DASHBOARD {
            return Err(DashboardError::WidgetLimit);
        }
        let mut widget = widget.clone();
        if let Some(cap) = default_y_cap {
            let bottom: i32 = sqlx::query_scalar(
                "SELECT COALESCE(max(y + h), 0) FROM dashboard_widgets \
                 WHERE org_id = $1 AND dashboard_id = $2",
            )
            .bind(org_id)
            .bind(dashboard_id)
            .fetch_one(&mut *tx)
            .await?;
            widget.y = bottom.min(cap);
        }
        let row = insert_widget(&mut tx, org_id, dashboard_id, &widget).await?;
        touch(&mut tx, org_id, dashboard_id, actor).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Apply `patch` to the locked row in one transaction, so a concurrent
    /// layout or widget write is never overwritten with stale values. `check`
    /// sees the locked row and the merged result; an error rolls back. The
    /// recipe binding itself (`recipe_id`) never changes.
    pub async fn update_widget<E: From<DashboardError>>(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        widget_id: Uuid,
        patch: &WidgetPatch,
        check: impl FnOnce(&WidgetRow, &WidgetValues) -> Result<(), E>,
    ) -> Result<WidgetRow, E> {
        let db = |e: sqlx::Error| E::from(DashboardError::from(e));
        let mut tx = begin_in_org(self.pool.into(), org_id).await.map_err(db)?;
        fetch_dashboard(&mut tx, org_id, dashboard_id, true).await?;
        let current: WidgetRow = sqlx::query_as(&format!(
            "SELECT {WIDGET_COLUMNS} FROM dashboard_widgets \
             WHERE org_id = $1 AND dashboard_id = $2 AND id = $3 FOR UPDATE"
        ))
        .bind(org_id)
        .bind(dashboard_id)
        .bind(widget_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(DashboardError::WidgetNotFound)?;
        let widget = patch.apply(&current);
        check(&current, &widget)?;
        let row = sqlx::query_as(&format!(
            "UPDATE dashboard_widgets SET recipe_version = $4, params = $5, widget_type = $6, \
               title = $7, x = $8, y = $9, w = $10, h = $11, options = $12, updated_at = now() \
             WHERE org_id = $1 AND dashboard_id = $2 AND id = $3 \
             RETURNING {WIDGET_COLUMNS}"
        ))
        .bind(org_id)
        .bind(dashboard_id)
        .bind(widget_id)
        .bind(widget.recipe_version)
        .bind(&widget.params)
        .bind(&widget.widget_type)
        .bind(&widget.title)
        .bind(widget.x)
        .bind(widget.y)
        .bind(widget.w)
        .bind(widget.h)
        .bind(&widget.options)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        touch(&mut tx, org_id, dashboard_id, actor)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(row)
    }

    pub async fn delete_widget(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        widget_id: Uuid,
    ) -> Result<(), DashboardError> {
        self.remove_widget(org_id, actor, dashboard_id, widget_id, false)
            .await
            .map(|_| ())
    }

    /// [`Self::delete_widget`] that keeps the dashboard's last widget. Returns
    /// `false` and deletes nothing when `widget_id` is the only widget left.
    /// The dashboard row is locked, so concurrent removals cannot empty it.
    pub async fn delete_widget_keeping_one(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        widget_id: Uuid,
    ) -> Result<bool, DashboardError> {
        self.remove_widget(org_id, actor, dashboard_id, widget_id, true)
            .await
    }

    async fn remove_widget(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        widget_id: Uuid,
        keep_one: bool,
    ) -> Result<bool, DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        fetch_dashboard(&mut tx, org_id, dashboard_id, true).await?;
        let done = sqlx::query(
            "DELETE FROM dashboard_widgets WHERE org_id = $1 AND dashboard_id = $2 AND id = $3",
        )
        .bind(org_id)
        .bind(dashboard_id)
        .bind(widget_id)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(DashboardError::WidgetNotFound);
        }
        if keep_one {
            let left: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM dashboard_widgets WHERE org_id = $1 AND dashboard_id = $2",
            )
            .bind(org_id)
            .bind(dashboard_id)
            .fetch_one(&mut *tx)
            .await?;
            if left == 0 {
                tx.rollback().await?;
                return Ok(false);
            }
        }
        touch(&mut tx, org_id, dashboard_id, actor).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// All-or-nothing: a widget that is not on this dashboard rolls back every
    /// position.
    pub async fn set_layout(
        &self,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        positions: &[WidgetPosition],
    ) -> Result<(DashboardRow, Vec<WidgetRow>), DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        fetch_dashboard(&mut tx, org_id, dashboard_id, true).await?;
        for p in positions {
            let done = sqlx::query(
                "UPDATE dashboard_widgets SET x = $4, y = $5, w = $6, h = $7, updated_at = now() \
                 WHERE org_id = $1 AND dashboard_id = $2 AND id = $3",
            )
            .bind(org_id)
            .bind(dashboard_id)
            .bind(p.widget_id)
            .bind(p.x)
            .bind(p.y)
            .bind(p.w)
            .bind(p.h)
            .execute(&mut *tx)
            .await?;
            if done.rows_affected() == 0 {
                return Err(DashboardError::WidgetNotFound);
            }
        }
        touch(&mut tx, org_id, dashboard_id, actor).await?;
        let row = fetch_dashboard(&mut tx, org_id, dashboard_id, false).await?;
        let widgets = fetch_widgets(&mut tx, org_id, dashboard_id).await?;
        tx.commit().await?;
        Ok((row, widgets))
    }

    /// Locks the dashboard (FOR UPDATE) and returns the open transaction with
    /// its widgets, so the caller can authorize them before the link is written.
    /// Widget inserts and updates take the same lock and wait until this commits.
    pub async fn lock_for_share_link(
        &self,
        org_id: Uuid,
        dashboard_id: Uuid,
    ) -> Result<(Transaction<'static, Postgres>, DashboardRow, Vec<WidgetRow>), DashboardError>
    {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let dashboard = fetch_dashboard(&mut tx, org_id, dashboard_id, true).await?;
        let widgets = fetch_widgets(&mut tx, org_id, dashboard_id).await?;
        Ok((tx, dashboard, widgets))
    }

    /// Writes the link inside the transaction from lock_for_share_link.
    pub async fn insert_share_link(
        &self,
        mut tx: Transaction<'static, Postgres>,
        org_id: Uuid,
        actor: Option<Uuid>,
        dashboard_id: Uuid,
        link: &NewShareLink<'_>,
    ) -> Result<ShareLinkRow, DashboardError> {
        let row = sqlx::query_as(&format!(
            "INSERT INTO dashboard_share_links \
             (org_id, dashboard_id, token_hash, expires_at, created_by, \
              authorized_capabilities, authorized_brand_ids, snapshot_global_filters, authorized_widget_ids) \
             VALUES ($1, $2, $3, now() + make_interval(days => $4), $5, $6, $7, $8, $9) \
             RETURNING {SHARE_COLUMNS}"
        ))
        .bind(org_id)
        .bind(dashboard_id)
        .bind(link.token_hash)
        .bind(link.ttl_days)
        .bind(actor)
        .bind(link.pinned_capabilities)
        .bind(link.pinned_brand_ids)
        .bind(link.snapshot_global_filters)
        .bind(link.pinned_widget_ids)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    pub async fn list_share_links(
        &self,
        org_id: Uuid,
        dashboard_id: Uuid,
    ) -> Result<Vec<ShareLinkRow>, DashboardError> {
        let mut tx = self.read_tx(org_id).await?;
        fetch_dashboard(&mut tx, org_id, dashboard_id, false).await?;
        let rows = sqlx::query_as(&format!(
            "SELECT {SHARE_COLUMNS} FROM dashboard_share_links \
             WHERE org_id = $1 AND dashboard_id = $2 ORDER BY created_at DESC, id"
        ))
        .bind(org_id)
        .bind(dashboard_id)
        .fetch_all(&mut *tx)
        .await?;
        Ok(rows)
    }

    /// Revoking an already revoked link succeeds and keeps the first time.
    /// `false` when the dashboard has no such link.
    pub async fn revoke_share_link(
        &self,
        org_id: Uuid,
        dashboard_id: Uuid,
        link_id: Uuid,
    ) -> Result<bool, DashboardError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        fetch_dashboard(&mut tx, org_id, dashboard_id, false).await?;
        let done = sqlx::query(
            "UPDATE dashboard_share_links SET revoked_at = COALESCE(revoked_at, now()) \
             WHERE org_id = $1 AND dashboard_id = $2 AND id = $3",
        )
        .bind(org_id)
        .bind(dashboard_id)
        .bind(link_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected() > 0)
    }

    /// A live link and its pins, before any organization is known.
    pub async fn resolve_share_link(
        &self,
        token_hash: &[u8],
    ) -> Result<Option<ResolvedShareLink>, sqlx::Error> {
        sqlx::query_as(
            "SELECT org_id, dashboard_id, authorized_capabilities, authorized_brand_ids, snapshot_global_filters, authorized_widget_ids FROM resolve_dashboard_share_link($1)",
        )
        .bind(token_hash)
        .fetch_optional(self.pool)
        .await
    }
}
