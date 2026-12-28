//! Per-recipe mapping of template rows to `WidgetSpec` parts. Pure and
//! deterministic: ordering comes from the SQL `ORDER BY` or sorted maps.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};

use super::catalog::{catalog, Recipe};
use super::params::Validated;
use super::widget::{Axes, Axis, Kpi, Series, Table};

pub(crate) type Rows = BTreeMap<String, Vec<Value>>;

/// Maximum breakdown entries offered to the LLM projection.
const BREAKDOWN_LIMIT: usize = 8;

pub(crate) struct Shaped {
    pub axes: Axes,
    pub series: Vec<Series>,
    pub kpis: Vec<Kpi>,
    pub table: Table,
    pub breakdown: Vec<Value>,
    pub empty: bool,
}

impl Shaped {
    fn new(recipe: &Recipe) -> Self {
        Self {
            axes: axes(recipe),
            series: vec![],
            kpis: vec![],
            table: Table::default(),
            breakdown: vec![],
            empty: false,
        }
    }

    pub(crate) fn unavailable(recipe: &Recipe) -> Self {
        Self {
            empty: true,
            ..Self::new(recipe)
        }
    }
}

fn axis(field: &str, label: &str, kind: &str) -> Axis {
    Axis {
        field: field.into(),
        label: label.into(),
        kind: kind.into(),
    }
}

fn axes(recipe: &Recipe) -> Axes {
    let (x, y) = match recipe.recipe_id.as_str() {
        "citation_drop_diagnostics" => (
            axis("day_offset", "Day of period", "integer"),
            axis("citations", "Citations", "number"),
        ),
        "provider_sov_comparison" => (
            axis("provider", "Provider", "category"),
            axis("sov", "Share of voice", "percent"),
        ),
        "readiness_vs_citation_correlation" => (
            axis("readiness_score", "Readiness score", "number"),
            axis("citation_rate", "Citation rate", "percent"),
        ),
        "credit_burn_and_margin_forecast" => (
            axis("day", "Day (UTC)", "date"),
            axis("credits", "Run Credits", "number"),
        ),
        "claim_fact_check_gaps" => (
            axis("support", "Support", "category"),
            axis("claims", "Claims", "number"),
        ),
        _ => (
            axis("domain", "Cited domain", "category"),
            axis("citations", "Competitor citations", "number"),
        ),
    };
    Axes { x, y }
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn int(row: &Value, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn round(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn percent(part: i64, whole: i64) -> Option<f64> {
    (whole > 0).then(|| round(part as f64 * 100.0 / whole as f64))
}

fn delta(current: Option<f64>, previous: Option<f64>) -> Option<f64> {
    Some(round(current? - previous?))
}

fn kpi(metric_id: &str, label: &str, value: Option<f64>, unit: &str, delta: Option<f64>) -> Kpi {
    debug_assert!(catalog().is_ok_and(|c| c.metric(metric_id).is_some()));
    Kpi {
        metric_id: metric_id.into(),
        label: label.into(),
        value,
        unit: unit.into(),
        delta,
    }
}

fn columns(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

pub(crate) fn shape(recipe: &Recipe, params: &Validated, brand: &str, rows: &Rows) -> Shaped {
    let mut out = Shaped::new(recipe);
    let get = |id: &str| rows.get(id).map(Vec::as_slice).unwrap_or_default();
    match recipe.recipe_id.as_str() {
        "citation_drop_diagnostics" => citation_drop(
            &mut out,
            params,
            get("daily"),
            get("breakdown"),
            get("presence"),
        ),
        "provider_sov_comparison" => share_of_voice(&mut out, brand, get("sov")),
        "readiness_vs_citation_correlation" => readiness(&mut out, get("readiness")),
        "credit_burn_and_margin_forecast" => {
            credits(&mut out, params, get("ledger"), get("balance"))
        }
        "claim_fact_check_gaps" => claims(&mut out, get("claims")),
        "citation_source_domain_gaps" => {
            domain_gaps(&mut out, params, get("coverage"), get("gaps"))
        }
        _ => out.empty = true,
    }
    out
}

fn citation_drop(
    out: &mut Shaped,
    params: &Validated,
    daily: &[Value],
    breakdown: &[Value],
    presence: &[Value],
) {
    // period -> day offset -> citations
    let mut days: BTreeMap<(&str, i64), i64> = BTreeMap::new();
    let mut totals: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for row in daily {
        let period = text(row, "period");
        days.insert((period, int(row, "day_offset")), int(row, "citations"));
        let entry = totals.entry(period).or_default();
        entry.0 += int(row, "runs");
        entry.1 += int(row, "citations");
    }
    out.empty = totals.values().map(|t| t.0).sum::<i64>() == 0;

    let starts = [
        ("current", "Current period", params.from().date_naive()),
        (
            "previous",
            "Previous period",
            params.previous_from().date_naive(),
        ),
    ];
    for (id, label, start) in starts {
        let points = (0..params.window_days)
            .map(|offset| {
                let date: NaiveDate = start + Duration::days(offset);
                // A day without runs has no measurement, not zero citations.
                json!({"x": offset, "date": date.to_string(), "y": days.get(&(id, offset))})
            })
            .collect();
        out.series.push(Series {
            id: id.into(),
            label: label.into(),
            points,
        });
    }

    let total = |period: &str| totals.get(period).copied();
    let value = |period: &str, f: fn((i64, i64)) -> i64| total(period).map(|t| f(t) as f64);
    let cur_citations = value("current", |t| t.1).or(Some(0.0));
    let prev_citations = value("previous", |t| t.1);
    let cur_runs = value("current", |t| t.0).or(Some(0.0));
    let prev_runs = value("previous", |t| t.0);
    let rate = |period: &str| {
        presence
            .iter()
            .find(|r| text(r, "period") == period)
            .and_then(|r| percent(int(r, "brand_runs"), int(r, "runs")))
    };
    out.kpis = vec![
        kpi(
            "citation_count",
            "Citations",
            cur_citations,
            "citations",
            delta(cur_citations, prev_citations),
        ),
        kpi(
            "successful_run_count",
            "Successful runs",
            cur_runs,
            "runs",
            delta(cur_runs, prev_runs),
        ),
        kpi(
            "brand_mention_presence_rate",
            "Brand presence rate",
            rate("current"),
            "percent",
            delta(rate("current"), rate("previous")),
        ),
    ];

    out.table.columns = columns(&["dimension", "key", "previous", "current", "delta"]);
    let mut per_dimension: BTreeMap<&str, usize> = BTreeMap::new();
    for row in breakdown {
        let (dimension, key) = (text(row, "dimension"), text(row, "key"));
        let (previous, current) = (int(row, "previous"), int(row, "current"));
        out.table.rows.push(vec![
            json!(dimension),
            json!(key),
            json!(previous),
            json!(current),
            json!(current - previous),
        ]);
        // Rows are ordered by delta, so these are the largest drops.
        let seen = per_dimension.entry(dimension).or_default();
        if *seen < 3 {
            *seen += 1;
            out.breakdown
                .push(json!({"dimension": dimension, "key": key,
                "previous": previous, "current": current}));
        }
    }
}

/// `(period, provider)` -> mention runs.
type ProviderCounts<'a> = BTreeMap<(&'a str, &'a str), i64>;

fn share_of_voice(out: &mut Shaped, brand: &str, rows: &[Value]) {
    // (period, provider) -> total; entity -> (is_brand, (period, provider) -> runs)
    let mut totals = ProviderCounts::new();
    let mut entities: BTreeMap<(bool, &str), ProviderCounts<'_>> = BTreeMap::new();
    for row in rows {
        let period = text(row, "period");
        let provider = text(row, "provider");
        let is_brand = row.get("is_brand").and_then(Value::as_bool) == Some(true);
        let n = int(row, "mention_runs");
        *totals.entry((period, provider)).or_default() += n;
        // `!is_brand` sorts the brand first.
        *entities
            .entry((!is_brand, text(row, "entity")))
            .or_default()
            .entry((period, provider))
            .or_default() += n;
    }
    let providers: BTreeSet<&str> = totals
        .keys()
        .filter(|(period, _)| *period == "current")
        .map(|(_, provider)| *provider)
        .collect();
    out.empty = providers.is_empty();

    // The brand always has a series, even when never mentioned.
    if !entities.keys().any(|(not_brand, _)| !not_brand) {
        entities.insert((false, brand), BTreeMap::new());
    }

    let overall = |counts: &BTreeMap<(&str, &str), i64>, period: &str| {
        let sum = |m: &BTreeMap<(&str, &str), i64>| {
            m.iter()
                .filter(|((p, _), _)| *p == period)
                .map(|(_, n)| *n)
                .sum::<i64>()
        };
        percent(sum(counts), sum(&totals))
    };

    out.table.columns = columns(&["provider", "entity", "mention_runs", "share_of_voice"]);
    for ((not_brand, entity), counts) in &entities {
        let mut points = Vec::new();
        for provider in &providers {
            let n = counts.get(&("current", *provider)).copied().unwrap_or(0);
            let total = totals.get(&("current", *provider)).copied().unwrap_or(0);
            let sov = percent(n, total);
            points.push(json!({"x": provider, "y": sov}));
            out.table
                .rows
                .push(vec![json!(provider), json!(entity), json!(n), json!(sov)]);
        }
        out.series.push(Series {
            id: if *not_brand {
                format!("competitor:{entity}")
            } else {
                "brand".into()
            },
            label: (*entity).to_string(),
            points,
        });
        out.breakdown
            .push(json!({"entity": entity, "is_brand": !not_brand,
                "share_of_voice": overall(counts, "current")}));
        if !not_brand {
            out.kpis = vec![kpi(
                "share_of_voice",
                "Share of voice",
                overall(counts, "current"),
                "percent",
                delta(overall(counts, "current"), overall(counts, "previous")),
            )];
        }
    }
    out.table.rows.sort_by_key(|r| {
        (
            r[0].as_str().unwrap_or_default().to_string(),
            r[1].as_str().unwrap_or_default().to_string(),
        )
    });
    out.breakdown.truncate(BREAKDOWN_LIMIT);
}

fn pearson(points: &[(f64, f64)]) -> Option<f64> {
    let n = points.len() as f64;
    if points.len() < 2 {
        return None;
    }
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let cov: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let vx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let vy: f64 = points.iter().map(|p| (p.1 - my).powi(2)).sum();
    (vx > 0.0 && vy > 0.0).then(|| round(cov / (vx * vy).sqrt()))
}

fn readiness(out: &mut Shaped, rows: &[Value]) {
    out.table.columns = columns(&[
        "domain",
        "readiness_score",
        "citing_runs",
        "total_runs",
        "citation_rate",
    ]);
    let mut points = Vec::new();
    let mut pairs = Vec::new();
    for row in rows {
        let domain = text(row, "domain");
        let score = int(row, "readiness_score");
        let (citing, total) = (int(row, "citing_runs"), int(row, "total_runs"));
        // Without any successful run there is no citation rate to plot.
        let Some(rate) = percent(citing, total) else {
            continue;
        };
        pairs.push((score as f64, rate));
        points.push(json!({"x": score, "y": rate, "domain": domain}));
        out.table.rows.push(vec![
            json!(domain),
            json!(score),
            json!(citing),
            json!(total),
            json!(rate),
        ]);
        if out.breakdown.len() < BREAKDOWN_LIMIT {
            out.breakdown
                .push(json!({"domain": domain, "readiness_score": score, "citation_rate": rate}));
        }
    }
    out.empty = pairs.is_empty();
    out.series.push(Series {
        id: "domains".into(),
        label: "Audited domains".into(),
        points,
    });
    let mean = |f: fn(&(f64, f64)) -> f64| {
        (!pairs.is_empty()).then(|| round(pairs.iter().map(f).sum::<f64>() / pairs.len() as f64))
    };
    out.kpis = vec![
        kpi(
            "readiness_citation_correlation",
            "Correlation",
            pearson(&pairs),
            "coefficient",
            None,
        ),
        kpi(
            "readiness_score",
            "Average readiness",
            mean(|p| p.0),
            "score",
            None,
        ),
        kpi(
            "domain_citation_rate",
            "Average citation rate",
            mean(|p| p.1),
            "percent",
            None,
        ),
    ];
}

fn credits(out: &mut Shaped, params: &Validated, ledger: &[Value], balance: &[Value]) {
    out.empty = ledger.is_empty() && balance.is_empty();
    let mut per_day: BTreeMap<&str, i64> = BTreeMap::new();
    let mut per_tier: BTreeMap<&str, i64> = BTreeMap::new();
    for row in ledger {
        *per_day.entry(text(row, "day")).or_default() += int(row, "net_qcr");
        *per_tier.entry(text(row, "engine_tier")).or_default() += int(row, "net_qcr");
    }
    let credits = |qcr: i64| round(qcr as f64 / 4.0);
    let consumed_qcr: i64 = per_day.values().sum();
    let consumed = credits(consumed_qcr);
    let burn = consumed_qcr as f64 / 4.0 / params.window_days as f64;

    let start = params.from().date_naive();
    let points = (0..params.window_days)
        .map(|offset| {
            let day = (start + Duration::days(offset)).to_string();
            // The ledger is complete, so a day without entries consumed zero.
            let qcr = per_day.get(day.as_str()).copied().unwrap_or(0);
            json!({"x": day, "y": credits(qcr)})
        })
        .collect();
    out.series.push(Series {
        id: "consumed".into(),
        label: "Run Credits consumed".into(),
        points,
    });

    let remaining = balance
        .first()
        .map(|b| credits(int(b, "monthly_remaining_qcr") + int(b, "topup_remaining_qcr")));
    let days_to_reset = balance.first().and_then(|b| {
        let reset = NaiveDate::parse_from_str(text(b, "reset_date"), "%Y-%m-%d").ok()?;
        Some((reset - params.end_date).num_days().max(0))
    });
    let exhaustion = remaining.filter(|_| burn > 0.0).map(|r| round(r / burn));
    let margin = remaining
        .zip(days_to_reset)
        .map(|(r, d)| round(r - burn * d as f64));
    out.kpis = vec![
        kpi(
            "run_credits_consumed",
            "Run Credits consumed",
            Some(consumed),
            "credits",
            None,
        ),
        kpi(
            "run_credit_burn_rate",
            "Daily burn rate",
            Some(round(burn)),
            "credits_per_day",
            None,
        ),
        kpi(
            "run_credits_remaining",
            "Run Credits remaining",
            remaining,
            "credits",
            None,
        ),
        kpi(
            "run_credit_days_to_exhaustion",
            "Days to exhaustion",
            exhaustion,
            "days",
            None,
        ),
        kpi(
            "run_credit_margin_at_reset",
            "Projected margin at reset",
            margin,
            "credits",
            None,
        ),
    ];
    out.table.columns = columns(&["engine_tier", "credits"]);
    for (tier, qcr) in per_tier {
        out.table.rows.push(vec![json!(tier), json!(credits(qcr))]);
        if out.breakdown.len() < BREAKDOWN_LIMIT {
            out.breakdown
                .push(json!({"engine_tier": tier, "credits": credits(qcr)}));
        }
    }
}

fn claims(out: &mut Shaped, rows: &[Value]) {
    out.empty = rows.is_empty();
    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    let mut gap_keys: BTreeMap<(&str, &str), i64> = BTreeMap::new();
    out.table.columns = columns(&["claim", "provider", "support", "fact_key"]);
    for row in rows {
        let support = text(row, "support");
        *counts.entry(support).or_default() += 1;
        if support == "supported" {
            continue;
        }
        let fact_key = row.get("fact_key").cloned().unwrap_or(Value::Null);
        out.table.rows.push(vec![
            json!(text(row, "claim_text")),
            json!(text(row, "provider")),
            json!(support),
            fact_key,
        ]);
        *gap_keys
            .entry((support, text(row, "provider")))
            .or_default() += 1;
    }
    let count = |s: &str| counts.get(s).copied().unwrap_or(0);
    let total = rows.len() as i64;
    let gaps = count("contradicted") + count("unsupported");
    out.series.push(Series {
        id: "claims".into(),
        label: "Claims by support".into(),
        points: ["contradicted", "unsupported", "supported"]
            .iter()
            .map(|s| json!({"x": s, "y": count(s)}))
            .collect(),
    });
    out.kpis = vec![
        kpi(
            "brand_claim_count",
            "Claims checked",
            Some(total as f64),
            "claims",
            None,
        ),
        kpi(
            "claim_gap_count",
            "Claim gaps",
            Some(gaps as f64),
            "claims",
            None,
        ),
        kpi(
            "claim_gap_rate",
            "Gap rate",
            percent(gaps, total),
            "percent",
            None,
        ),
    ];
    // Counts only: claim text is row-level content and is never offered.
    out.breakdown = gap_keys
        .into_iter()
        .take(BREAKDOWN_LIMIT)
        .map(|((support, provider), n)| json!({"support": support, "provider": provider, "claims": n}))
        .collect();
}

fn domain_gaps(out: &mut Shaped, params: &Validated, coverage: &[Value], rows: &[Value]) {
    let competitor_runs = coverage
        .first()
        .map(|r| int(r, "competitor_runs"))
        .unwrap_or(0);
    out.empty = competitor_runs == 0;

    let mut domains: BTreeMap<&str, BTreeMap<&str, i64>> = BTreeMap::new();
    let mut competitors: BTreeSet<&str> = BTreeSet::new();
    for row in rows {
        let competitor = text(row, "competitor");
        competitors.insert(competitor);
        *domains
            .entry(text(row, "domain"))
            .or_default()
            .entry(competitor)
            .or_default() += int(row, "citations");
    }
    let gap_count = domains.len();
    let mut ranked: Vec<(&str, i64, &BTreeMap<&str, i64>)> = domains
        .iter()
        .map(|(d, c)| (*d, c.values().sum(), c))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let total: i64 = ranked.iter().map(|r| r.1).sum();
    ranked.truncate(params.limit as usize);

    out.table.columns = vec!["domain".into()];
    out.table
        .columns
        .extend(competitors.iter().map(|c| (*c).to_string()));
    out.table.columns.push("total".into());
    let mut points = Vec::new();
    for (domain, sum, per) in ranked {
        let mut row = vec![json!(domain)];
        row.extend(
            competitors
                .iter()
                .map(|c| json!(per.get(c).copied().unwrap_or(0))),
        );
        row.push(json!(sum));
        out.table.rows.push(row);
        points.push(json!({"x": domain, "y": sum}));
        if out.breakdown.len() < BREAKDOWN_LIMIT {
            out.breakdown
                .push(json!({"domain": domain, "competitor_citations": sum}));
        }
    }
    out.series.push(Series {
        id: "competitor_citations".into(),
        label: "Competitor citations".into(),
        points,
    });
    out.kpis = vec![
        kpi(
            "competitor_only_domain_count",
            "Competitor-only domains",
            Some(gap_count as f64),
            "domains",
            None,
        ),
        kpi(
            "competitor_domain_citations",
            "Competitor citations",
            Some(total as f64),
            "citations",
            None,
        ),
    ];
}

#[cfg(test)]
#[path = "shape_tests.rs"]
mod tests;
