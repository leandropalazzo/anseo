//! Guarded, read-only, organization-scoped recipe execution.
//!
//! Every run: preflight (no queries) -> `begin_in_org` -> `SET TRANSACTION READ
//! ONLY` -> `statement_timeout` -> ownership checks -> templates with bind
//! values and a hard row cap -> rollback.

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use anseo_storage::Storage;

use super::catalog::{catalog, hex, Bind, Catalog, CatalogError, Recipe};
use super::params::{self, PreflightReport, Validated};
use super::shape::{self, Shaped};
use super::widget::{
    Definition, Freshness, Lineage, Provenance, Status, Table, WidgetSpec, WIDGET_SPEC_VERSION,
};

pub const DEFAULT_STATEMENT_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_ROW_CAP: usize = 5_000;

/// Server-side execution limits. Never settable by a client.
#[derive(Debug, Clone, Copy)]
pub struct EngineConfig {
    pub statement_timeout_ms: u64,
    pub row_cap: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            statement_timeout_ms: DEFAULT_STATEMENT_TIMEOUT_MS,
            row_cap: DEFAULT_ROW_CAP,
        }
    }
}

impl EngineConfig {
    pub fn from_env() -> Self {
        fn read<T: std::str::FromStr + PartialOrd + Default>(name: &str, default: T) -> T {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .filter(|v| *v > T::default())
                .unwrap_or(default)
        }
        Self {
            statement_timeout_ms: read(
                "ANSEO_ANALYTICS_STATEMENT_TIMEOUT_MS",
                DEFAULT_STATEMENT_TIMEOUT_MS,
            ),
            row_cap: read("ANSEO_ANALYTICS_ROW_CAP", DEFAULT_ROW_CAP),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecipeError {
    #[error("unknown recipe")]
    UnknownRecipe,
    #[error("invalid parameters")]
    InvalidParameters(PreflightReport),
    /// Also used for another organization's brand or domain (no existence leak).
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("recipe exceeded the statement timeout")]
    Timeout,
    /// A recipe whose result is only correct when complete met the row cap.
    #[error("recipe result exceeded the row limit")]
    RowLimit,
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("recipe execution failed: {0}")]
    Database(sqlx::Error),
}

impl From<sqlx::Error> for RecipeError {
    fn from(err: sqlx::Error) -> Self {
        // 57014 = query_canceled, raised by statement_timeout.
        match &err {
            sqlx::Error::Database(db) if db.code().as_deref() == Some("57014") => Self::Timeout,
            _ => Self::Database(err),
        }
    }
}

/// Who is asking. `org_id` comes from authentication, never from parameters.
#[derive(Debug, Clone, Copy)]
pub struct RunContext {
    pub org_id: Uuid,
    /// Brand used when `brand_id` is not supplied.
    pub default_brand: Uuid,
}

/// A recipe result plus the bounded aggregates an LLM may see.
#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub widget: WidgetSpec,
    /// Aggregated breakdown values only; never raw rows or claim text.
    pub llm_breakdown: Vec<Value>,
}

/// Open the org-scoped, read-only, time-limited transaction recipes run in.
/// Row security admits the organization's own rows: every tenant row carries
/// its owning organization in `org_id` (Story 70.2).
pub async fn guarded_transaction(
    storage: &Storage,
    org_id: Uuid,
    config: EngineConfig,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = storage.begin_in_org(org_id).await?;
    sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(config.statement_timeout_ms.to_string())
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

struct Binds {
    org_id: Uuid,
    project_id: Uuid,
    previous_from: DateTime<Utc>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    providers: Option<Vec<String>>,
    domain: Option<String>,
    cited_host_keys: Vec<String>,
}

type PgQuery<'q> = sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>;

impl Binds {
    fn apply<'q>(&self, mut query: PgQuery<'q>, binds: &[Bind]) -> PgQuery<'q> {
        for bind in binds {
            query = match bind {
                Bind::OrgId => query.bind(self.org_id),
                Bind::ProjectId => query.bind(self.project_id),
                Bind::PreviousFrom => query.bind(self.previous_from),
                Bind::From => query.bind(self.from),
                Bind::To => query.bind(self.to),
                Bind::Providers => query.bind(self.providers.clone()),
                Bind::Domain => query.bind(self.domain.clone()),
                Bind::CitedHostKeys => query.bind(self.cited_host_keys.clone()),
            };
        }
        query
    }
}

/// Parity-recipe ownership: audit targets and project site URLs of the
/// organization, read like the recipe reads them.
async fn parity_owns_domain(
    tx: &mut Transaction<'static, Postgres>,
    org_id: Uuid,
    domain: &str,
) -> Result<bool, RecipeError> {
    let targets = sqlx::query(
        "SELECT to_jsonb(t) AS row FROM (SELECT a.target FROM audit_runs a \
         JOIN projects pj ON pj.id = a.project_id \
         WHERE pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1 AND a.org_id = $1) AS t",
    )
    .bind(org_id)
    .fetch_all(&mut **tx)
    .await?;
    let site_urls = sqlx::query(
        "SELECT to_jsonb(p) AS row FROM (SELECT pj.site_url FROM projects pj \
         WHERE pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1 \
         AND pj.site_url IS NOT NULL) AS p",
    )
    .bind(org_id)
    .fetch_all(&mut **tx)
    .await?;
    let json = |rows: Vec<sqlx::postgres::PgRow>| {
        rows.iter()
            .map(|r| r.try_get::<Value, _>("row"))
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(shape::parity_owns_domain(
        domain,
        &json(targets)?,
        &json(site_urls)?,
    ))
}

/// Run one template under the row cap, returning each row as a JSON object.
async fn fetch_capped(
    tx: &mut Transaction<'static, Postgres>,
    sql: &str,
    binds: &Binds,
    order: &[Bind],
    cap: usize,
) -> Result<(Vec<Value>, bool), RecipeError> {
    // The only dynamic part is the bind position of the server-side cap.
    let wrapped = format!(
        "SELECT to_jsonb(capped) AS row FROM (\n{sql}\n) AS capped LIMIT ${}",
        order.len() + 1
    );
    let limit = i64::try_from(cap.saturating_add(1)).unwrap_or(i64::MAX);
    let rows = binds
        .apply(sqlx::query(&wrapped), order)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
    let truncated = rows.len() > cap;
    let rows = rows
        .iter()
        .take(cap)
        .map(|r| r.try_get::<Value, _>("row"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((rows, truncated))
}

/// Required `table.column` sources that do not exist.
async fn missing_sources(
    tx: &mut Transaction<'static, Postgres>,
    sources: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    let (tables, columns): (Vec<String>, Vec<String>) = sources
        .iter()
        .filter_map(|s| s.split_once('.'))
        .map(|(t, c)| (t.to_string(), c.to_string()))
        .unzip();
    sqlx::query_scalar(
        "SELECT s.t || '.' || s.c FROM unnest($1::text[], $2::text[]) AS s(t, c) \
         WHERE NOT EXISTS (SELECT 1 FROM pg_attribute a \
           WHERE a.attrelid = to_regclass(s.t) AND a.attname = s.c \
             AND a.attnum > 0 AND NOT a.attisdropped) \
         ORDER BY 1",
    )
    .bind(tables)
    .bind(columns)
    .fetch_all(&mut **tx)
    .await
}

fn lineage(catalog: &Catalog, recipe: &Recipe) -> Lineage {
    Lineage {
        metrics: recipe.metrics.clone(),
        sources: recipe.sources.clone(),
        definitions: recipe
            .metrics
            .iter()
            .filter_map(|m| catalog.metric(m))
            .map(|m| Definition {
                metric_id: m.metric_id.clone(),
                version: m.version,
                definition: m.definition.clone(),
                grain: m.grain.clone(),
            })
            .collect(),
    }
}

fn template<'c>(catalog: &'c Catalog, name: &str) -> Result<&'c str, RecipeError> {
    catalog
        .template(name)
        .ok_or_else(|| CatalogError(format!("missing SQL template `{name}`")).into())
}

/// Validate and execute a recipe with today's UTC date as the rolling default.
pub async fn run_recipe(
    storage: &Storage,
    config: EngineConfig,
    ctx: RunContext,
    recipe_id: &str,
    parameters: &Value,
) -> Result<RunOutcome, RecipeError> {
    run_recipe_at(storage, config, ctx, recipe_id, parameters, Utc::now()).await
}

/// [`run_recipe`] with an explicit clock.
pub async fn run_recipe_at(
    storage: &Storage,
    config: EngineConfig,
    ctx: RunContext,
    recipe_id: &str,
    parameters: &Value,
    now: DateTime<Utc>,
) -> Result<RunOutcome, RecipeError> {
    let catalog = catalog()?;
    let recipe = catalog
        .recipe(recipe_id)
        .ok_or(RecipeError::UnknownRecipe)?;
    let today: NaiveDate = now.date_naive();
    let validated = params::validate(catalog, recipe, parameters, today)
        .map_err(RecipeError::InvalidParameters)?;

    let mut tx = guarded_transaction(storage, ctx.org_id, config).await?;
    let outcome = execute(&mut tx, config, ctx, catalog, recipe, &validated, now).await;
    // Read-only work: always roll back.
    tx.rollback().await.ok();
    outcome
}

async fn execute(
    tx: &mut Transaction<'static, Postgres>,
    config: EngineConfig,
    ctx: RunContext,
    catalog: &Catalog,
    recipe: &Recipe,
    validated: &Validated,
    now: DateTime<Utc>,
) -> Result<RunOutcome, RecipeError> {
    let brand_id = recipe
        .brand_scoped
        .then(|| validated.brand_id.unwrap_or(ctx.default_brand));
    let mut binds = Binds {
        org_id: ctx.org_id,
        project_id: brand_id.unwrap_or(ctx.default_brand),
        previous_from: validated.previous_from(),
        from: validated.from(),
        to: validated.to(),
        providers: validated.providers.clone(),
        domain: validated.domain.clone(),
        cited_host_keys: Vec::new(),
    };

    let unavailable = missing_sources(tx, &recipe.sources).await?;

    let mut brand_name = String::new();
    if let Some(brand) = brand_id {
        let row = sqlx::query(template(catalog, "shared.brand_ownership")?)
            .bind(brand)
            .bind(ctx.org_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(RecipeError::NotFound("brand"))?;
        brand_name = row.try_get("name")?;
    }

    let mut hashes = Vec::new();
    let mut row_count = 0u64;
    let mut truncated = false;
    let mut results = shape::Rows::new();
    let mut as_of: Option<String> = None;

    if unavailable.is_empty() {
        if let Some(domain) = &validated.domain {
            let shared_owned = sqlx::query(template(catalog, "shared.domain_ownership")?)
                .bind(ctx.org_id)
                .bind(domain)
                .fetch_optional(&mut **tx)
                .await?
                .is_some();
            // The parity recipe lists domains read with the URL parser, so a
            // domain it lists can fail the shared check, which splits the
            // stored target as text. It then checks the organization's audit
            // targets and site URLs with the recipe's own host parsing.
            let owned = shared_owned
                || (recipe.recipe_id == shape::PARITY
                    && parity_owns_domain(tx, ctx.org_id, domain).await?);
            if !owned {
                return Err(RecipeError::NotFound("domain"));
            }
        }
        for t in &recipe.templates {
            let sql = template(catalog, &format!("{}.{}", recipe.recipe_id, t.id))?;
            let (rows, cut) = fetch_capped(tx, sql, &binds, &t.binds, config.row_cap).await?;
            // These recipes are only correct when complete. A parity status
            // is derived from all the evidence of a domain, so a cut result
            // could state a wrong status or count. A cut trend would show
            // measured days as gaps and lose the previous period.
            if cut && [shape::PARITY, shape::SOV_TREND].contains(&recipe.recipe_id.as_str()) {
                return Err(RecipeError::RowLimit);
            }
            if recipe.recipe_id == shape::PARITY {
                // The citations query keeps only the host keys of the audited
                // hosts. The URL parser decides which keys those are: the
                // hosts of the audits, then every cited key SQL cannot decide.
                match t.id.as_str() {
                    "audits" => {
                        binds.cited_host_keys =
                            shape::parity_audited_hosts(&rows, validated.domain.as_deref());
                    }
                    "cited_hosts" => {
                        binds.cited_host_keys =
                            shape::parity_cited_host_keys(&binds.cited_host_keys, &rows);
                    }
                    _ => {}
                }
            }
            hashes.push(hex(&Sha256::digest(sql.as_bytes())));
            row_count += rows.len() as u64;
            truncated |= cut;
            results.insert(t.id.clone(), rows);
        }
        let sql = template(catalog, &format!("shared.{}", recipe.freshness.template))?;
        let row = binds
            .apply(sqlx::query(sql), &recipe.freshness.binds)
            .fetch_one(&mut **tx)
            .await?;
        as_of = row
            .try_get::<Option<DateTime<Utc>>, _>("as_of")?
            .map(|t| t.to_rfc3339_opts(SecondsFormat::Micros, true));
    }

    let shaped = if unavailable.is_empty() {
        shape::shape(recipe, validated, &brand_name, &results)
    } else {
        Shaped::unavailable(recipe)
    };

    let status = if !unavailable.is_empty() {
        Status::SourceUnavailable
    } else if shaped.empty {
        Status::Empty
    } else {
        Status::Ok
    };
    let message = match status {
        Status::SourceUnavailable => Some(format!(
            "Required data source is not available on this deployment: {}",
            unavailable.join(", ")
        )),
        Status::Empty => Some("No data matches these parameters.".to_string()),
        Status::Ok => None,
    };
    let is_empty = status != Status::Ok;

    let widget = WidgetSpec {
        widget_spec_version: WIDGET_SPEC_VERSION,
        recipe_id: recipe.recipe_id.clone(),
        recipe_version: recipe.version,
        catalog_version: catalog.version.clone(),
        title: recipe.title.clone(),
        chart_type: recipe.chart_type.clone(),
        axes: shaped.axes,
        // An empty result carries no series, rows or numbers at all.
        series: if is_empty { vec![] } else { shaped.series },
        kpi_summary: if is_empty { vec![] } else { shaped.kpis },
        table: if is_empty {
            Table {
                columns: shaped.table.columns,
                rows: vec![],
            }
        } else {
            shaped.table
        },
        lineage: lineage(catalog, recipe),
        freshness: Freshness {
            as_of,
            rule: recipe.freshness.rule.clone(),
        },
        parameters: validated.echo(recipe, brand_id),
        provenance: Provenance {
            sql_hashes: hashes,
            row_count,
            truncated,
            executed_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        },
        status,
        message,
    };

    Ok(RunOutcome {
        widget,
        llm_breakdown: if is_empty { vec![] } else { shaped.breakdown },
    })
}
