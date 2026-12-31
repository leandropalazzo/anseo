//! Governed analytics: a semantic catalog and deterministic Analysis Recipes
//! (Story 69.1), following the `dbt-nova` pattern natively.
//!
//! No caller or model ever supplies SQL: they select a `recipe_id` and typed
//! parameters, both validated here before anything runs.

pub mod catalog;
pub mod engine;
pub mod lint;
pub mod params;
mod shape;
pub mod widget;

use std::collections::BTreeSet;

use serde_json::{json, Value};

pub use catalog::{
    catalog, recipe_capabilities, Catalog, CatalogError, Gate, Metric, ParamType, Recipe,
};
pub use engine::{
    guarded_transaction, run_recipe, run_recipe_at, EngineConfig, RecipeError, RunContext,
    RunOutcome,
};
pub use params::{PreflightReport, TypeMismatch};
pub use widget::{Status, WidgetSpec};

pub const WIDGET_SPEC_SCHEMA: &str = include_str!("widget_spec.schema.json");

pub const DEFAULT_SEARCH_LIMIT: usize = 10;
pub const MAX_SEARCH_LIMIT: usize = 50;

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "by", "did", "do", "does", "for", "how", "i", "in", "is", "it",
    "last", "me", "my", "of", "on", "our", "show", "the", "this", "to", "vs", "was", "we", "week",
    "what", "when", "where", "why", "will", "with", "month",
];

fn words(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !STOPWORDS.contains(w))
        // Fold simple plurals so "citations" matches "citation".
        .map(|w| w.strip_suffix('s').filter(|s| s.len() > 2).unwrap_or(w))
        .map(str::to_string)
        .collect()
}

fn score(recipe: &Recipe, query: &str, terms: &BTreeSet<String>) -> (u32, Vec<String>) {
    let title = words(&recipe.title);
    let description = words(&recipe.description);
    let topics: Vec<BTreeSet<String>> = recipe.topics.iter().map(|t| words(t)).collect();
    let synonyms: BTreeSet<String> = recipe.synonyms.iter().flat_map(|s| words(s)).collect();

    let mut total = 0;
    for term in terms {
        if title.contains(term) {
            total += 5;
        }
        if topics.iter().any(|t| t.contains(term)) {
            total += 4;
        }
        if synonyms.contains(term) {
            total += 3;
        }
        if description.contains(term) {
            total += 1;
        }
    }
    let query = query.to_lowercase();
    total += 8 * recipe
        .synonyms
        .iter()
        .filter(|s| query.contains(s.as_str()))
        .count() as u32;
    let matched = recipe
        .topics
        .iter()
        .zip(&topics)
        .filter(|(_, t)| !t.is_disjoint(terms))
        .map(|(name, _)| name.clone())
        .collect();
    (total, matched)
}

/// Deterministic lexical ranking. An empty query lists every recipe.
pub fn search_recipes(
    query: Option<&str>,
    topic: Option<&str>,
    limit: Option<usize>,
) -> Result<Value, CatalogError> {
    let catalog = catalog()?;
    let query = query.unwrap_or("").trim();
    let terms = words(query);
    let topic = topic.map(str::trim).filter(|t| !t.is_empty());
    let limit = limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);

    let mut ranked: Vec<(u32, &Recipe, Vec<String>)> = catalog
        .recipes
        .iter()
        .filter(|r| topic.is_none_or(|t| r.topics.iter().any(|x| x.eq_ignore_ascii_case(t))))
        .map(|r| {
            let (s, matched) = score(r, query, &terms);
            (s, r, matched)
        })
        .filter(|(s, _, _)| query.is_empty() || *s > 0)
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.recipe_id.cmp(&b.1.recipe_id))
    });
    ranked.truncate(limit);

    Ok(json!({
        "catalog_version": catalog.version,
        "recipes": ranked
            .into_iter()
            .map(|(_, r, matched)| json!({
                "recipe_id": r.recipe_id,
                "version": r.version,
                "title": r.title,
                "description": r.description,
                "matched_topics": matched,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// Full recipe definition: parameters, defaults, output shape and lineage.
/// SQL templates are never included.
pub fn get_recipe(recipe_id: &str) -> Result<Option<Value>, CatalogError> {
    let catalog = catalog()?;
    let Some(recipe) = catalog.recipe(recipe_id) else {
        return Ok(None);
    };
    let defaults: serde_json::Map<String, Value> = recipe
        .parameters
        .iter()
        .filter_map(|p| p.default.map(|d| (p.name.clone(), d.into())))
        .collect();
    Ok(Some(json!({
        "catalog_version": catalog.version,
        "recipe_id": recipe.recipe_id,
        "version": recipe.version,
        "title": recipe.title,
        "description": recipe.description,
        "topics": recipe.topics,
        "synonyms": recipe.synonyms,
        "parameter_schema": catalog.parameter_schema(recipe),
        "defaults": defaults,
        "output_shape": {
            "chart_type": recipe.chart_type,
            "description": recipe.output_shape,
        },
        "lineage": {
            "metrics": recipe.metrics,
            "sources": recipe.sources,
            "definitions": recipe
                .metrics
                .iter()
                .filter_map(|m| catalog.metric(m))
                .collect::<Vec<_>>(),
        },
        "freshness_rule": recipe.freshness.rule,
        "required_capability": recipe.required_capability,
    })))
}

/// Catalog metrics with definitions, grain, freshness and lineage.
pub fn list_metrics(query: Option<&str>) -> Result<Value, CatalogError> {
    let catalog = catalog()?;
    let needle = query.unwrap_or("").trim().to_lowercase();
    let metrics: Vec<&Metric> = catalog
        .metrics
        .iter()
        .filter(|m| {
            needle.is_empty()
                || [&m.metric_id, &m.display_name, &m.definition]
                    .iter()
                    .any(|f| f.to_lowercase().contains(&needle))
        })
        .collect();
    Ok(json!({ "catalog_version": catalog.version, "metrics": metrics }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &Value) -> Vec<String> {
        v["recipes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["recipe_id"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn search_ranks_deterministically() {
        for (query, expected) in [
            ("citation drop", "citation_drop_diagnostics"),
            (
                "Why did my citations drop last week?",
                "citation_drop_diagnostics",
            ),
            (
                "How does my share of voice compare across providers?",
                "provider_sov_comparison",
            ),
            (
                "when will my run credits run out",
                "credit_burn_and_margin_forecast",
            ),
            (
                "are llms saying wrong facts about us",
                "claim_fact_check_gaps",
            ),
        ] {
            let first = search_recipes(Some(query), None, None).unwrap();
            assert_eq!(ids(&first)[0], expected, "{query}");
            assert_eq!(first, search_recipes(Some(query), None, None).unwrap());
        }
    }

    #[test]
    fn search_filters_by_topic_and_limit_and_returns_nothing_for_nonsense() {
        let all = search_recipes(None, None, None).unwrap();
        assert_eq!(ids(&all).len(), 8);
        let credits = search_recipes(None, Some("credits"), None).unwrap();
        assert_eq!(ids(&credits), ["credit_burn_and_margin_forecast"]);
        assert_eq!(ids(&search_recipes(None, None, Some(2)).unwrap()).len(), 2);
        assert!(ids(&search_recipes(Some("zzzz qqqq"), None, None).unwrap()).is_empty());
    }

    #[test]
    fn get_recipe_and_metrics_never_expose_sql() {
        let c = catalog().unwrap();
        let mut text = list_metrics(None).unwrap().to_string();
        for r in &c.recipes {
            text.push_str(&get_recipe(&r.recipe_id).unwrap().unwrap().to_string());
        }
        assert!(!text.to_lowercase().contains("select "));
        assert!(get_recipe("drop_everything").unwrap().is_none());
    }
}
