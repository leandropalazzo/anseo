use crate::tenant::TenantPool;
use anseo_core::ids::ProjectId;
use anseo_core::{project_id_for_name, BrandConfig};
use chrono::Utc;
use serde_json::Value as JsonValue;

use crate::error::Error;
use crate::models::{BrandRow, ProjectRow};

pub struct ProjectRepo<'a> {
    pool: TenantPool<'a>,
}

impl<'a> ProjectRepo<'a> {
    pub fn new(pool: impl Into<TenantPool<'a>>) -> Self {
        Self { pool: pool.into() }
    }

    pub async fn insert(&self, row: &ProjectRow) -> Result<ProjectId, Error> {
        // `variants` / `competitors` are omitted here on purpose — they carry
        // DB defaults (`'{}'` / `'[]'`). Brand config is written via
        // [`update_brand`] / [`rename_on_empty`].
        sqlx::query!(
            r#"
            INSERT INTO projects (id, name, organization_id, tenant_id, created_at, org_id)
            VALUES (
                $1, $2,
                COALESCE($3, NULLIF(default_org_id(), (SELECT id FROM organizations WHERE slug = 'default'))),
                $4, $5,
                COALESCE((SELECT id FROM organizations WHERE id = $3), default_org_id())
            )
            "#,
            row.id as ProjectId,
            row.name,
            row.organization_id,
            row.tenant_id,
            row.created_at,
        )
        .execute(self.pool)
        .await?;
        Ok(row.id)
    }

    pub async fn get(&self, id: ProjectId) -> Result<Option<ProjectRow>, Error> {
        let row = sqlx::query_as!(
            ProjectRow,
            r#"
            SELECT
                id              AS "id: ProjectId",
                name,
                organization_id,
                tenant_id,
                created_at
            FROM projects
            WHERE id = $1
            "#,
            id as ProjectId,
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }

    /// Read the brand config (name + variants + competitors) for a project.
    pub async fn get_brand(&self, id: ProjectId) -> Result<Option<BrandRow>, Error> {
        let row = sqlx::query_as!(
            BrandRow,
            r#"
            SELECT
                id           AS "id: ProjectId",
                name,
                variants     AS "variants!: Vec<String>",
                competitors  AS "competitors!: JsonValue",
                site_url
            FROM projects
            WHERE id = $1
            "#,
            id as ProjectId,
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }

    /// List every non-archived project ordered by creation (registry view).
    /// This is the multi-project entry point Epic 36 builds on — storage now
    /// permits any number of coexisting projects; archived rows are excluded.
    pub async fn list_projects(&self) -> Result<Vec<ProjectRow>, Error> {
        let rows = sqlx::query_as!(
            ProjectRow,
            r#"
            SELECT
                id              AS "id: ProjectId",
                name,
                organization_id,
                tenant_id,
                created_at
            FROM projects
            WHERE archived_at IS NULL
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(self.pool)
        .await?;
        Ok(rows)
    }

    /// Fetch a single project by id (registry alias of [`get`]). Returns `None`
    /// for an unknown id, including ids that were archived-then-purged.
    pub async fn get_project(&self, id: ProjectId) -> Result<Option<ProjectRow>, Error> {
        self.get(id).await
    }

    /// Create a project from a [`BrandConfig`], deriving its `project_id` from
    /// the brand name via the existing [`project_id_for_name`] derivation (the
    /// same identity the YAML boot path uses). `variants` / `site_url` are
    /// written through; `competitors` keeps its DB default and is edited later
    /// via [`update_brand`]. Returns the derived [`ProjectId`].
    pub async fn create_project(&self, brand: &BrandConfig) -> Result<ProjectId, Error> {
        insert_project(self.pool, brand).await
    }

    /// Soft-delete a project: stamp `archived_at` so it drops out of
    /// [`list_projects`] while its rows (and FK-referenced children) are
    /// preserved. Idempotent — re-archiving an already-archived project leaves
    /// the original timestamp untouched.
    ///
    /// Story 22.4: archiving a brand stops its schedules immediately; billing
    /// is unaffected because the project row remains durable.
    pub async fn archive_project(&self, id: ProjectId) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            r#"
            UPDATE projects
            SET archived_at = now()
            WHERE id = $1 AND archived_at IS NULL
            "#,
            id as ProjectId,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE schedules
            SET paused = TRUE
            WHERE project_id = $1 AND paused = FALSE
            "#,
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Return the single project's brand config when the deployment holds
    /// exactly one project (the legacy single-project precedence fallback used
    /// by the API boot path: when exactly one project exists, its
    /// name/variants/competitors win over the bootstrap `anseo.yaml`).
    ///
    /// Storage no longer forbids multiple projects — this helper simply yields
    /// `None` when zero or more-than-one projects exist, leaving the boot path
    /// to fall back to the YAML. Archived projects are excluded so a sole
    /// *active* project still resolves after siblings are archived.
    ///
    /// **Story 36.11 (RISK-6)** — this is the storage-layer half of the
    /// v0.2.0 upgrade guarantee. A single-project deployment upgraded to the
    /// multi-project binary calls this on every header-less request; it yields
    /// the sole project so no manual steps or configuration changes are needed.
    pub async fn get_single_brand(&self) -> Result<Option<BrandRow>, Error> {
        let rows = sqlx::query_as!(
            BrandRow,
            r#"
            SELECT
                id           AS "id: ProjectId",
                name,
                variants     AS "variants!: Vec<String>",
                competitors  AS "competitors!: JsonValue",
                site_url
            FROM projects
            WHERE archived_at IS NULL
            ORDER BY created_at ASC
            LIMIT 2
            "#,
        )
        .fetch_all(self.pool)
        .await?;
        if rows.len() == 1 {
            Ok(rows.into_iter().next())
        } else {
            Ok(None)
        }
    }

    /// Count `prompt_runs` belonging to a project (via its prompts). Used to
    /// gate a rename: re-keying with existing runs requires the full cascade
    /// re-key, which is deferred — so a rename is only permitted at zero runs.
    pub async fn prompt_run_count(&self, id: ProjectId) -> Result<i64, Error> {
        let n: i64 = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
            FROM prompt_runs pr
            JOIN prompts p ON p.id = pr.prompt_id
            WHERE p.project_id = $1
            "#,
            id as ProjectId,
        )
        .fetch_one(self.pool)
        .await?;
        Ok(n)
    }

    /// Update brand config in place WITHOUT changing identity. Used when the
    /// brand name is unchanged (only variants/competitors edited).
    pub async fn update_brand(
        &self,
        id: ProjectId,
        name: &str,
        variants: &[String],
        competitors: &JsonValue,
        site_url: Option<&str>,
    ) -> Result<(), Error> {
        sqlx::query!(
            r#"
            UPDATE projects
            SET name = $2, variants = $3, competitors = $4, site_url = $5
            WHERE id = $1
            "#,
            id as ProjectId,
            name,
            variants,
            competitors,
            site_url,
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Re-key a project to a new id (brand rename) — only valid when the
    /// project has no `prompt_runs`, which the caller checks. Everything
    /// happens in one transaction: insert the new project row, encrypt
    /// project-scoped provider keys again for the new id, re-point the other
    /// tables in [`RENAMED_PROJECT_TABLES`], update dashboard references,
    /// prompt ids and the prompt ids held by recommendations, then delete the
    /// old project row.
    ///
    /// Any error rolls the transaction back, so nothing changes:
    ///
    /// - [`RENAME_BLOCKED_BY_VERDICTS`] if this connection can see an accuracy
    ///   verdict of the project;
    /// - [`RENAME_BLOCKED_BY_UNMOVABLE_ROWS`] if the final delete finds a row,
    ///   in a table with a foreign key to projects, that was not moved because
    ///   this connection could not see it, or if `tenant_org_parent_guard`
    ///   rejects moving a row that this connection can see, because the row
    ///   belongs to another organization than the project;
    /// - [`Error::Vault`] if a provider key cannot be encrypted again;
    /// - the database error if the database rejects a step for any other reason,
    ///   for example a new name that is already taken, or a project whose own
    ///   `organization_id` and `org_id` name different organizations, which the
    ///   guard on `projects` rejects.
    ///
    /// `prompt_id_remap` is `(old_prompt_id, new_prompt_id)` pairs computed by
    /// the caller from the new brand name (prompt ids fold in the brand name).
    #[allow(clippy::too_many_arguments)]
    pub async fn rename_on_empty(
        &self,
        old_id: ProjectId,
        new_id: ProjectId,
        new_name: &str,
        variants: &[String],
        competitors: &JsonValue,
        site_url: Option<&str>,
        prompt_id_remap: &[(anseo_core::PromptId, anseo_core::PromptId)],
    ) -> Result<(), Error> {
        self.rename_with(
            old_id,
            new_id,
            new_name,
            variants,
            competitors,
            site_url,
            prompt_id_remap,
        )
        .await
    }

    /// The name Story 70.3 gave this rename when only hosted mode used it.
    /// Identical to [`Self::rename_on_empty`].
    #[allow(clippy::too_many_arguments)]
    pub async fn rename_on_empty_hosted(
        &self,
        old_id: ProjectId,
        new_id: ProjectId,
        new_name: &str,
        variants: &[String],
        competitors: &JsonValue,
        site_url: Option<&str>,
        prompt_id_remap: &[(anseo_core::PromptId, anseo_core::PromptId)],
    ) -> Result<(), Error> {
        self.rename_with(
            old_id,
            new_id,
            new_name,
            variants,
            competitors,
            site_url,
            prompt_id_remap,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn rename_with(
        &self,
        old_id: ProjectId,
        new_id: ProjectId,
        new_name: &str,
        variants: &[String],
        competitors: &JsonValue,
        site_url: Option<&str>,
        prompt_id_remap: &[(anseo_core::PromptId, anseo_core::PromptId)],
    ) -> Result<(), Error> {
        use anseo_core::PromptId;
        let mut tx = self.pool.begin().await?;

        // Carry over org/tenant/created_at from the existing row.
        let existing = sqlx::query!(
            r#"SELECT organization_id, tenant_id, created_at, org_id FROM projects WHERE id = $1"#,
            old_id as ProjectId,
        )
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query!(
            r#"
            INSERT INTO projects (id, name, variants, competitors, site_url, organization_id, tenant_id, created_at, org_id)
            VALUES (
                $1, $2, $3, $4, $5,
                -- A hosted row never leaves here without organization_id.
                COALESCE($6, NULLIF($9, (SELECT id FROM organizations WHERE slug = 'default'))),
                $7, $8, $9
            )
            "#,
            new_id as ProjectId,
            new_name,
            variants,
            competitors,
            site_url,
            existing.organization_id,
            existing.tenant_id,
            existing.created_at,
            existing.org_id,
        )
        .execute(&mut *tx)
        .await?;

        // Accuracy verdicts are append-only (their row-security policies allow
        // only SELECT and INSERT), so they are never moved.
        let verdicts: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accuracy_verdicts WHERE project_id = $1)",
        )
        .bind(old_id)
        .fetch_one(&mut *tx)
        .await?;
        if verdicts {
            return Err(Error::Conflict(RENAME_BLOCKED_BY_VERDICTS));
        }

        let old_uuid = uuid::Uuid::from_bytes(old_id.0.to_bytes());
        let new_uuid = uuid::Uuid::from_bytes(new_id.0.to_bytes());
        use crate::repositories::org_provider_keys::move_project_keys;
        // Move the keys, then lock the old project row. While it is locked, a
        // new key for it waits on its foreign-key check, so a second pass
        // moves any key added in between.
        move_project_keys(&mut tx, old_uuid, new_uuid).await?;
        sqlx::query("SELECT 1 FROM projects WHERE id = $1 FOR UPDATE")
            .bind(old_uuid)
            .execute(&mut *tx)
            .await?;
        move_project_keys(&mut tx, old_uuid, new_uuid).await?;

        // Re-point the other tables that carry project_id. The new project row
        // already exists, so these UPDATEs satisfy the foreign keys. Dynamic
        // SQL (not query!) keeps the list maintainable without a macro per
        // table.
        for table in RENAMED_PROJECT_TABLES {
            // Moved above, encrypted again for the new id.
            if *table == "org_provider_keys" {
                continue;
            }
            let sql = format!("UPDATE {table} SET project_id = $1 WHERE project_id = $2");
            sqlx::query(&sql)
                .bind(new_id)
                .bind(old_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| move_error(table, e))?;
        }

        // Dashboards name the brand inside widget parameters and share links.
        let widgets: Vec<(uuid::Uuid, String)> = sqlx::query_as(
            "SELECT id, params->>'brand_id' FROM dashboard_widgets \
                 WHERE org_id = $1 AND jsonb_typeof(params->'brand_id') = 'string' FOR UPDATE",
        )
        .bind(existing.org_id)
        .fetch_all(&mut *tx)
        .await?;
        for (widget, brand) in widgets {
            let named = uuid::Uuid::parse_str(&brand).ok().or_else(|| {
                brand
                    .parse::<ProjectId>()
                    .ok()
                    .map(|p| uuid::Uuid::from_bytes(p.0.to_bytes()))
            });
            if named == Some(old_uuid) {
                sqlx::query(
                    "UPDATE dashboard_widgets \
                         SET params = jsonb_set(params, '{brand_id}', to_jsonb($1::text)) \
                         WHERE org_id = $2 AND id = $3",
                )
                .bind(new_uuid.to_string())
                .bind(existing.org_id)
                .bind(widget)
                .execute(&mut *tx)
                .await?;
            }
        }
        sqlx::query(
            "UPDATE dashboard_share_links \
                 SET authorized_brand_ids = array_replace(authorized_brand_ids, $1, $2) \
                 WHERE org_id = $3 AND $1 = ANY (authorized_brand_ids)",
        )
        .bind(old_uuid)
        .bind(new_uuid)
        .bind(existing.org_id)
        .execute(&mut *tx)
        .await?;

        // Re-key prompt ids. The caller checked that there are no prompt_runs;
        // one that still references an old id fails this UPDATE.
        for (old_pid, new_pid) in prompt_id_remap {
            sqlx::query(
                "UPDATE recommendations \
                     SET payload = jsonb_set(payload, '{affected_prompt_id}', to_jsonb($1::text)) \
                     WHERE project_id = $2 AND payload->>'affected_prompt_id' = $3",
            )
            .bind(new_pid.to_string())
            .bind(new_id)
            .bind(old_pid.to_string())
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                r#"UPDATE prompts SET id = $1 WHERE id = $2"#,
                *new_pid as PromptId,
                *old_pid as PromptId,
            )
            .execute(&mut *tx)
            .await?;
        }
        delete_renamed_project(&mut tx, old_id).await?;

        tx.commit().await?;
        Ok(())
    }
}

/// [`Error::Conflict`] reason when a rename finds accuracy verdicts of the
/// project.
pub const RENAME_BLOCKED_BY_VERDICTS: &str = "the project has accuracy verdicts";

/// [`Error::Conflict`] reason when some rows cannot be moved to the new id.
/// Either `tenant_org_parent_guard` rejects moving a row of another organization
/// (see `move_error`), or a foreign key blocks deleting the old project row or
/// that delete takes other rows with it, because rows were not moved, for
/// example because row security hides them from this connection.
pub const RENAME_BLOCKED_BY_UNMOVABLE_ROWS: &str = "the project has rows that cannot be moved";

/// The error for a failed move of the rows of `table` to the new project id.
///
/// `tenant_org_parent_guard` rejects a row whose `org_id` differs from the
/// project's. That is a refusal, recognised by both the SQLSTATE and the
/// constraint name the guard raises; the cause is logged. Any other error is
/// returned as it is.
fn move_error(table: &str, e: sqlx::Error) -> Error {
    let guarded = e.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23514") && db.constraint() == Some("tenant_org_parent_guard")
    });
    if guarded {
        tracing::warn!(table, error = %e, "brand rename: the organization guard rejected a row");
        Error::Conflict(RENAME_BLOCKED_BY_UNMOVABLE_ROWS)
    } else {
        e.into()
    }
}

/// Delete the old row of a renamed project, refusing if that would lose or
/// strand a row in a table with a foreign key to projects.
///
/// Foreign-key actions ignore row security, so such a row that the connection
/// could not see, and therefore did not move, either blocks this delete or is
/// deleted with the project. Both refuse the rename. The deletions are counted
/// in PostgreSQL's statistics, so detecting them needs `track_counts`, which is
/// on by default.
///
/// Three tables have row security and a `project_id` without a foreign key:
/// accuracy_verdicts, brand_grants and recommendations. Rows hidden there are
/// not detected and keep the old id. A connection that bypasses row security
/// sees them: the rename moves a grant, and is refused for a verdict and for a
/// recommendation of another organization, which `tenant_org_parent_guard`
/// rejects.
async fn delete_renamed_project(
    conn: &mut sqlx::PgConnection,
    old_id: ProjectId,
) -> Result<(), Error> {
    // Rows this transaction has deleted from user tables other than `projects`.
    const DELETED: &str = "SELECT COALESCE(SUM(n_tup_del), 0)::bigint \
         FROM pg_stat_xact_user_tables WHERE relid <> 'projects'::regclass";
    let before: i64 = sqlx::query_scalar(DELETED).fetch_one(&mut *conn).await?;
    let deleted = sqlx::query!(r#"DELETE FROM projects WHERE id = $1"#, old_id as ProjectId,)
        .execute(&mut *conn)
        .await;
    if let Err(e) = deleted {
        // PostgreSQL 18 reports ON DELETE RESTRICT as 23001, earlier as 23503.
        let blocked = e
            .as_database_error()
            .and_then(|db| db.code())
            .is_some_and(|code| code == "23503" || code == "23001");
        return Err(if blocked {
            Error::Conflict(RENAME_BLOCKED_BY_UNMOVABLE_ROWS)
        } else {
            e.into()
        });
    }
    let after: i64 = sqlx::query_scalar(DELETED).fetch_one(&mut *conn).await?;
    if after != before {
        return Err(Error::Conflict(RENAME_BLOCKED_BY_UNMOVABLE_ROWS));
    }
    Ok(())
}

/// Every table whose `project_id` follows a renamed project. A test checks this
/// list against the schema.
pub const RENAMED_PROJECT_TABLES: &[&str] = &[
    "prompts",
    "api_keys",
    "schedules",
    "webhooks",
    "notification_targets",
    "benchmark_consent",
    // Story 44.1: identified-tier contributions carry an ON DELETE
    // RESTRICT FK to projects, so the old project row cannot be deleted
    // until these rows are re-pointed at the new id. Their
    // `consent_record_id` FK targets benchmark_consent.id (the row id,
    // unchanged by a re-key), so it stays valid across the move.
    "contributions",
    "anonymous_contributions",
    "contribution_resolutions",
    "etl_jobs",
    "alert_rules",
    // No FK to projects, but scoped by project_id (see migration
    // 20260530120000 / analytics_migration_state).
    "recommendations",
    "analytics_migration_state",
    // Story 70.3: grants, project-scoped keys and recorded history.
    "brand_grants",
    "org_provider_keys",
    "audit_runs",
    "crawler_events",
    "brand_ground_truth_facts",
];

/// Inserts a project owned by the organization of the current scope. The
/// executor must run inside that scope.
pub(crate) async fn insert_project<'e, E>(
    executor: E,
    brand: &BrandConfig,
) -> Result<ProjectId, Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let id = project_id_for_name(&brand.name);
    sqlx::query!(
        r#"
            INSERT INTO projects (id, name, variants, site_url, created_at, organization_id, org_id)
            VALUES (
                $1, $2, $3, $4, $5,
                NULLIF(default_org_id(), (SELECT id FROM organizations WHERE slug = 'default')),
                default_org_id()
            )
            "#,
        id as ProjectId,
        brand.name,
        &brand.variants,
        brand.site_url.as_deref(),
        Utc::now(),
    )
    .execute(executor)
    .await?;
    Ok(id)
}
