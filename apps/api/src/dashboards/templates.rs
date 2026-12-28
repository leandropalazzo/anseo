//! The four starter templates. Code-defined and versioned: instantiating one
//! copies it into org-owned rows, so edits never reach the definition.
//!
//! No Story 69.1 recipe provides a share-of-voice time series or apex/www
//! parity evidence. Those two widgets keep their specified bindings and render
//! `source_unavailable` until the recipes are registered.

pub struct TemplateWidget {
    pub recipe_id: &'static str,
    pub widget_type: &'static str,
    pub title: &'static str,
    pub window_days: i64,
    /// `x`, `y`, `w`, `h` on the 12-column grid.
    pub position: (i32, i32, i32, i32),
}

pub struct Template {
    pub template_id: &'static str,
    pub version: u32,
    pub name: &'static str,
    pub description: &'static str,
    pub widgets: &'static [TemplateWidget],
}

const SOV: &str = "provider_sov_comparison";
const CITATIONS: &str = "citation_drop_diagnostics";
const READINESS: &str = "readiness_vs_citation_correlation";
const DOMAIN_GAPS: &str = "citation_source_domain_gaps";
const CLAIMS: &str = "claim_fact_check_gaps";
// Specified by Story 69.2 but not registered in the Story 69.1 catalog.
const SOV_TREND: &str = "provider_sov_trend";
const PARITY: &str = "apex_www_parity_evidence";

/// The version stored for a template widget whose recipe is not registered.
pub const UNREGISTERED_RECIPE_VERSION: u32 = 1;

const fn widget(
    recipe_id: &'static str,
    widget_type: &'static str,
    title: &'static str,
    window_days: i64,
    position: (i32, i32, i32, i32),
) -> TemplateWidget {
    TemplateWidget {
        recipe_id,
        widget_type,
        title,
        window_days,
        position,
    }
}

pub const TEMPLATES: &[Template] = &[
    Template {
        template_id: "executive_overview",
        version: 1,
        name: "Executive Overview",
        description: "Share of voice, citations and readiness at a glance.",
        widgets: &[
            widget(SOV, "kpi", "Share of Voice", 30, (0, 0, 4, 2)),
            widget(CITATIONS, "kpi", "Citations", 30, (4, 0, 4, 2)),
            widget(READINESS, "kpi", "Readiness Score", 90, (8, 0, 4, 2)),
            widget(CITATIONS, "time_series", "Citation Trend", 30, (0, 2, 8, 4)),
            widget(SOV, "provider_bar", "Provider Comparison", 30, (8, 2, 4, 4)),
        ],
    },
    Template {
        template_id: "multi_llm_sov",
        version: 1,
        name: "Multi-LLM Share of Voice",
        description: "How AI providers differ in citing you and your competitors.",
        widgets: &[
            widget(
                SOV,
                "provider_bar",
                "Share of Voice by Provider",
                30,
                (0, 0, 12, 4),
            ),
            widget(
                SOV_TREND,
                "time_series",
                "SoV Trend by Provider",
                30,
                (0, 4, 12, 4),
            ),
            widget(
                DOMAIN_GAPS,
                "citation_matrix",
                "Citation Matrix by Competitor",
                30,
                (0, 8, 12, 5),
            ),
        ],
    },
    Template {
        template_id: "technical_readiness_apex_parity",
        version: 1,
        name: "Technical Readiness & Apex Parity",
        description: "Readiness audit scores against the citation rate of each audited domain.",
        widgets: &[
            widget(READINESS, "kpi", "Readiness KPIs", 90, (0, 0, 12, 2)),
            widget(
                READINESS,
                "readiness_scatter",
                "Readiness vs Citation Rate",
                90,
                (0, 2, 12, 5),
            ),
            widget(
                PARITY,
                "citation_matrix",
                "Apex / www Parity Evidence",
                90,
                (0, 7, 12, 5),
            ),
        ],
    },
    Template {
        template_id: "agency_client_report",
        version: 1,
        name: "Agency Client Report",
        description: "A client-ready summary of visibility, source gaps and claim accuracy.",
        widgets: &[
            widget(SOV, "kpi", "Client Summary", 30, (0, 0, 12, 2)),
            widget(
                SOV,
                "provider_bar",
                "Share of Voice by Provider",
                30,
                (0, 2, 12, 4),
            ),
            widget(
                DOMAIN_GAPS,
                "citation_matrix",
                "Citation Source Gaps",
                30,
                (0, 6, 12, 5),
            ),
            widget(
                CLAIMS,
                "claim_gap_list",
                "Claim Fact-Check Gaps",
                30,
                (0, 11, 12, 5),
            ),
        ],
    },
];

pub fn template(template_id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.template_id == template_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboards::binding::{check_params, valid_position, WIDGET_TYPES};
    use anseo_analytics::semantic::catalog;

    #[test]
    fn four_templates_with_governed_non_overlapping_widgets() {
        let c = catalog().unwrap();
        assert_eq!(TEMPLATES.len(), 4);
        let mut unregistered = Vec::new();
        for t in TEMPLATES {
            let mut cells = std::collections::BTreeSet::new();
            for w in t.widgets {
                if let Some(recipe) = c.recipe(w.recipe_id) {
                    let params = serde_json::json!({"window_days": w.window_days});
                    check_params(c, recipe, &params).expect("valid defaults");
                } else {
                    unregistered.push((t.template_id, w.recipe_id));
                }
                assert!(WIDGET_TYPES.contains(&w.widget_type));
                let (x, y, width, height) = w.position;
                assert!(valid_position(x, y, width, height));
                for cell in (x..x + width).flat_map(|cx| (y..y + height).map(move |cy| (cx, cy))) {
                    assert!(cells.insert(cell), "{}: overlap at {cell:?}", t.template_id);
                }
            }
        }
        // Any other unregistered binding is a mistake.
        assert_eq!(
            unregistered,
            [
                ("multi_llm_sov", SOV_TREND),
                ("technical_readiness_apex_parity", PARITY),
            ]
        );
    }
}
