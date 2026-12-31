//! Versioned, declarative semantic catalog: metrics, dimensions, entities and
//! Analysis Recipes, embedded at compile time and validated fail-closed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use anseo_core::access::caps;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::lint::{lint_capability, lint_template};

const CATALOG_YAML: &str = include_str!("catalog.yaml");
const RECIPES_YAML: &str = include_str!("recipes.yaml");

macro_rules! templates {
    ($($name:literal),+ $(,)?) => {
        &[$(($name, include_str!(concat!("sql/", $name, ".sql")))),+]
    };
}

/// Every server-side SQL template, keyed `<recipe_id|shared>.<template_id>`.
const TEMPLATES: &[(&str, &str)] = templates![
    "apex_www_parity_evidence.audits",
    "apex_www_parity_evidence.cited_hosts",
    "apex_www_parity_evidence.citations",
    "citation_drop_diagnostics.breakdown",
    "citation_drop_diagnostics.daily",
    "citation_drop_diagnostics.presence",
    "citation_source_domain_gaps.coverage",
    "citation_source_domain_gaps.gaps",
    "claim_fact_check_gaps.claims",
    "credit_burn_and_margin_forecast.balance",
    "credit_burn_and_margin_forecast.ledger",
    "provider_sov_comparison.sov",
    "provider_sov_trend.daily",
    "provider_sov_trend.runs",
    "readiness_vs_citation_correlation.readiness",
    "shared.audit_freshness",
    "shared.brand_ownership",
    "shared.credit_freshness",
    "shared.domain_ownership",
    "shared.runs_freshness",
];

/// Bind counts of the shared templates.
const SHARED_BINDS: &[(&str, usize)] = &[
    ("shared.audit_freshness", 2),
    ("shared.brand_ownership", 2),
    ("shared.credit_freshness", 1),
    ("shared.domain_ownership", 2),
    ("shared.runs_freshness", 2),
];

pub const CHART_TYPES: &[&str] = &["bar", "line", "area", "kpi", "table", "scatter", "list"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub entity_id: String,
    pub description: String,
    pub lineage: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dimension {
    pub dimension_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_source: Option<String>,
    #[serde(default)]
    pub lineage: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionNote {
    pub version: u32,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    pub metric_id: String,
    pub version: u32,
    pub changelog: Vec<VersionNote>,
    pub display_name: String,
    #[serde(default)]
    pub definition: String,
    pub unit: String,
    pub aggregation: String,
    pub grain: String,
    #[serde(default)]
    pub dimensions: Vec<String>,
    #[serde(default)]
    pub lineage: Vec<String>,
    pub freshness: String,
    pub owner: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    /// Project identifier (UUID or ULID).
    Id,
    Integer,
    /// `YYYY-MM-DD`, UTC.
    Date,
    ProviderList,
    Domain,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamDef {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ParamType,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bind {
    OrgId,
    ProjectId,
    PreviousFrom,
    From,
    To,
    Providers,
    Domain,
    /// Host keys of the audited hosts, derived by the engine from the rows of
    /// earlier templates of the same recipe. Never a caller value.
    CitedHostKeys,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateRef {
    pub id: String,
    pub binds: Vec<Bind>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FreshnessRef {
    pub template: String,
    pub binds: Vec<Bind>,
    pub rule: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub recipe_id: String,
    pub version: u32,
    pub title: String,
    pub description: String,
    pub topics: Vec<String>,
    pub synonyms: Vec<String>,
    pub output_shape: String,
    pub chart_type: String,
    pub brand_scoped: bool,
    /// Capability a caller needs, on top of organization read access, to see
    /// this recipe's data. Mandatory when the recipe is not brand-scoped,
    /// because no brand grant protects it.
    #[serde(default)]
    pub required_capability: Option<String>,
    pub parameters: Vec<ParamDef>,
    pub metrics: Vec<String>,
    pub sources: Vec<String>,
    pub templates: Vec<TemplateRef>,
    pub freshness: FreshnessRef,
}

/// Declarable `required_capability` values and the access-policy slug each one
/// is enforced as.
const RECIPE_CAPABILITIES: &[(&str, &str)] = &[("billing:read", caps::BILLING_READ)];

/// The access-policy slug of a declared capability; `None` when unknown.
pub fn capability_slug(declared: &str) -> Option<&'static str> {
    RECIPE_CAPABILITIES
        .iter()
        .find(|(name, _)| *name == declared)
        .map(|(_, slug)| *slug)
}

/// Every declarable capability, as `(declared name, access-policy slug)`.
pub fn recipe_capabilities() -> &'static [(&'static str, &'static str)] {
    RECIPE_CAPABILITIES
}

/// What a caller needs before a recipe may run for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate<'a> {
    /// Brand-scoped with no extra capability: brand grants protect it.
    Open,
    Requires {
        declared: &'a str,
        slug: &'static str,
    },
    /// Nothing protects the recipe, or its capability is unknown: nobody may
    /// run it.
    Closed,
}

impl Recipe {
    /// Fails closed independently of catalog validation.
    pub fn gate(&self) -> Gate<'_> {
        match self.required_capability.as_deref().map(str::trim) {
            None | Some("") if self.brand_scoped => Gate::Open,
            None | Some("") => Gate::Closed,
            Some(declared) => match capability_slug(declared) {
                Some(slug) => Gate::Requires { declared, slug },
                None => Gate::Closed,
            },
        }
    }

    /// Whether a holder of the `granted` declared capabilities may see this
    /// recipe's data.
    pub fn permitted_by(&self, granted: &[String]) -> bool {
        match self.gate() {
            Gate::Open => true,
            Gate::Requires { declared, .. } => granted.iter().any(|g| g == declared),
            Gate::Closed => false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogFile {
    entities: Vec<Entity>,
    dimensions: Vec<Dimension>,
    metrics: Vec<Metric>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeFile {
    recipes: Vec<Recipe>,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("semantic catalog is invalid: {0}")]
pub struct CatalogError(pub String);

#[derive(Debug)]
pub struct Catalog {
    pub version: String,
    pub entities: Vec<Entity>,
    pub dimensions: Vec<Dimension>,
    pub metrics: Vec<Metric>,
    pub recipes: Vec<Recipe>,
    templates: BTreeMap<String, &'static str>,
}

impl Catalog {
    /// Parse and validate catalog sources. Any violation rejects the whole
    /// catalog.
    pub fn load(
        catalog_yaml: &str,
        recipes_yaml: &str,
        templates: &[(&str, &'static str)],
    ) -> Result<Self, CatalogError> {
        let file: CatalogFile = serde_yaml::from_str(catalog_yaml)
            .map_err(|e| CatalogError(format!("catalog.yaml: {e}")))?;
        let recipes: RecipeFile = serde_yaml::from_str(recipes_yaml)
            .map_err(|e| CatalogError(format!("recipes.yaml: {e}")))?;

        let mut hasher = Sha256::new();
        for part in [catalog_yaml, recipes_yaml] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part.as_bytes());
        }
        let mut map = BTreeMap::new();
        for (name, sql) in templates {
            if map.insert((*name).to_string(), *sql).is_some() {
                return Err(CatalogError(format!("duplicate template `{name}`")));
            }
        }
        for (name, sql) in &map {
            hasher.update(name.as_bytes());
            hasher.update((sql.len() as u64).to_be_bytes());
            hasher.update(sql.as_bytes());
        }

        let catalog = Self {
            version: hex(&hasher.finalize()),
            entities: file.entities,
            dimensions: file.dimensions,
            metrics: file.metrics,
            recipes: recipes.recipes,
            templates: map,
        };
        catalog.validate()?;
        Ok(catalog)
    }

    fn validate(&self) -> Result<(), CatalogError> {
        let fail = |m: String| Err(CatalogError(m));
        unique(
            "entity_id",
            self.entities.iter().map(|e| e.entity_id.as_str()),
        )?;
        unique(
            "dimension_id",
            self.dimensions.iter().map(|d| d.dimension_id.as_str()),
        )?;
        unique(
            "metric_id",
            self.metrics.iter().map(|m| m.metric_id.as_str()),
        )?;
        unique(
            "recipe_id",
            self.recipes.iter().map(|r| r.recipe_id.as_str()),
        )?;

        for e in &self.entities {
            if e.description.trim().is_empty() || e.lineage.is_empty() {
                return fail(format!(
                    "entity `{}` lacks description or lineage",
                    e.entity_id
                ));
            }
        }
        for d in &self.dimensions {
            if d.kind.trim().is_empty() || d.lineage.is_empty() {
                return fail(format!(
                    "dimension `{}` lacks type or lineage",
                    d.dimension_id
                ));
            }
        }
        for d in &self.dimensions {
            let has_source = d
                .value_source
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            if d.allowed_values.is_empty() && !has_source {
                return fail(format!(
                    "dimension `{}` lacks allowed_values or value_source",
                    d.dimension_id
                ));
            }
        }
        let dimensions: BTreeSet<&str> = self
            .dimensions
            .iter()
            .map(|d| d.dimension_id.as_str())
            .collect();
        for m in &self.metrics {
            let id = &m.metric_id;
            for (field, value) in [
                ("definition", &m.definition),
                ("unit", &m.unit),
                ("aggregation", &m.aggregation),
                ("grain", &m.grain),
                ("freshness", &m.freshness),
                ("owner", &m.owner),
                ("display_name", &m.display_name),
            ] {
                if value.trim().is_empty() {
                    return fail(format!("metric `{id}` has no {field}"));
                }
            }
            if m.lineage.is_empty() || m.lineage.iter().any(|l| l.split_once('.').is_none()) {
                return fail(format!("metric `{id}` lacks table.column lineage"));
            }
            for d in &m.dimensions {
                if !dimensions.contains(d.as_str()) {
                    return fail(format!("metric `{id}` references unknown dimension `{d}`"));
                }
            }
            let versions: Vec<u32> = m.changelog.iter().map(|c| c.version).collect();
            if versions.windows(2).any(|w| w[1] <= w[0])
                || versions.last() != Some(&m.version)
                || versions.first() == Some(&0)
            {
                return fail(format!("metric `{id}` versions are not monotonic"));
            }
        }
        for (name, binds) in SHARED_BINDS {
            self.lint(name, *binds)?;
        }
        let metrics: BTreeSet<&str> = self.metrics.iter().map(|m| m.metric_id.as_str()).collect();
        for r in &self.recipes {
            let id = &r.recipe_id;
            if r.version == 0 || r.title.trim().is_empty() || r.description.trim().is_empty() {
                return fail(format!("recipe `{id}` lacks version, title or description"));
            }
            if !CHART_TYPES.contains(&r.chart_type.as_str()) {
                return fail(format!("recipe `{id}` has unknown chart type"));
            }
            if r.metrics.is_empty() || r.sources.is_empty() || r.templates.is_empty() {
                return fail(format!("recipe `{id}` lacks metrics, sources or templates"));
            }
            if r.sources.iter().any(|s| s.split_once('.').is_none()) {
                return fail(format!("recipe `{id}` has a source without table.column"));
            }
            for m in &r.metrics {
                if !metrics.contains(m.as_str()) {
                    return fail(format!("recipe `{id}` references unknown metric `{m}`"));
                }
            }
            lint_capability(r.brand_scoped, r.required_capability.as_deref())
                .map_err(|e| CatalogError(format!("recipe `{id}` {e}")))?;
            unique("parameter", r.parameters.iter().map(|p| p.name.as_str()))?;
            for t in &r.templates {
                self.lint(&format!("{id}.{}", t.id), t.binds.len())?;
            }
            self.lint(
                &format!("shared.{}", r.freshness.template),
                r.freshness.binds.len(),
            )?;
        }
        Ok(())
    }

    fn lint(&self, name: &str, binds: usize) -> Result<(), CatalogError> {
        let sql = self
            .templates
            .get(name)
            .ok_or_else(|| CatalogError(format!("missing SQL template `{name}`")))?;
        lint_template(sql, binds).map_err(|e| CatalogError(format!("template `{name}`: {e}")))
    }

    pub fn recipe(&self, id: &str) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.recipe_id == id)
    }

    pub fn metric(&self, id: &str) -> Option<&Metric> {
        self.metrics.iter().find(|m| m.metric_id == id)
    }

    /// Template text. Names are validated at load, so a miss is a programming
    /// error surfaced to the caller rather than a panic.
    pub fn template(&self, name: &str) -> Option<&'static str> {
        self.templates.get(name).copied()
    }

    pub fn templates(&self) -> impl Iterator<Item = (&str, &'static str)> {
        self.templates.iter().map(|(k, v)| (k.as_str(), *v))
    }

    pub fn provider_allowlist(&self) -> &[String] {
        self.dimensions
            .iter()
            .find(|d| d.dimension_id == "provider")
            .map(|d| d.allowed_values.as_slice())
            .unwrap_or_default()
    }

    /// Strict JSON Schema of a recipe's parameters.
    pub fn parameter_schema(&self, recipe: &Recipe) -> Value {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for p in &recipe.parameters {
            let mut schema = self.param_type_schema(p);
            if let Some(obj) = schema.as_object_mut() {
                obj.insert("description".into(), Value::String(p.description.clone()));
                if let Some(d) = p.default {
                    obj.insert("default".into(), d.into());
                }
            }
            properties.insert(p.name.clone(), schema);
            if p.required {
                required.push(Value::String(p.name.clone()));
            }
        }
        serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    }

    fn param_type_schema(&self, p: &ParamDef) -> Value {
        match p.kind {
            ParamType::Id => serde_json::json!({"type": "string", "format": "uuid"}),
            ParamType::Date => serde_json::json!({"type": "string", "format": "date"}),
            ParamType::Domain => serde_json::json!({"type": "string", "maxLength": 253}),
            ParamType::Integer => {
                let mut s = serde_json::json!({"type": "integer"});
                if let Some(min) = p.min {
                    s["minimum"] = min.into();
                }
                if let Some(max) = p.max {
                    s["maximum"] = max.into();
                }
                s
            }
            ParamType::ProviderList => serde_json::json!({
                "type": "array",
                "items": {"type": "string", "enum": self.provider_allowlist()},
                "minItems": 1,
            }),
        }
    }
}

fn unique<'a>(what: &str, ids: impl Iterator<Item = &'a str>) -> Result<(), CatalogError> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if id.trim().is_empty() || !seen.insert(id) {
            return Err(CatalogError(format!("empty or duplicate {what} `{id}`")));
        }
    }
    Ok(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The embedded catalog. Loaded once; an invalid catalog stays an error for
/// the life of the process (fail closed).
pub fn catalog() -> Result<&'static Catalog, CatalogError> {
    static CATALOG: OnceLock<Result<Catalog, CatalogError>> = OnceLock::new();
    CATALOG
        .get_or_init(|| Catalog::load(CATALOG_YAML, RECIPES_YAML, TEMPLATES))
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(catalog: &str, recipes: &str) -> Result<Catalog, CatalogError> {
        Catalog::load(catalog, recipes, TEMPLATES)
    }

    fn mutated(from: &str, to: &str) -> String {
        assert!(CATALOG_YAML.contains(from), "fixture text missing: {from}");
        CATALOG_YAML.replacen(from, to, 1)
    }

    fn rejects(catalog_yaml: &str, needle: &str) {
        let err = load(catalog_yaml, RECIPES_YAML).expect_err("must fail closed");
        assert!(err.0.contains(needle), "unexpected error: {err}");
    }

    #[test]
    fn embedded_catalog_loads_with_eight_recipes() {
        let c = catalog().unwrap();
        let ids: Vec<&str> = c.recipes.iter().map(|r| r.recipe_id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "citation_drop_diagnostics",
                "provider_sov_comparison",
                "readiness_vs_citation_correlation",
                "credit_burn_and_margin_forecast",
                "claim_fact_check_gaps",
                "citation_source_domain_gaps",
                "provider_sov_trend",
                "apex_www_parity_evidence",
            ]
        );
    }

    #[test]
    fn catalog_version_is_a_stable_content_hash() {
        let a = load(CATALOG_YAML, RECIPES_YAML).unwrap();
        let b = load(CATALOG_YAML, RECIPES_YAML).unwrap();
        assert_eq!(a.version, b.version);
        assert_eq!(a.version.len(), 64);
        let changed = load(
            &mutated("display_name: Citations\n", "display_name: Cites\n"),
            RECIPES_YAML,
        )
        .unwrap();
        assert_ne!(a.version, changed.version);
    }

    #[test]
    fn duplicate_ids_fail_closed() {
        rejects(
            &mutated("metric_id: citation_count", "metric_id: share_of_voice"),
            "duplicate metric_id",
        );
        rejects(
            &mutated("dimension_id: prompt", "dimension_id: provider"),
            "duplicate dimension_id",
        );
    }

    #[test]
    fn unknown_dimension_fails_closed() {
        rejects(
            &mutated(
                "dimensions: [brand, provider, prompt, day]",
                "dimensions: [galaxy]",
            ),
            "unknown dimension",
        );
    }

    #[test]
    fn missing_definition_or_lineage_fails_closed() {
        rejects(
            &mutated(
                "definition: Number of prompt runs with status ok in the window.",
                "definition: ''",
            ),
            "no definition",
        );
        rejects(
            &mutated(
                "lineage: [prompt_runs.id, prompt_runs.status, prompt_runs.started_at]\n    freshness",
                "lineage: []\n    freshness",
            ),
            "lineage",
        );
    }

    #[test]
    fn a_dimension_without_values_or_a_source_fails_closed() {
        let source = "    value_source: names of the prompts of the brand\n";
        for replacement in ["", "    value_source: '  '\n", "    allowed_values: []\n"] {
            rejects(
                &mutated(source, replacement),
                "lacks allowed_values or value_source",
            );
        }
    }

    #[test]
    fn non_monotonic_versions_fail_closed() {
        rejects(
            &mutated(
                "changelog: [{version: 1, note: Initial definition.}]",
                "changelog: [{version: 2, note: b}, {version: 1, note: a}]",
            ),
            "monotonic",
        );
    }

    #[test]
    fn an_unprotected_recipe_fails_closed() {
        const DECLARED: &str = "    required_capability: billing:read\n";
        assert!(RECIPES_YAML.contains(DECLARED));
        for (replacement, needle) in [
            ("", "declares no required_capability"),
            (
                "    required_capability: '  '\n",
                "declares no required_capability",
            ),
            ("    required_capability: billing:raed\n", "unknown"),
        ] {
            let recipes = RECIPES_YAML.replacen(DECLARED, replacement, 1);
            let err = load(CATALOG_YAML, &recipes).expect_err("must fail closed");
            assert!(err.0.contains(needle), "unexpected error: {err}");
        }
    }

    #[test]
    fn the_runtime_gate_fails_closed_without_catalog_validation() {
        let mut recipe = catalog()
            .unwrap()
            .recipe("credit_burn_and_margin_forecast")
            .unwrap()
            .clone();
        let billing = vec!["billing:read".to_string()];
        assert!(recipe.permitted_by(&billing) && !recipe.permitted_by(&[]));
        for declared in [None, Some(String::new()), Some("nope".to_string())] {
            recipe.required_capability = declared;
            assert_eq!(recipe.gate(), Gate::Closed);
            assert!(!recipe.permitted_by(&billing));
        }
        recipe.brand_scoped = true;
        recipe.required_capability = None;
        assert_eq!(recipe.gate(), Gate::Open);
    }

    #[test]
    fn a_write_template_fails_closed() {
        let mut templates = TEMPLATES.to_vec();
        templates.retain(|(n, _)| *n != "provider_sov_comparison.sov");
        templates.push(("provider_sov_comparison.sov", "DELETE FROM citations"));
        let err = Catalog::load(CATALOG_YAML, RECIPES_YAML, &templates).unwrap_err();
        assert!(err.0.contains("provider_sov_comparison.sov"), "{err}");
    }

    #[test]
    fn every_embedded_template_is_used_and_read_only() {
        let c = catalog().unwrap();
        let mut used: BTreeSet<String> = SHARED_BINDS.iter().map(|(n, _)| n.to_string()).collect();
        for r in &c.recipes {
            for t in &r.templates {
                used.insert(format!("{}.{}", r.recipe_id, t.id));
            }
        }
        let all: BTreeSet<String> = c.templates().map(|(n, _)| n.to_string()).collect();
        assert_eq!(used, all);
        for (name, sql) in c.templates() {
            let head = sql.trim_start().to_ascii_lowercase();
            assert!(
                head.starts_with("select") || head.starts_with("with"),
                "{name}"
            );
        }
    }

    /// A declared bind must restrict the rows. A condition that is true for
    /// every value would only make the bind appear in the SQL for the lint.
    #[test]
    fn no_template_mentions_a_bind_in_an_always_true_condition() {
        let c = catalog().unwrap();
        for (name, sql) in c.templates() {
            let flat = sql
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            for n in 1..=9 {
                let always = format!("${n}::text is null or ${n}::text is not null");
                assert!(!flat.contains(&always), "{name}");
            }
        }
        let parity = c.recipe("apex_www_parity_evidence").unwrap();
        let binds = |id: &str| {
            let template = parity.templates.iter().find(|t| t.id == id).unwrap();
            template.binds.clone()
        };
        // The caller's domain filters the audits; the citations are limited to
        // the hosts of the audits that passed it.
        assert_eq!(binds("audits").last(), Some(&Bind::Domain));
        assert_eq!(binds("citations").last(), Some(&Bind::CitedHostKeys));
        assert!(!binds("citations").contains(&Bind::Domain));
        assert_eq!(binds("cited_hosts").len(), 4);
    }

    /// The parity templates must give the same rows in every database locale
    /// and collation. They may fold only the ASCII letters, with `translate`,
    /// and may not use a text operation whose result depends on the locale:
    /// case folding functions, case-insensitive matching, or a character range
    /// in a regular expression.
    #[test]
    fn parity_templates_use_no_locale_dependent_text_operation() {
        let c = catalog().unwrap();
        let mut seen = 0;
        for (name, sql) in c.templates() {
            if !name.starts_with("apex_www_parity_evidence.") {
                continue;
            }
            seen += 1;
            let flat = sql.to_ascii_lowercase();
            for banned in [
                "lower(", "upper(", "initcap(", "ilike", "~*", "collate", "a-z", "0-9", "a-f",
                "[[:", "\\w", "\\d", "\\s",
            ] {
                assert!(!flat.contains(banned), "{name} uses `{banned}`");
            }
            assert!(
                flat.contains("translate("),
                "{name} must fold ASCII letters"
            );
        }
        assert_eq!(seen, 3);
    }
}
