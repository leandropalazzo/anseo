//! Per-recipe mapping of template rows to `WidgetSpec` parts. Pure and
//! deterministic: ordering comes from the SQL `ORDER BY` or sorted maps.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};

use super::catalog::{catalog, Recipe};
use super::params::Validated;
use super::widget::{Axes, Axis, Kpi, Series, Table};

pub(crate) type Rows = BTreeMap<String, Vec<Value>>;

/// The apex / www parity recipe, which the engine runs in two dependent steps.
pub(crate) const PARITY: &str = "apex_www_parity_evidence";
pub(crate) const SOV_TREND: &str = "provider_sov_trend";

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
        SOV_TREND => (
            axis("day", "Day (UTC)", "date"),
            axis("sov", "Share of voice", "percent"),
        ),
        "apex_www_parity_evidence" => (
            axis("domain", "Audited domain", "category"),
            axis("citations", "Citations", "number"),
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
        SOV_TREND => sov_trend(&mut out, params, get("daily"), get("runs")),
        PARITY => parity(
            &mut out,
            get("audits"),
            get("citations"),
            params.domain.as_deref(),
        ),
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

/// Daily share of voice per provider, with the arithmetic of [`share_of_voice`].
fn sov_trend(out: &mut Shaped, params: &Validated, daily: &[Value], runs: &[Value]) {
    // provider -> day -> (brand mention runs, all mention runs)
    let mut current: BTreeMap<&str, BTreeMap<&str, (i64, i64)>> = BTreeMap::new();
    let mut previous = (0, 0);
    for row in daily {
        let counts = (int(row, "brand_runs"), int(row, "total_runs"));
        if text(row, "period") == "current" {
            current
                .entry(text(row, "provider"))
                .or_default()
                .insert(text(row, "day"), counts);
        } else {
            previous = (previous.0 + counts.0, previous.1 + counts.1);
        }
    }
    out.empty = current.is_empty();

    let add = |a: (i64, i64), b: (i64, i64)| (a.0 + b.0, a.1 + b.1);
    let start = params.from().date_naive();
    for (provider, days) in &current {
        // Series share one day axis; a day without a measurement is a gap.
        let points = (0..params.window_days)
            .map(|offset| {
                let day = (start + Duration::days(offset)).to_string();
                let sov = days.get(day.as_str()).and_then(|c| percent(c.0, c.1));
                json!({"x": day, "date": day, "y": sov})
            })
            .collect();
        out.series.push(Series {
            id: (*provider).to_string(),
            label: (*provider).to_string(),
            points,
        });
    }

    out.table.columns = columns(&[
        "provider",
        "successful_runs",
        "brand_mention_runs",
        "total_mention_runs",
        "share_of_voice",
    ]);
    for row in runs {
        let provider = text(row, "provider");
        let (brand, total) = current
            .get(provider)
            .map(|days| days.values().copied().fold((0, 0), add))
            .unwrap_or_default();
        let sov = percent(brand, total);
        out.table.rows.push(vec![
            json!(provider),
            json!(int(row, "runs")),
            json!(brand),
            json!(total),
            json!(sov),
        ]);
        if out.breakdown.len() < BREAKDOWN_LIMIT {
            out.breakdown
                .push(json!({"provider": provider, "share_of_voice": sov}));
        }
    }

    let (brand, total) = current
        .values()
        .flat_map(|days| days.values().copied())
        .fold((0, 0), add);
    let overall = percent(brand, total);
    out.kpis = vec![kpi(
        "share_of_voice",
        "Share of voice",
        overall,
        "percent",
        delta(overall, percent(previous.0, previous.1)),
    )];
}

/// Whether the organization owns a domain the parity recipe lists: one of its
/// audit targets or project site URLs, read with the same host parsing as the
/// recipe, at any time. Other recipes keep the shared ownership check.
pub(crate) fn parity_owns_domain(domain: &str, targets: &[Value], site_urls: &[Value]) -> bool {
    let listed = |host: Option<String>| host.is_some_and(|host| audited_domain(&host) == domain);
    targets
        .iter()
        .any(|row| listed(web_host(text(row, "target"))))
        || site_urls
            .iter()
            .any(|row| listed(stored_host(text(row, "site_url"))))
}

/// The hosts whose citations the recipe counts: the apex and the www host of
/// each audited domain in `audits` (rows of the audits query), as the URL
/// parser serializes them (lowercase ASCII, punycode). With `domain`, only
/// that domain's hosts.
pub(crate) fn parity_audited_hosts(audits: &[Value], domain: Option<&str>) -> Vec<String> {
    let mut hosts = BTreeSet::new();
    for row in audits {
        let Some(target) = web_host(text(row, "target")) else {
            continue;
        };
        let key = audited_domain(&target);
        if domain.is_some_and(|wanted| wanted != key) {
            continue;
        }
        hosts.insert(format!("www.{key}"));
        hosts.insert(key.to_string());
    }
    hosts.into_iter().collect()
}

/// The host keys the citations query must keep, given the audited `hosts`.
///
/// SQL builds one host key per citation without knowing what a host is: it
/// folds only the ASCII letters A-Z and cuts the text of an http(s) URL down
/// to its host part. A key made only of `a-z`, `0-9`, `.` and `-`, with no
/// trailing dot and no numeric last label, is already the host the URL parser
/// would return (or the parser rejects it), so SQL compares it with `hosts`
/// directly. Every other key (`undecided`, the rows of the cited-hosts query)
/// is read here with the URL parser, and kept when its host is in `hosts`.
/// So no database locale or collation takes part in deciding what a host is.
pub(crate) fn parity_cited_host_keys(hosts: &[String], undecided: &[Value]) -> Vec<String> {
    let mut keys: BTreeSet<String> = hosts.iter().cloned().collect();
    for row in undecided {
        let key = text(row, "host_key");
        if stored_host(key).is_some_and(|host| hosts.contains(&host)) {
            keys.insert(key.to_string());
        }
    }
    keys.into_iter().collect()
}

/// Stored apex / www evidence of one audited domain.
#[derive(Default)]
struct HostEvidence {
    targets: BTreeSet<String>,
    finals: BTreeSet<String>,
    redirected: bool,
    declared: i64,
    missing: i64,
    apex: (i64, BTreeSet<String>),
    www: (i64, BTreeSet<String>),
}

impl HostEvidence {
    /// The first status that applies, as the recipe description defines them.
    fn status(&self, domain: &str) -> &'static str {
        if self.redirected {
            return "redirected";
        }
        // Without a redirect every final host is the apex or the www host.
        let apex = self.apex.0 > 0 || self.finals.contains(domain);
        let www = self.www.0 > 0 || self.finals.iter().any(|h| h != domain);
        if apex && www {
            "split_variants"
        } else if self.finals.is_empty() || self.apex.0 + self.www.0 == 0 {
            "insufficient_evidence"
        } else {
            "consistent"
        }
    }

    /// Canonical declaration across audited pages; `None` without a finding.
    fn canonical(&self) -> Option<&'static str> {
        match (self.declared > 0, self.missing > 0) {
            (true, false) => Some("declared"),
            (false, true) => Some("missing"),
            (true, true) => Some("partial"),
            (false, false) => None,
        }
    }
}

/// A comma-separated cell; null when there is no evidence.
fn list(items: &BTreeSet<String>) -> Value {
    if items.is_empty() {
        Value::Null
    } else {
        json!(items.iter().cloned().collect::<Vec<_>>().join(", "))
    }
}

/// Host of a stored URL, or of a bare host, as the URL standard serializes it:
/// lowercase ASCII, with an internationalized host in punycode. The scheme,
/// userinfo, port, path, query and fragment are not part of the host. `None`
/// when no host can be read.
fn stored_host(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let parsed = if lower.starts_with("http://") || lower.starts_with("https://") {
        url::Url::parse(value).ok()
    } else if value.contains("://") {
        None
    } else {
        url::Url::parse(&format!("http://{value}")).ok()
    }?;
    let host = parsed.host_str()?;
    let host = host.strip_suffix('.').unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Host of an audit target. Only an `http://` or `https://` target is a web
/// audit; any other target is a local file (a path or a `file://` URL) and
/// has no host. The audits query applies the same rule.
fn web_host(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        stored_host(value)
    } else {
        None
    }
}

/// The audited domain of a host: the host without one leading `www.`.
fn audited_domain(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

fn parity(out: &mut Shaped, audits: &[Value], citations: &[Value], domain: Option<&str>) {
    let mut domains: BTreeMap<String, HostEvidence> = BTreeMap::new();
    // The query returns the latest audit of each target host key, newest
    // first. Equal keys always mean one host; one host can have several keys
    // (for example Unicode and punycode spellings). So the latest audit is
    // chosen again here, after the host is read with the URL parser.
    let mut latest: BTreeMap<String, (String, String)> = BTreeMap::new();
    for row in audits {
        let Some(target) = web_host(text(row, "target")) else {
            continue;
        };
        let stamp = (
            text(row, "created_at").to_string(),
            text(row, "audit_id").to_string(),
        );
        let slot = latest.entry(target).or_insert_with(|| stamp.clone());
        if stamp > *slot {
            *slot = stamp;
        }
    }
    for row in audits {
        let Some(target) = web_host(text(row, "target")) else {
            continue;
        };
        let stamp = (
            text(row, "created_at").to_string(),
            text(row, "audit_id").to_string(),
        );
        if latest.get(&target) != Some(&stamp) {
            continue;
        }
        let key = audited_domain(&target).to_string();
        if domain.is_some_and(|wanted| wanted != key) {
            continue;
        }
        let evidence = domains.entry(key).or_default();
        evidence.targets.insert(target.clone());
        // The query cuts each final http(s) page URL down to its host key;
        // the URL parser reads the host from it.
        if let Some(host) = stored_host(text(row, "page_host_key")) {
            evidence.redirected |= host != target;
            evidence.finals.insert(host);
        }
        match text(row, "canonical") {
            "declared" => evidence.declared += int(row, "pages"),
            "missing" => evidence.missing += int(row, "pages"),
            _ => {}
        }
    }
    for row in citations {
        // The query keeps only the host keys of the audited hosts. The key is
        // taken from an http(s) cited URL, which takes precedence over the
        // stored domain; the URL parser reads the host from it.
        let Some(host) = stored_host(text(row, "host_key")) else {
            continue;
        };
        let key = audited_domain(&host);
        let Some(evidence) = domains.get_mut(key) else {
            continue;
        };
        let variant = if host == key {
            &mut evidence.apex
        } else if host.strip_prefix("www.") == Some(key) {
            &mut evidence.www
        } else {
            continue;
        };
        variant.0 += int(row, "citations");
        variant.1.insert(text(row, "provider").to_string());
    }
    out.empty = domains.is_empty();

    out.table.columns = columns(&[
        "domain",
        "parity_status",
        "target_hosts",
        "final_page_hosts",
        "canonical_status",
        "canonical_declared_pages",
        "canonical_missing_pages",
        "apex_citations",
        "apex_providers",
        "www_citations",
        "www_providers",
    ]);
    let (mut apex, mut www) = (Vec::new(), Vec::new());
    let (mut apex_total, mut www_total, mut split) = (0, 0, 0);
    for (domain, e) in &domains {
        let status = e.status(domain);
        split += i64::from(status == "split_variants");
        apex_total += e.apex.0;
        www_total += e.www.0;
        apex.push(json!({"x": domain, "y": e.apex.0}));
        www.push(json!({"x": domain, "y": e.www.0}));
        out.table.rows.push(vec![
            json!(domain),
            json!(status),
            list(&e.targets),
            list(&e.finals),
            json!(e.canonical()),
            json!(e.declared),
            json!(e.missing),
            json!(e.apex.0),
            list(&e.apex.1),
            json!(e.www.0),
            list(&e.www.1),
        ]);
        if out.breakdown.len() < BREAKDOWN_LIMIT {
            out.breakdown
                .push(json!({"domain": domain, "parity_status": status,
                "apex_citations": e.apex.0, "www_citations": e.www.0}));
        }
    }
    for (id, label, points) in [("apex", "Apex host", apex), ("www", "www host", www)] {
        out.series.push(Series {
            id: id.into(),
            label: label.into(),
            points,
        });
    }
    out.kpis = [
        (
            "apex_citation_count",
            "Apex citations",
            apex_total,
            "citations",
        ),
        (
            "www_citation_count",
            "www citations",
            www_total,
            "citations",
        ),
        (
            "apex_www_split_domain_count",
            "Split domains",
            split,
            "domains",
        ),
    ]
    .into_iter()
    .map(|(id, label, value, unit)| kpi(id, label, Some(value as f64), unit, None))
    .collect();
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
