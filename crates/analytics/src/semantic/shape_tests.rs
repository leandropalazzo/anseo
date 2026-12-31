//! Offline checks of the result math, fed with the rows the SQL templates
//! return for the fixture in `tests/semantic_recipes.rs`.

use chrono::NaiveDate;
use serde_json::{json, Value};

use super::{
    parity_audited_hosts, parity_cited_host_keys, parity_owns_domain, pearson, shape, Rows, Shaped,
};
use crate::semantic::catalog::{catalog, Recipe};
use crate::semantic::params::validate;
use crate::semantic::widget::{
    Freshness, Lineage, Provenance, Status, WidgetSpec, WIDGET_SPEC_VERSION,
};
use crate::semantic::WIDGET_SPEC_SCHEMA;

fn recipe(id: &str) -> &'static Recipe {
    catalog().unwrap().recipe(id).unwrap()
}

fn shaped(id: &str, parameters: Value, rows: Vec<(&str, Vec<Value>)>) -> Shaped {
    let today = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
    let validated = validate(catalog().unwrap(), recipe(id), &parameters, today).unwrap();
    let rows: Rows = rows.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    shape(recipe(id), &validated, "Acme", &rows)
}

fn kpi(out: &Shaped, metric: &str) -> (Option<f64>, Option<f64>) {
    let k = out.kpis.iter().find(|k| k.metric_id == metric).unwrap();
    (k.value, k.delta)
}

/// Every recipe's shaped output is a valid `WidgetSpec`.
fn assert_schema(id: &str, out: Shaped) {
    let r = recipe(id);
    let widget = WidgetSpec {
        widget_spec_version: WIDGET_SPEC_VERSION,
        recipe_id: id.into(),
        recipe_version: r.version,
        catalog_version: catalog().unwrap().version.clone(),
        title: r.title.clone(),
        chart_type: r.chart_type.clone(),
        axes: out.axes,
        series: out.series,
        kpi_summary: out.kpis,
        table: out.table,
        lineage: Lineage {
            metrics: r.metrics.clone(),
            sources: r.sources.clone(),
            definitions: vec![],
        },
        freshness: Freshness {
            as_of: None,
            rule: r.freshness.rule.clone(),
        },
        parameters: json!({}),
        provenance: Provenance {
            sql_hashes: vec!["0".repeat(64)],
            row_count: 1,
            truncated: false,
            executed_at: "2026-06-30T12:00:00.000Z".into(),
        },
        status: Status::Ok,
        message: None,
    };
    let schema: Value = serde_json::from_str(WIDGET_SPEC_SCHEMA).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let value = serde_json::to_value(&widget).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{id}: {errors:?}");
}

#[test]
fn citation_drop_compares_equal_periods() {
    let out = shaped(
        "citation_drop_diagnostics",
        json!({"window_days": 7}),
        vec![
            (
                "daily",
                vec![
                    json!({"period": "current", "day_offset": 1, "runs": 1, "citations": 3}),
                    json!({"period": "current", "day_offset": 2, "runs": 1, "citations": 1}),
                    json!({"period": "current", "day_offset": 3, "runs": 1, "citations": 1}),
                    json!({"period": "previous", "day_offset": 1, "runs": 1, "citations": 5}),
                    json!({"period": "previous", "day_offset": 2, "runs": 1, "citations": 1}),
                ],
            ),
            (
                "presence",
                vec![
                    json!({"period": "current", "runs": 3, "brand_runs": 2}),
                    json!({"period": "previous", "runs": 2, "brand_runs": 2}),
                ],
            ),
        ],
    );
    assert_eq!(kpi(&out, "citation_count"), (Some(5.0), Some(-1.0)));
    assert_eq!(kpi(&out, "successful_run_count"), (Some(3.0), Some(1.0)));
    assert_eq!(
        kpi(&out, "brand_mention_presence_rate"),
        (Some(66.6667), Some(-33.3333))
    );
    assert_schema("citation_drop_diagnostics", out);
}

#[test]
fn share_of_voice_puts_the_brand_first() {
    let row = |period: &str, provider: &str, entity: &str, n: i64| {
        json!({"period": period, "provider": provider, "entity": entity,
               "is_brand": entity == "Acme", "mention_runs": n})
    };
    let out = shaped(
        "provider_sov_comparison",
        json!({"window_days": 7}),
        vec![(
            "sov",
            vec![
                row("current", "anthropic", "Acme", 1),
                row("current", "openai", "Acme", 1),
                row("current", "openai", "Globex", 2),
                row("previous", "anthropic", "Acme", 1),
                row("previous", "openai", "Acme", 1),
                row("previous", "openai", "Globex", 1),
            ],
        )],
    );
    assert_eq!(kpi(&out, "share_of_voice"), (Some(50.0), Some(-16.6667)));
    assert_eq!(out.series[0].id, "brand");
    assert_eq!(
        out.series[0].points,
        vec![
            json!({"x": "anthropic", "y": 100.0}),
            json!({"x": "openai", "y": 33.3333})
        ]
    );
    assert_schema("provider_sov_comparison", out);
}

#[test]
fn readiness_correlation() {
    let row = |domain: &str, score: i64, citing: i64| json!({"domain": domain, "readiness_score": score, "total_runs": 5, "citing_runs": citing});
    let out = shaped(
        "readiness_vs_citation_correlation",
        json!({}),
        vec![(
            "readiness",
            vec![
                row("acme.com", 80, 3),
                row("review.example", 60, 3),
                row("unused.example", 20, 0),
            ],
        )],
    );
    assert_eq!(kpi(&out, "readiness_citation_correlation").0, Some(0.9449));
    assert_eq!(kpi(&out, "readiness_score").0, Some(53.3333));
    assert_eq!(kpi(&out, "domain_citation_rate").0, Some(40.0));
    assert_eq!(pearson(&[(1.0, 2.0), (1.0, 3.0)]), None);
    assert_schema("readiness_vs_citation_correlation", out);
}

#[test]
fn credit_burn_and_forecast_use_quarter_credits() {
    let row = |day: &str, qcr: i64| json!({"day": day, "engine_tier": "standard", "net_qcr": qcr});
    let out = shaped(
        "credit_burn_and_margin_forecast",
        json!({"window_days": 7}),
        vec![
            ("ledger", vec![row("2026-06-25", 40), row("2026-06-26", 16)]),
            (
                "balance",
                vec![
                    json!({"monthly_remaining_qcr": 400, "topup_remaining_qcr": 40,
                           "reset_date": "2026-07-10"}),
                ],
            ),
        ],
    );
    assert_eq!(kpi(&out, "run_credits_consumed").0, Some(14.0));
    assert_eq!(kpi(&out, "run_credit_burn_rate").0, Some(2.0));
    assert_eq!(kpi(&out, "run_credits_remaining").0, Some(110.0));
    assert_eq!(kpi(&out, "run_credit_days_to_exhaustion").0, Some(55.0));
    assert_eq!(kpi(&out, "run_credit_margin_at_reset").0, Some(90.0));
    assert_schema("credit_burn_and_margin_forecast", out);
}

#[test]
fn claim_gaps_count_but_never_offer_claim_text() {
    let row = |text: &str, support: &str| json!({"claim_text": text, "provider": "openai", "support": support, "fact_key": null});
    let out = shaped(
        "claim_fact_check_gaps",
        json!({}),
        vec![(
            "claims",
            vec![
                row("supported claim", "supported"),
                row("contradicted one", "contradicted"),
                row("contradicted two", "contradicted"),
                row("unsupported claim", "unsupported"),
            ],
        )],
    );
    assert_eq!(kpi(&out, "brand_claim_count").0, Some(4.0));
    assert_eq!(kpi(&out, "claim_gap_count").0, Some(3.0));
    assert_eq!(kpi(&out, "claim_gap_rate").0, Some(75.0));
    assert!(!Value::from(out.breakdown.clone())
        .to_string()
        .contains("contradicted one"));
    assert_schema("claim_fact_check_gaps", out);
}

#[test]
fn domain_gaps_pivot_by_competitor() {
    let out = shaped(
        "citation_source_domain_gaps",
        json!({}),
        vec![
            ("coverage", vec![json!({"competitor_runs": 3})]),
            (
                "gaps",
                vec![json!({"domain": "globex.com", "competitor": "Globex", "citations": 2})],
            ),
        ],
    );
    assert_eq!(kpi(&out, "competitor_only_domain_count").0, Some(1.0));
    assert_eq!(kpi(&out, "competitor_domain_citations").0, Some(2.0));
    assert_eq!(
        out.table.rows,
        vec![vec![json!("globex.com"), json!(2), json!(2)]]
    );
    assert_schema("citation_source_domain_gaps", out);
}

#[test]
fn no_rows_means_empty_for_every_recipe() {
    for r in &catalog().unwrap().recipes {
        let parameters = if r.recipe_id == "citation_drop_diagnostics" {
            json!({"window_days": 7})
        } else {
            json!({})
        };
        assert!(
            shaped(&r.recipe_id, parameters, vec![]).empty,
            "{}",
            r.recipe_id
        );
    }
}

/// The citations are limited to the apex and www host of each audited domain,
/// as the URL parser serializes them.
#[test]
fn parity_audited_hosts_are_the_parsed_apex_and_www_hosts() {
    let audits = vec![
        json!({"target": "https://WWW.Acme.example:8443/pricing?x=1"}),
        json!({"target": "https://MÜNCHEN.example."}),
        json!({"target": "/tmp/page.html"}),
        json!({"target": "page.html"}),
        json!({"target": "file:///tmp/page.html"}),
        json!({"target": "ftp://files.example/"}),
    ];
    assert_eq!(
        parity_audited_hosts(&audits, None),
        [
            "acme.example",
            "www.acme.example",
            "www.xn--mnchen-3ya.example",
            "xn--mnchen-3ya.example",
        ]
    );
    assert_eq!(
        parity_audited_hosts(&audits, Some("acme.example")),
        ["acme.example", "www.acme.example"]
    );
    assert!(parity_audited_hosts(&audits, Some("other.example")).is_empty());
}

/// Every cited host key SQL cannot decide is read with the URL parser. A key
/// is kept when its host is audited, whatever its spelling.
#[test]
fn parity_cited_host_keys_are_chosen_by_the_url_parser() {
    let hosts = vec![
        "www.xn--mnchen-3ya.example".to_string(),
        "xn--mnchen-3ya.example".to_string(),
        "acme.example".to_string(),
        "www.acme.example".to_string(),
    ];
    let undecided: Vec<Value> = [
        // Unicode, any letter case, with or without a trailing dot.
        "münchen.example",
        "mÜnchen.example.",
        "www.mu\u{308}nchen.example",
        // Full-width letters and an ideographic full stop map to ASCII.
        "ａｃｍｅ.example",
        "www.acme。example",
        "acme.example.",
        "%61cme.example",
        // A cited URL that SQL does not cut (it holds a tab).
        "https://ac\tme.example/pricing",
        // Not audited, or not a host.
        "bücher.example",
        "192.168.0.1",
        "acme.example:port",
        "ftp://acme.example/",
        "",
    ]
    .into_iter()
    .map(|key| json!({ "host_key": key }))
    .collect();
    assert_eq!(
        parity_cited_host_keys(&hosts, &undecided),
        [
            "%61cme.example",
            "acme.example",
            "acme.example.",
            "https://ac\tme.example/pricing",
            "mÜnchen.example.",
            "münchen.example",
            "www.acme.example",
            "www.acme。example",
            "www.mu\u{308}nchen.example",
            "www.xn--mnchen-3ya.example",
            "xn--mnchen-3ya.example",
            "ａｃｍｅ.example",
        ]
    );
}

/// The SQL rule for a key it may compare without the parser, as the three
/// parity templates write it.
fn sql_decides(key: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-';
    let last = key.rsplit('.').next().unwrap_or_default();
    let numeric = !last.is_empty() && last.chars().all(|c| c.is_ascii_digit());
    let hex = last.strip_prefix("0x").is_some_and(|rest| {
        rest.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    });
    !key.is_empty() && key.chars().all(plain) && !key.ends_with('.') && !numeric && !hex
}

/// SQL compares a key with the audited hosts without the parser only when the
/// parser could not read another host from it: the parser returns the key
/// itself or rejects it. Otherwise SQL would drop or keep a row wrongly.
#[test]
fn a_key_sql_decides_is_its_own_host_or_no_host() {
    for key in [
        "acme.example",
        "www.acme.example",
        "xn--mnchen-3ya.example",
        "www.xn--bcher-kva.example",
        "xn--80ak6aa92e.com",
        "xn--a.example",
        "xn--.example",
        "xn---.example",
        "xn--acme-.example",
        "a--b.example",
        "-acme.example",
        "acme-.example",
        "acme..example",
        ".acme.example",
        "localhost",
        "a",
        "1a.2b",
        "0x.example",
        "acme.0xg",
        "acme.1e3x",
        "a.b.c.d.e.f.example",
        "123.example",
        "---",
        "-",
        "..a",
    ] {
        assert!(sql_decides(key), "{key} is a key SQL decides");
        let host = super::stored_host(key);
        assert!(
            host.is_none() || host.as_deref() == Some(key),
            "{key} parses to {host:?}"
        );
    }
    // Keys that could be another host are left to the parser.
    for key in [
        "acme.example.",
        "ACME.example",
        "münchen.example",
        "192.168.0.1",
        "1.2.3.0x10",
        "2130706433",
        "0x7f.1",
        "a.b.0x",
        "%61cme.example",
        "acme.example:8443",
        "[::1]",
        "ac me.example",
        "https://ac\tme.example/",
        "",
    ] {
        assert!(!sql_decides(key), "{key} must go to the parser");
    }
}

/// A local file audit gives no domain, so nobody owns one through it.
#[test]
fn a_local_file_audit_target_is_not_an_owned_domain() {
    let targets = vec![
        json!({"target": "/tmp/page.html"}),
        json!({"target": "page.html"}),
        json!({"target": "https://real.example/a"}),
    ];
    assert!(parity_owns_domain("real.example", &targets, &[]));
    for domain in ["tmp", "page.html"] {
        assert!(!parity_owns_domain(domain, &targets, &[]), "{domain}");
    }
    // A project site URL may be stored without a scheme.
    let sites = vec![json!({"site_url": "www.site.example"})];
    assert!(parity_owns_domain("site.example", &[], &sites));
}
