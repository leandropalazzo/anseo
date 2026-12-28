//! Widget bindings and filter presets, validated by the Story 69.1 registry and
//! parameter validator. Pure: nothing here touches the database.

use anseo_analytics::semantic::catalog::{Catalog, Recipe};
use anseo_analytics::semantic::{params, PreflightReport};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const WIDGET_TYPES: &[&str] = &[
    "kpi",
    "time_series",
    "provider_bar",
    "citation_matrix",
    "readiness_scatter",
    "claim_gap_list",
];

pub const GRID_COLUMNS: i32 = 12;
pub const MAX_HEIGHT: i32 = 24;
/// Far below `i32::MAX`, so grid arithmetic cannot overflow.
pub const MAX_ROW: i32 = 10_000;
const MAX_OPTIONS_BYTES: usize = 8 * 1024;

const SQL_FIELDS: &[&str] = &["sql", "query", "raw_query"];

/// True when any object key at any depth is a SQL-carrying field.
pub fn carries_sql(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            SQL_FIELDS.iter().any(|f| key.eq_ignore_ascii_case(f)) || carries_sql(value)
        }),
        Value::Array(items) => items.iter().any(carries_sql),
        _ => false,
    }
}

pub fn valid_position(x: i32, y: i32, w: i32, h: i32) -> bool {
    (0..GRID_COLUMNS).contains(&x)
        && (1..=GRID_COLUMNS).contains(&w)
        && x + w <= GRID_COLUMNS
        && (0..=MAX_ROW).contains(&y)
        && (1..=MAX_HEIGHT).contains(&h)
}

pub fn valid_options(options: &Value) -> bool {
    options.is_object() && options.to_string().len() <= MAX_OPTIONS_BYTES
}

/// Run the Story 69.1 preflight on a widget's parameters.
pub fn check_params(
    catalog: &Catalog,
    recipe: &Recipe,
    parameters: &Value,
) -> Result<params::Validated, PreflightReport> {
    params::validate(catalog, recipe, parameters, Utc::now().date_naive())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    PreviousPeriod,
    PreviousYear,
    None,
}

/// A dashboard's saved filter preset. The date range is `window_days` ending on
/// `end_date`, the same shape and bounds as the recipe parameters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_days: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare: Option<Compare>,
}

impl GlobalFilters {
    fn entries(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(v) = self.window_days {
            out.insert("window_days".into(), v.into());
        }
        if let Some(v) = &self.end_date {
            out.insert("end_date".into(), v.clone().into());
        }
        if let Some(v) = &self.providers {
            out.insert("providers".into(), v.clone().into());
        }
        if let Some(v) = &self.domain {
            out.insert("domain".into(), v.clone().into());
        }
        out
    }

    /// Validate each value against a recipe parameter of the same name and
    /// normalise it. Domain ownership is checked separately.
    pub fn validated(mut self, catalog: &Catalog) -> Result<Self, PreflightReport> {
        for (name, value) in self.entries() {
            let Some((recipe, def)) = catalog
                .recipes
                .iter()
                .find_map(|r| r.parameters.iter().find(|p| p.name == name).map(|p| (r, p)))
            else {
                continue;
            };
            let mut probe = recipe.clone();
            let mut def = def.clone();
            def.required = false;
            probe.parameters = vec![def];
            let validated = check_params(catalog, &probe, &serde_json::json!({ name: value }))?;
            if self.providers.is_some() && validated.providers.is_some() {
                self.providers = validated.providers;
            }
            if self.domain.is_some() && validated.domain.is_some() {
                self.domain = validated.domain;
            }
        }
        Ok(self)
    }

    /// The widget's parameters with the dashboard's filters applied on top, for
    /// the parameters this recipe actually has.
    pub fn merge(&self, recipe: &Recipe, parameters: &Value) -> Value {
        let mut out = parameters.as_object().cloned().unwrap_or_default();
        for (name, value) in self.entries() {
            if recipe.parameters.iter().any(|p| p.name == name) {
                out.insert(name, value);
            }
        }
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_analytics::semantic::catalog;
    use serde_json::json;

    #[test]
    fn sql_fields_are_found_at_any_depth_and_case() {
        for value in [
            json!({"sql": "x"}),
            json!({"options": {"a": [{"Raw_Query": 1}]}}),
            json!([{"QUERY": null}]),
        ] {
            assert!(carries_sql(&value), "{value}");
        }
        assert!(!carries_sql(&json!({"title": "sql", "queries": 1})));
    }

    #[test]
    fn grid_bounds() {
        assert!(valid_position(0, 0, 12, 24));
        for (x, y, w, h) in [
            (-1, 0, 1, 1),
            (0, 0, 0, 1),
            (7, 0, 6, 1),
            (0, -1, 1, 1),
            (0, 0, 1, 0),
            (0, 0, 1, 25),
            (i32::MAX, 0, i32::MAX, 1),
        ] {
            assert!(!valid_position(x, y, w, h), "{x} {y} {w} {h}");
        }
    }

    #[test]
    fn filters_use_the_recipe_allowlists() {
        let c = catalog().unwrap();
        let parse = |v: Value| serde_json::from_value::<GlobalFilters>(v).unwrap();
        for bad in [
            json!({"window_days": 367}),
            json!({"end_date": "yesterday"}),
            json!({"providers": ["skynet"]}),
            json!({"providers": []}),
            json!({"domain": "not a domain"}),
        ] {
            assert!(parse(bad.clone()).validated(c).is_err(), "{bad}");
        }
        let ok = parse(json!({"domain": "WWW.Example.com", "compare": "none"}))
            .validated(c)
            .unwrap();
        assert_eq!(ok.domain.as_deref(), Some("example.com"));
        assert!(serde_json::from_value::<GlobalFilters>(json!({"compare": "last_week"})).is_err());

        let credits = c.recipe("credit_burn_and_margin_forecast").unwrap();
        let merged = parse(json!({"window_days": 7, "domain": "example.com"}))
            .merge(credits, &json!({"window_days": 30}));
        assert_eq!(merged, json!({"window_days": 7}));
    }
}
