//! Preflight parameter validation. Pure: no query runs until it succeeds.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::catalog::{Catalog, ParamDef, ParamType, Recipe};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeMismatch {
    pub parameter: String,
    pub expected: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub missing_parameters: Vec<String>,
    pub unused_parameters: Vec<String>,
    pub type_mismatches: Vec<TypeMismatch>,
}

impl PreflightReport {
    fn is_clean(&self) -> bool {
        self.missing_parameters.is_empty()
            && self.unused_parameters.is_empty()
            && self.type_mismatches.is_empty()
    }
}

/// Validated, defaulted parameters of one recipe run.
#[derive(Debug, Clone)]
pub struct Validated {
    pub brand_id: Option<Uuid>,
    pub window_days: i64,
    /// `end_date` exactly as supplied; `None` means "rolling, up to today".
    pub requested_end_date: Option<NaiveDate>,
    pub end_date: NaiveDate,
    pub providers: Option<Vec<String>>,
    pub domain: Option<String>,
    pub limit: i64,
}

impl Validated {
    /// Current window is `[from, to)`; the previous one `[previous_from, from)`
    /// has the same length. All boundaries are UTC midnights.
    pub fn to(&self) -> DateTime<Utc> {
        midnight(self.end_date + Duration::days(1))
    }

    pub fn from(&self) -> DateTime<Utc> {
        self.to() - Duration::days(self.window_days)
    }

    pub fn previous_from(&self) -> DateTime<Utc> {
        self.from() - Duration::days(self.window_days)
    }

    /// The parameters echoed in the `WidgetSpec`: enough to re-run the recipe.
    pub fn echo(&self, recipe: &Recipe, brand_id: Option<Uuid>) -> Value {
        let mut out = Map::new();
        for p in &recipe.parameters {
            let value = match p.name.as_str() {
                "brand_id" => brand_id.map(|b| Value::String(b.to_string())),
                "window_days" => Some(self.window_days.into()),
                "end_date" => self
                    .requested_end_date
                    .map(|d| Value::String(d.to_string())),
                "providers" => self.providers.clone().map(Into::into),
                "domain" => self.domain.clone().map(Value::String),
                "limit" => Some(self.limit.into()),
                _ => None,
            };
            if let Some(value) = value {
                out.insert(p.name.clone(), value);
            }
        }
        Value::Object(out)
    }
}

fn midnight(date: NaiveDate) -> DateTime<Utc> {
    date.and_time(chrono::NaiveTime::MIN).and_utc()
}

/// Accept a project id as UUID or ULID text.
pub fn parse_id(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s).ok().or_else(|| {
        s.parse::<anseo_core::ProjectId>()
            .ok()
            .map(|p| Uuid::from_bytes(p.0.to_bytes()))
    })
}

fn valid_domain(s: &str) -> bool {
    s.len() <= 253
        && s.contains('.')
        && !s.starts_with(['.', '-'])
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// Validate `params` (a JSON object, or null for none) against the recipe.
/// A JSON `null` value means "not supplied".
pub fn validate(
    catalog: &Catalog,
    recipe: &Recipe,
    params: &Value,
    today: NaiveDate,
) -> Result<Validated, PreflightReport> {
    let mut report = PreflightReport::default();
    let mut out = Validated {
        brand_id: None,
        window_days: 30,
        requested_end_date: None,
        end_date: today,
        providers: None,
        domain: None,
        limit: 25,
    };

    let empty = Map::new();
    let object = match params {
        Value::Null => &empty,
        Value::Object(map) => map,
        _ => {
            report.type_mismatches.push(TypeMismatch {
                parameter: "parameters".into(),
                expected: "object".into(),
                message: "`parameters` must be a JSON object".into(),
            });
            return Err(report);
        }
    };

    for key in object.keys() {
        if !recipe.parameters.iter().any(|p| &p.name == key) {
            report.unused_parameters.push(key.clone());
        }
    }

    for def in &recipe.parameters {
        match object.get(&def.name) {
            None | Some(Value::Null) => {
                if def.required {
                    report.missing_parameters.push(def.name.clone());
                } else if let Some(default) = def.default {
                    apply_integer(&mut out, &def.name, default);
                }
            }
            Some(value) => {
                if let Err(message) = apply(catalog, def, value, &mut out) {
                    report.type_mismatches.push(TypeMismatch {
                        parameter: def.name.clone(),
                        expected: expected(def),
                        message,
                    });
                }
            }
        }
    }

    report.unused_parameters.sort();
    if report.is_clean() {
        Ok(out)
    } else {
        Err(report)
    }
}

fn expected(def: &ParamDef) -> String {
    match def.kind {
        ParamType::Id => "project id (UUID or ULID)".into(),
        ParamType::Integer => format!(
            "integer in [{}, {}]",
            def.min.unwrap_or(i64::MIN),
            def.max.unwrap_or(i64::MAX)
        ),
        ParamType::Date => "date YYYY-MM-DD between 2000-01-01 and 2100-12-31".into(),
        ParamType::ProviderList => "non-empty array of allowed providers".into(),
        ParamType::Domain => "domain name".into(),
    }
}

fn apply_integer(out: &mut Validated, name: &str, value: i64) {
    match name {
        "window_days" => out.window_days = value,
        "limit" => out.limit = value,
        _ => {}
    }
}

// Messages never echo the supplied value: it may be arbitrary caller text.
fn apply(
    catalog: &Catalog,
    def: &ParamDef,
    value: &Value,
    out: &mut Validated,
) -> Result<(), String> {
    match def.kind {
        ParamType::Id => {
            let id = value
                .as_str()
                .and_then(parse_id)
                .ok_or("not a project id")?;
            out.brand_id = Some(id);
        }
        ParamType::Integer => {
            let n = value.as_i64().ok_or("not an integer")?;
            if def.min.is_some_and(|m| n < m) || def.max.is_some_and(|m| n > m) {
                return Err("out of range".into());
            }
            apply_integer(out, &def.name, n);
        }
        ParamType::Date => {
            let date = value
                .as_str()
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .ok_or("not a YYYY-MM-DD date")?;
            let min = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or(date);
            let max = NaiveDate::from_ymd_opt(2100, 12, 31).unwrap_or(date);
            if date < min || date > max {
                return Err("out of range".into());
            }
            out.end_date = date;
            out.requested_end_date = Some(date);
        }
        ParamType::ProviderList => {
            let items = value.as_array().ok_or("not an array")?;
            if items.is_empty() {
                return Err("must not be empty".into());
            }
            let allowed = catalog.provider_allowlist();
            let mut providers = Vec::new();
            for item in items {
                let name = item.as_str().ok_or("entries must be strings")?;
                if !allowed.iter().any(|a| a == name) {
                    return Err("contains a provider that is not allowed".into());
                }
                providers.push(name.to_string());
            }
            providers.sort();
            providers.dedup();
            out.providers = Some(providers);
        }
        ParamType::Domain => {
            // Any string is accepted as a bind value only if it looks like a
            // host name; ownership is checked against the database afterwards.
            let raw = value.as_str().ok_or("not a string")?;
            let domain = raw.trim().to_ascii_lowercase();
            let domain = domain.strip_prefix("www.").unwrap_or(&domain);
            if !valid_domain(domain) {
                return Err("not a domain name".into());
            }
            out.domain = Some(domain.to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::catalog::catalog;
    use serde_json::json;

    fn run(recipe: &str, params: Value) -> Result<Validated, PreflightReport> {
        let c = catalog().unwrap();
        validate(
            c,
            c.recipe(recipe).unwrap(),
            &params,
            NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
        )
    }

    #[test]
    fn reports_missing_unused_and_mismatched() {
        let report = run(
            "citation_drop_diagnostics",
            json!({"nope": 1, "providers": ["skynet"], "end_date": "yesterday"}),
        )
        .unwrap_err();
        assert_eq!(report.missing_parameters, ["window_days"]);
        assert_eq!(report.unused_parameters, ["nope"]);
        let names: Vec<&str> = report
            .type_mismatches
            .iter()
            .map(|m| m.parameter.as_str())
            .collect();
        assert_eq!(names, ["end_date", "providers"]);
    }

    #[test]
    fn enforces_maximum_window() {
        assert!(run("citation_drop_diagnostics", json!({"window_days": 367})).is_err());
        assert!(run("citation_drop_diagnostics", json!({"window_days": 0})).is_err());
        assert!(run("citation_drop_diagnostics", json!({"window_days": 366})).is_ok());
    }

    #[test]
    fn periods_are_equal_length_and_adjacent() {
        let v = run("citation_drop_diagnostics", json!({"window_days": 7})).unwrap();
        assert_eq!(v.to().to_rfc3339(), "2026-03-16T00:00:00+00:00");
        assert_eq!(v.from().to_rfc3339(), "2026-03-09T00:00:00+00:00");
        assert_eq!(v.previous_from().to_rfc3339(), "2026-03-02T00:00:00+00:00");
        assert_eq!(v.to() - v.from(), v.from() - v.previous_from());
    }

    #[test]
    fn injection_text_is_rejected_for_typed_parameters() {
        let payload = "'; DROP TABLE citations; --";
        for params in [
            json!({"brand_id": payload}),
            json!({"providers": [payload]}),
            json!({"end_date": payload}),
        ] {
            assert!(run("provider_sov_comparison", params).is_err());
        }
        let report = run(
            "readiness_vs_citation_correlation",
            json!({"domain": payload}),
        )
        .unwrap_err();
        assert!(!serde_json::to_string(&report).unwrap().contains("DROP"));
    }
}
