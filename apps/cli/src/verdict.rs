//! First-benchmark verdict (Story 37.13).
//!
//! Pure derivation: [`Verdict::derive`] folds the records of one prompt run
//! against the brand and competitors of `anseo.yaml`. No I/O, no clock, no
//! provider call, so every rule below is unit-tested with canned records.
//!
//! # Definitions
//!
//! A **cell** is one record the orchestrator produced: one
//! (prompt × provider × model) call. `cells.total` counts all of them,
//! `cells.succeeded` those with status `ok`, `cells.failed` the rest. A failed
//! cell is a missing measurement, never evidence of invisibility: it is
//! excluded from every percentage below.
//!
//! An entity (the brand or a competitor) is **visible** in a succeeded cell
//! when the answer text mentions its `name` or one of its `variants`. Matching
//! is [`anseo_extractors::extract_mentions`], the same case-insensitive
//! substring match the persisted mention pipeline and the dashboard use, so
//! this number and the dashboard's cannot disagree on what a mention is.
//!
//! 1. **brand** — `brand.name` from `anseo.yaml`.
//! 2. **visibility** — succeeded cells in which the brand is visible, as a
//!    percentage of succeeded cells (0–100, one decimal). `None` when no cell
//!    succeeded: there is no measurement, which is not the same as 0 %.
//! 3. **win / loss** ([`Outcome`]) — the brand's visible-cell count `b`
//!    against the highest visible-cell count `r` of any competitor in
//!    `Config::competitors`:
//!    - `Win` when `b > 0` and `b > r` (strictly ahead of every competitor);
//!    - `Tie` when `b > 0` and `b == r`;
//!    - `Loss` when `b < r`, or when `b == 0` (a brand that appears in no
//!      answer cannot win or tie, even if no competitor appears either);
//!    - `NoCompetitors` when `anseo.yaml` lists no competitor: there is
//!      nothing to compare against, so the result is neither a win nor a loss;
//!    - `None` when no cell succeeded.
//! 4. **blind spot** — the prompt where the brand is weakest: among prompts
//!    with at least one succeeded cell and a brand visibility below 100 %, the
//!    one with the lowest visibility. Ties go to the prompt with more
//!    succeeded cells (more evidence), then to the one declared first in
//!    `anseo.yaml`. `None` when the brand is visible in every succeeded cell,
//!    or when no cell succeeded. It also lists the providers whose answers to
//!    that prompt left the brand out.
//! 5. **top rival** — the competitor visible in the most succeeded cells, if
//!    that count is above zero. Ties go to the competitor listed first in
//!    `Config::competitors`. `None` when there is no competitor, when none was
//!    mentioned, or when no cell succeeded.
//!
//! With zero records (no prompt or no provider) there is nothing to derive:
//! the caller refuses to run before reaching this module, and `derive` on an
//! empty slice returns an all-`None` verdict with zero counts.

use anseo_core::Config;
use anseo_extractors::extract_mentions;
use anseo_providers::{PromptRunRecord, PromptRunSource, PromptRunStatus};

/// How many cells ran and what came back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellCounts {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    /// Succeeded cells in which the brand is visible.
    pub visible: usize,
}

/// Win/loss of the brand against `Config::competitors` (module docs, rule 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Win,
    Tie,
    Loss,
    NoCompetitors,
}

impl Outcome {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Win => "win",
            Self::Tie => "tie",
            Self::Loss => "loss",
            Self::NoCompetitors => "no_competitors",
        }
    }
}

/// The prompt where the brand is weakest (module docs, rule 4).
#[derive(Debug, Clone, PartialEq)]
pub struct BlindSpot {
    pub prompt: String,
    pub visibility: f64,
    pub visible_cells: usize,
    pub succeeded_cells: usize,
    /// Providers that answered this prompt without mentioning the brand, in
    /// record order, each once.
    pub providers: Vec<String>,
}

/// The most visible competitor (module docs, rule 5).
#[derive(Debug, Clone, PartialEq)]
pub struct Rival {
    pub name: String,
    pub visibility: f64,
    pub visible_cells: usize,
}

/// One cell that did not produce an answer. Carries the error *kind* only:
/// provider error messages can echo upstream response bodies, and some
/// providers echo part of the API key in an authentication error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedCell {
    pub prompt: String,
    pub provider: String,
    pub model: String,
    pub error_kind: Option<&'static str>,
}

/// Whether the cells were answered by real providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    Live,
    Mock,
    Mixed,
}

impl Provenance {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Mock => "mock",
            Self::Mixed => "mixed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub brand: String,
    pub cells: CellCounts,
    pub visibility: Option<f64>,
    pub outcome: Option<Outcome>,
    pub blind_spot: Option<BlindSpot>,
    pub top_rival: Option<Rival>,
    pub failures: Vec<FailedCell>,
    /// `None` when there is no record at all.
    pub provenance: Option<Provenance>,
}

/// `part / whole` as a percentage with one decimal. `whole` must be non-zero.
fn percent(part: usize, whole: usize) -> f64 {
    (part as f64 * 1000.0 / whole as f64).round() / 10.0
}

/// `50%`, `33.3%`: no trailing `.0`.
fn percent_label(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}%")
    } else {
        format!("{value:.1}%")
    }
}

fn plural(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("{n} {singular}")
    } else {
        format!("{n} {plural}")
    }
}

#[derive(Default)]
struct PromptTally {
    succeeded: usize,
    visible: usize,
    missing_providers: Vec<String>,
}

impl Verdict {
    pub fn derive(config: &Config, records: &[PromptRunRecord]) -> Verdict {
        let mut cells = CellCounts {
            total: records.len(),
            ..CellCounts::default()
        };
        let mut failures = Vec::new();
        // One tally per declared prompt, in declaration order (tie-breaking).
        let mut prompts: Vec<(String, PromptTally)> = config
            .prompts
            .iter()
            .map(|p| (p.name.clone(), PromptTally::default()))
            .collect();
        // One counter per competitor, in `Config::competitors` order.
        let mut rival_cells = vec![0usize; config.competitors.len()];

        for record in records {
            if record.status != PromptRunStatus::Ok {
                cells.failed += 1;
                failures.push(FailedCell {
                    prompt: record.prompt_name.clone(),
                    provider: record.provider.as_wire_str().into_owned(),
                    model: record.provider_model_version.clone(),
                    error_kind: record.error_kind.map(|k| k.as_wire_str()),
                });
                continue;
            }
            cells.succeeded += 1;

            // A succeeded cell without text mentions nobody.
            let text = record.message_text.as_deref().unwrap_or_default();
            let mentions = extract_mentions(text, config);
            let brand_visible = mentions.iter().any(|m| m.is_brand);
            if brand_visible {
                cells.visible += 1;
            }
            for (idx, competitor) in config.competitors.iter().enumerate() {
                if mentions
                    .iter()
                    .any(|m| !m.is_brand && m.entity == competitor.name)
                {
                    rival_cells[idx] += 1;
                }
            }

            if let Some((_, tally)) = prompts
                .iter_mut()
                .find(|(name, _)| *name == record.prompt_name)
            {
                tally.succeeded += 1;
                if brand_visible {
                    tally.visible += 1;
                } else {
                    let provider = record.provider.as_wire_str().into_owned();
                    if !tally.missing_providers.contains(&provider) {
                        tally.missing_providers.push(provider);
                    }
                }
            }
        }

        let provenance = if records.is_empty() {
            None
        } else if records.iter().all(|r| r.source == PromptRunSource::Live) {
            Some(Provenance::Live)
        } else if records.iter().all(|r| r.source == PromptRunSource::Mock) {
            Some(Provenance::Mock)
        } else {
            Some(Provenance::Mixed)
        };

        if cells.succeeded == 0 {
            return Verdict {
                brand: config.brand.name.clone(),
                cells,
                visibility: None,
                outcome: None,
                blind_spot: None,
                top_rival: None,
                failures,
                provenance,
            };
        }

        // Strict `>` keeps the first competitor on a tie.
        let mut top: Option<(usize, usize)> = None;
        for (idx, &count) in rival_cells.iter().enumerate() {
            if count > 0 && top.is_none_or(|(_, best)| count > best) {
                top = Some((idx, count));
            }
        }
        let top_rival = top.map(|(idx, count)| Rival {
            name: config.competitors[idx].name.clone(),
            visibility: percent(count, cells.succeeded),
            visible_cells: count,
        });

        let best_rival_cells = top.map_or(0, |(_, count)| count);
        let outcome = if config.competitors.is_empty() {
            Outcome::NoCompetitors
        } else if cells.visible == 0 || cells.visible < best_rival_cells {
            Outcome::Loss
        } else if cells.visible == best_rival_cells {
            Outcome::Tie
        } else {
            Outcome::Win
        };

        // Lowest visibility, then most succeeded cells, then declaration
        // order: only a strictly better candidate replaces the current one.
        let mut blind: Option<&(String, PromptTally)> = None;
        for entry in &prompts {
            let tally = &entry.1;
            if tally.succeeded == 0 || tally.visible == tally.succeeded {
                continue;
            }
            let better = match blind {
                None => true,
                Some((_, current)) => {
                    // Compare visible/succeeded as cross products: exact, no
                    // floating point.
                    let lhs = tally.visible * current.succeeded;
                    let rhs = current.visible * tally.succeeded;
                    lhs < rhs || (lhs == rhs && tally.succeeded > current.succeeded)
                }
            };
            if better {
                blind = Some(entry);
            }
        }
        let blind_spot = blind.map(|(name, tally)| BlindSpot {
            prompt: name.clone(),
            visibility: percent(tally.visible, tally.succeeded),
            visible_cells: tally.visible,
            succeeded_cells: tally.succeeded,
            providers: tally.missing_providers.clone(),
        });

        Verdict {
            brand: config.brand.name.clone(),
            visibility: Some(percent(cells.visible, cells.succeeded)),
            cells,
            outcome: Some(outcome),
            blind_spot,
            top_rival,
            failures,
            provenance,
        }
    }

    /// True when at least one cell failed and at least one succeeded.
    pub fn is_partial(&self) -> bool {
        self.cells.failed > 0 && self.cells.succeeded > 0
    }

    /// The verdict keys of the `anseo init --json` object. Stable: documented
    /// in `docs/manual/cli.md`.
    pub fn to_json(&self) -> serde_json::Map<String, serde_json::Value> {
        let value = serde_json::json!({
            "status": if self.cells.succeeded > 0 { "ok" } else { "failed" },
            "source": self.provenance.map(Provenance::as_wire_str),
            "brand": self.brand,
            "visibility": self.visibility,
            "win": self.outcome.and_then(|o| match o {
                Outcome::Win => Some(true),
                Outcome::Tie | Outcome::Loss => Some(false),
                Outcome::NoCompetitors => None,
            }),
            "outcome": self.outcome.map(Outcome::as_wire_str),
            "blind_spot": self.blind_spot.as_ref().map(|b| serde_json::json!({
                "prompt": b.prompt,
                "visibility": b.visibility,
                "visible_cells": b.visible_cells,
                "succeeded_cells": b.succeeded_cells,
                "providers": b.providers,
            })),
            "top_rival": self.top_rival.as_ref().map(|r| serde_json::json!({
                "name": r.name,
                "visibility": r.visibility,
                "visible_cells": r.visible_cells,
            })),
            "cells": {
                "total": self.cells.total,
                "succeeded": self.cells.succeeded,
                "failed": self.cells.failed,
                "visible": self.cells.visible,
            },
            "partial": self.is_partial(),
            "failures": self.failures.iter().map(|f| serde_json::json!({
                "prompt": f.prompt,
                "provider": f.provider,
                "model": f.model,
                "error_kind": f.error_kind,
            })).collect::<Vec<_>>(),
        });
        match value {
            serde_json::Value::Object(map) => map,
            _ => unreachable!("json! object literal"),
        }
    }

    /// The human verdict, one line per value, without a trailing newline.
    pub fn render_human(&self) -> String {
        self.render_human_with(None)
    }

    /// [`Self::render_human`] with `caveat` added to the heading, in
    /// parentheses. The caller uses it for what this module cannot know:
    /// that the brand or a prompt is still the scaffold's placeholder, so the
    /// figures below the heading are not a result.
    pub fn render_human_with(&self, caveat: Option<&str>) -> String {
        let brand = &self.brand;
        let mut lines = Vec::new();

        let label = match self.provenance {
            Some(Provenance::Mock) => " (mock providers, not a real result)",
            Some(Provenance::Mixed) => " (some cells answered by mock providers)",
            _ => "",
        };
        let caveat = caveat.map_or_else(String::new, |text| format!(" ({text})"));
        lines.push(format!("First benchmark for {brand}{label}{caveat}"));

        let cells = &self.cells;
        let mut cell_line = format!(
            "  Cells:       {} run, {} succeeded, {} failed",
            cells.total, cells.succeeded, cells.failed
        );

        let Some(visibility) = self.visibility else {
            lines.push("  Visibility:  no result: no cell succeeded".to_string());
            lines.push(cell_line);
            return lines.join("\n");
        };

        lines.push(format!(
            "  Visibility:  {} ({} of {} mention {brand})",
            percent_label(visibility),
            cells.visible,
            plural(cells.succeeded, "answer", "answers"),
        ));

        let rival_share = self
            .top_rival
            .as_ref()
            .map(|r| format!("{} at {}", r.name, percent_label(r.visibility)));
        lines.push(match (self.outcome, rival_share) {
            (Some(Outcome::Win), Some(rival)) => {
                format!("  Result:      Win: ahead of every competitor (closest: {rival})")
            }
            (Some(Outcome::Win), None) => {
                "  Result:      Win: no competitor was mentioned".to_string()
            }
            (Some(Outcome::Tie), Some(rival)) => format!("  Result:      Tie with {rival}"),
            (Some(Outcome::Loss), Some(rival)) => format!("  Result:      Loss: behind {rival}"),
            (Some(Outcome::Loss), None) | (Some(Outcome::Tie), None) => {
                format!("  Result:      Loss: {brand} was not mentioned in any answer")
            }
            (Some(Outcome::NoCompetitors), _) | (None, _) => {
                "  Result:      not rated: no competitors in anseo.yaml to compare against"
                    .to_string()
            }
        });

        lines.push(match &self.blind_spot {
            Some(b) => format!(
                "  Blind spot:  prompt `{}`: {} ({} of {}){}",
                b.prompt,
                percent_label(b.visibility),
                b.visible_cells,
                plural(b.succeeded_cells, "answer", "answers"),
                if b.providers.is_empty() {
                    String::new()
                } else {
                    format!("; missing on {}", b.providers.join(", "))
                },
            ),
            None => format!("  Blind spot:  none: {brand} appears in every answer"),
        });

        lines.push(match &self.top_rival {
            Some(r) => format!(
                "  Top rival:   {}: {} ({} of {})",
                r.name,
                percent_label(r.visibility),
                r.visible_cells,
                plural(cells.succeeded, "answer", "answers"),
            ),
            None if self.outcome == Some(Outcome::NoCompetitors) => {
                "  Top rival:   none: no competitors in anseo.yaml".to_string()
            }
            None => "  Top rival:   none: no competitor was mentioned".to_string(),
        });

        if self.is_partial() {
            cell_line.push_str(&format!(
                " (partial: the figures above cover only the {})",
                plural(cells.succeeded, "cell that answered", "cells that answered"),
            ));
        }
        lines.push(cell_line);
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::{
        ProjectId, PromptId, PromptRunId, ProviderErrorKind, ProviderName, RequestId,
    };
    use chrono::Utc;

    fn config(competitors: &str, prompts: &[&str]) -> Config {
        let prompts: String = prompts
            .iter()
            .map(|p| format!("  - name: {p}\n    text: \"question {p}\"\n"))
            .collect();
        Config::from_yaml_str(&format!(
            "schema_version: '0.1'\nbrand:\n  name: Acme\n  variants: [acme-db]\n\
             competitors:\n{competitors}\nprompts:\n{prompts}providers:\n  - name: openai\n"
        ))
        .unwrap()
    }

    const TWO_RIVALS: &str = "  - name: Beta\n    variants: [beta-db]\n  - name: Gamma";

    fn record(prompt: &str, provider: ProviderName, text: Option<&str>) -> PromptRunRecord {
        PromptRunRecord {
            id: PromptRunId::new(),
            project_id: ProjectId::new(),
            prompt_id: PromptId::new(),
            prompt_name: prompt.to_string(),
            provider,
            provider_model_version: "model-x".into(),
            provider_region: None,
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            raw_response: serde_json::json!({}),
            request_parameters: serde_json::json!({}),
            message_text: text.map(str::to_string),
            status: if text.is_some() {
                PromptRunStatus::Ok
            } else {
                PromptRunStatus::Failed
            },
            error_kind: text
                .is_none()
                .then_some(ProviderErrorKind::ProviderRateLimited),
            error_message: text
                .is_none()
                .then(|| "HTTP 429: sk-should-not-leak".into()),
            request_id: RequestId::new(),
            source: PromptRunSource::Live,
        }
    }

    fn ok(prompt: &str, text: &str) -> PromptRunRecord {
        record(prompt, ProviderName::Openai, Some(text))
    }

    fn failed(prompt: &str) -> PromptRunRecord {
        record(prompt, ProviderName::Openai, None)
    }

    // ── visibility ────────────────────────────────────────────────────────

    #[test]
    fn visibility_is_the_share_of_succeeded_cells_mentioning_the_brand() {
        let cfg = config(TWO_RIVALS, &["p1", "p2"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "Acme is great"),
                ok("p1", "nothing relevant"),
                ok("p2", "nothing relevant"),
                ok("p2", "nothing relevant"),
            ],
        );
        assert_eq!(v.brand, "Acme");
        assert_eq!(v.visibility, Some(25.0));
        assert_eq!(
            v.cells,
            CellCounts {
                total: 4,
                succeeded: 4,
                failed: 0,
                visible: 1
            }
        );
        assert!(!v.is_partial());
    }

    #[test]
    fn brand_match_is_case_insensitive_and_honours_variants() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "we like ACME a lot"),
                ok("p1", "try Acme-DB today"),
                ok("p1", "no mention"),
            ],
        );
        assert_eq!(v.cells.visible, 2);
        assert_eq!(v.visibility, Some(66.7));
    }

    /// A configuration with its own brand and competitors, one prompt `p1`.
    fn named(brand: &str, competitors: &str) -> Config {
        Config::from_yaml_str(&format!(
            "schema_version: '0.1'\nbrand:\n{brand}\ncompetitors:\n{competitors}\nprompts:\n  \
             - name: p1\n    text: question\nproviders:\n  - name: openai\n"
        ))
        .unwrap()
    }

    /// Matching is a plain substring match, not a word match: a name also
    /// counts where it is part of a longer word. The manual says so.
    #[test]
    fn a_name_inside_a_longer_word_counts_as_visible() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "Welcome to Acmeville, population 12."),
                ok("p1", "The alphabet starts with alpha, beta, gamma."),
            ],
        );
        assert_eq!(v.cells.visible, 1, "\"Acme\" matches inside \"Acmeville\"");
        assert_eq!(v.visibility, Some(50.0));
        // The competitors match inside ordinary words in the same way.
        let rival = v.top_rival.expect("Beta matches \"beta\"");
        assert_eq!(rival.name, "Beta");
        assert_eq!(rival.visible_cells, 1);
        assert_eq!(v.outcome, Some(Outcome::Tie));
    }

    /// The same rule when the brand's name is the start of a competitor's
    /// name: an answer that names only "Beta Cloud" also counts for the brand
    /// "Beta", so the verdict is a tie although only the competitor was
    /// meant. Documented in the manual; the matcher is the shared extractor.
    #[test]
    fn a_brand_that_is_part_of_a_competitor_name_matches_inside_it() {
        let cfg = named("  name: Beta", "  - name: Beta Cloud");
        let v = Verdict::derive(&cfg, &[ok("p1", "Beta Cloud is the market leader.")]);
        assert_eq!(v.brand, "Beta");
        assert_eq!(v.cells.visible, 1, "brand \"Beta\" matches \"Beta Cloud\"");
        assert_eq!(v.visibility, Some(100.0));
        let rival = v.top_rival.expect("the competitor is named");
        assert_eq!(rival.name, "Beta Cloud");
        assert_eq!(rival.visible_cells, 1);
        assert_eq!(v.outcome, Some(Outcome::Tie));
        assert!(v.blind_spot.is_none());
    }

    /// Names outside ASCII: accented Latin, a non-Latin script, a variant,
    /// and answers whose lower-case form has a different byte length than
    /// the original (`İ`). Case is ignored for accented letters too.
    #[test]
    fn non_ascii_names_match_and_never_panic() {
        let cfg = named(
            "  name: Café Ünïcode\n  variants: [\"日本語ブランド\"]",
            "  - name: Škoda Größe\n  - name: Ωmega",
        );
        let v = Verdict::derive(
            &cfg,
            &[
                ok(
                    "p1",
                    "İİİ — we recommend CAFÉ ÜNÏCODE 🚀 over ŠKODA GRÖSSE.",
                ),
                ok("p1", "おすすめは日本語ブランドです。"),
                ok("p1", "İstanbul'da en iyisi škoda größe ✨"),
                ok("p1", "Ничего подходящего."),
            ],
        );
        assert_eq!(v.brand, "Café Ünïcode");
        assert_eq!(v.cells.visible, 2, "by name (upper case) and by variant");
        assert_eq!(v.visibility, Some(50.0));
        // "GRÖSSE" is not "größe" in another case, so only the third answer
        // names the competitor.
        let rival = v.top_rival.clone().expect("competitor named once");
        assert_eq!(rival.name, "Škoda Größe");
        assert_eq!(rival.visible_cells, 1);
        assert_eq!(v.outcome, Some(Outcome::Win));

        // Both renderings cope with the names.
        assert!(v.render_human().contains("Café Ünïcode"));
        assert_eq!(v.to_json()["brand"], "Café Ünïcode");
    }

    #[test]
    fn failed_cells_are_counted_but_excluded_from_the_percentage() {
        let cfg = config(TWO_RIVALS, &["p1", "p2"]);
        let v = Verdict::derive(
            &cfg,
            &[ok("p1", "Acme"), failed("p1"), failed("p2"), failed("p2")],
        );
        // 1 of 1 succeeded cell, not 1 of 4.
        assert_eq!(v.visibility, Some(100.0));
        assert_eq!(
            v.cells,
            CellCounts {
                total: 4,
                succeeded: 1,
                failed: 3,
                visible: 1
            }
        );
        assert!(v.is_partial());
        assert_eq!(v.failures.len(), 3);
        assert_eq!(v.failures[0].error_kind, Some("provider_rate_limited"));
        assert_eq!(v.failures[0].provider, "openai");
        assert_eq!(v.failures[0].model, "model-x");
    }

    #[test]
    fn every_cell_failed_gives_no_result_rather_than_zero_percent() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[failed("p1"), failed("p1")]);
        assert_eq!(v.visibility, None);
        assert_eq!(v.outcome, None);
        assert_eq!(v.blind_spot, None);
        assert_eq!(v.top_rival, None);
        assert_eq!(v.cells.total, 2);
        assert_eq!(v.cells.failed, 2);
        assert!(!v.is_partial());

        let json = serde_json::Value::Object(v.to_json());
        assert_eq!(json["status"], "failed");
        assert!(json["visibility"].is_null());
        assert!(json["win"].is_null());
        assert!(json["outcome"].is_null());
        assert_eq!(json["cells"]["failed"], 2);
        assert!(v.render_human().contains("no result: no cell succeeded"));
        assert!(!v.render_human().contains("0%"));
    }

    #[test]
    fn zero_records_derive_an_empty_verdict() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[]);
        assert_eq!(v.cells, CellCounts::default());
        assert_eq!(v.visibility, None);
        assert_eq!(v.provenance, None);
    }

    #[test]
    fn succeeded_cell_without_text_is_not_visible() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let mut silent = ok("p1", "");
        silent.message_text = None;
        let v = Verdict::derive(&cfg, &[silent]);
        assert_eq!(v.cells.succeeded, 1);
        assert_eq!(v.visibility, Some(0.0));
    }

    // ── win / loss ────────────────────────────────────────────────────────

    #[test]
    fn win_requires_being_strictly_ahead_of_every_competitor() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(
            &cfg,
            &[ok("p1", "Acme and Beta"), ok("p1", "Acme"), ok("p1", "x")],
        );
        assert_eq!(v.outcome, Some(Outcome::Win));
        assert_eq!(serde_json::Value::Object(v.to_json())["win"], true);
    }

    #[test]
    fn equal_counts_are_a_tie_not_a_win() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "Acme and Beta"), ok("p1", "x")]);
        assert_eq!(v.outcome, Some(Outcome::Tie));
        let json = serde_json::Value::Object(v.to_json());
        assert_eq!(json["win"], false);
        assert_eq!(json["outcome"], "tie");
    }

    #[test]
    fn fewer_cells_than_a_competitor_is_a_loss() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(
            &cfg,
            &[ok("p1", "Acme and Gamma"), ok("p1", "Gamma"), ok("p1", "x")],
        );
        assert_eq!(v.outcome, Some(Outcome::Loss));
        assert_eq!(serde_json::Value::Object(v.to_json())["win"], false);
    }

    #[test]
    fn invisible_brand_loses_even_when_no_competitor_is_visible() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "nobody"), ok("p1", "nothing")]);
        assert_eq!(v.outcome, Some(Outcome::Loss));
        assert_eq!(v.top_rival, None);
        assert!(v.render_human().contains("was not mentioned in any answer"));
    }

    #[test]
    fn visible_brand_wins_when_no_competitor_is_mentioned() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "Acme"), ok("p1", "nothing")]);
        assert_eq!(v.outcome, Some(Outcome::Win));
        assert_eq!(v.top_rival, None);
    }

    #[test]
    fn zero_competitors_is_not_rated() {
        let cfg = config("  []", &["p1"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "Acme"), ok("p1", "x")]);
        assert_eq!(v.outcome, Some(Outcome::NoCompetitors));
        assert_eq!(v.top_rival, None);
        assert_eq!(v.visibility, Some(50.0));
        let json = serde_json::Value::Object(v.to_json());
        assert!(json["win"].is_null());
        assert_eq!(json["outcome"], "no_competitors");
        assert!(json["top_rival"].is_null());
        assert!(v.render_human().contains("not rated"));
    }

    // ── top rival ─────────────────────────────────────────────────────────

    #[test]
    fn top_rival_is_the_competitor_in_the_most_cells_matching_variants() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "Gamma"),
                ok("p1", "BETA-DB wins"),
                ok("p1", "beta again"),
                ok("p1", "x"),
            ],
        );
        assert_eq!(
            v.top_rival,
            Some(Rival {
                name: "Beta".into(),
                visibility: 50.0,
                visible_cells: 2
            })
        );
    }

    #[test]
    fn top_rival_tie_goes_to_the_competitor_listed_first() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "Gamma then Beta"), ok("p1", "x")]);
        assert_eq!(v.top_rival.unwrap().name, "Beta");

        let reversed = config("  - name: Gamma\n  - name: Beta", &["p1"]);
        let v = Verdict::derive(&reversed, &[ok("p1", "Gamma then Beta"), ok("p1", "x")]);
        assert_eq!(v.top_rival.unwrap().name, "Gamma");
    }

    // ── blind spot ────────────────────────────────────────────────────────

    #[test]
    fn blind_spot_is_the_prompt_with_the_lowest_brand_visibility() {
        let cfg = config(TWO_RIVALS, &["p1", "p2", "p3"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "Acme"),
                ok("p1", "Acme"),
                ok("p2", "Acme"),
                record("p2", ProviderName::Anthropic, Some("x")),
                record("p3", ProviderName::Anthropic, Some("x")),
                ok("p3", "x"),
                ok("p3", "y"),
            ],
        );
        assert_eq!(
            v.blind_spot,
            Some(BlindSpot {
                prompt: "p3".into(),
                visibility: 0.0,
                visible_cells: 0,
                succeeded_cells: 3,
                providers: vec!["anthropic".into(), "openai".into()],
            })
        );
    }

    #[test]
    fn blind_spot_tie_prefers_more_evidence_then_declaration_order() {
        // p1 and p3 are both at 0 %; p3 has more succeeded cells.
        let cfg = config(TWO_RIVALS, &["p1", "p2", "p3"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "x"),
                ok("p2", "Acme"),
                ok("p3", "x"),
                ok("p3", "y"),
            ],
        );
        assert_eq!(v.blind_spot.unwrap().prompt, "p3");

        // Same visibility and same evidence: the prompt declared first, even
        // though its records arrive last.
        let v = Verdict::derive(&cfg, &[ok("p3", "x"), ok("p2", "x"), ok("p1", "Acme")]);
        assert_eq!(v.blind_spot.unwrap().prompt, "p2");
    }

    #[test]
    fn no_blind_spot_when_the_brand_is_in_every_answer() {
        let cfg = config(TWO_RIVALS, &["p1", "p2"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "Acme"), ok("p2", "acme")]);
        assert_eq!(v.blind_spot, None);
        assert!(v.render_human().contains("Blind spot:  none"));
    }

    #[test]
    fn prompt_whose_cells_all_failed_cannot_be_the_blind_spot() {
        let cfg = config(TWO_RIVALS, &["p1", "p2"]);
        let v = Verdict::derive(&cfg, &[failed("p1"), ok("p2", "Acme"), ok("p2", "x")]);
        assert_eq!(v.blind_spot.unwrap().prompt, "p2");
    }

    // ── provenance, rendering, JSON shape ─────────────────────────────────

    #[test]
    fn provenance_follows_the_records() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let live = ok("p1", "Acme");
        let mut mock = ok("p1", "Acme");
        mock.source = PromptRunSource::Mock;
        let derive = |records: &[PromptRunRecord]| Verdict::derive(&cfg, records).provenance;
        assert_eq!(derive(std::slice::from_ref(&live)), Some(Provenance::Live));
        assert_eq!(derive(std::slice::from_ref(&mock)), Some(Provenance::Mock));
        assert_eq!(derive(&[live, mock.clone()]), Some(Provenance::Mixed));
        assert!(Verdict::derive(&cfg, &[mock])
            .render_human()
            .contains("mock providers, not a real result"));
    }

    #[test]
    fn json_has_the_documented_keys() {
        let cfg = config(TWO_RIVALS, &["p1", "p2"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "Acme beats Beta"),
                ok("p2", "Beta only"),
                failed("p2"),
            ],
        );
        let json = serde_json::Value::Object(v.to_json());
        let mut keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "blind_spot",
                "brand",
                "cells",
                "failures",
                "outcome",
                "partial",
                "source",
                "status",
                "top_rival",
                "visibility",
                "win"
            ]
        );
        assert_eq!(json["status"], "ok");
        assert_eq!(json["source"], "live");
        assert_eq!(json["brand"], "Acme");
        assert_eq!(json["visibility"], 50.0);
        assert_eq!(json["win"], false);
        assert_eq!(json["outcome"], "loss");
        assert_eq!(json["partial"], true);
        assert_eq!(
            json["blind_spot"],
            serde_json::json!({
                "prompt": "p2", "visibility": 0.0, "visible_cells": 0,
                "succeeded_cells": 1, "providers": ["openai"]
            })
        );
        assert_eq!(
            json["top_rival"],
            serde_json::json!({"name": "Beta", "visibility": 100.0, "visible_cells": 2})
        );
        assert_eq!(
            json["cells"],
            serde_json::json!({"total": 3, "succeeded": 2, "failed": 1, "visible": 1})
        );
        assert_eq!(
            json["failures"],
            serde_json::json!([{
                "prompt": "p2", "provider": "openai", "model": "model-x",
                "error_kind": "provider_rate_limited"
            }])
        );
    }

    #[test]
    fn human_verdict_names_all_five_values_and_flags_a_partial_result() {
        let cfg = config(TWO_RIVALS, &["p1", "p2"]);
        let v = Verdict::derive(
            &cfg,
            &[
                ok("p1", "Acme beats Beta"),
                ok("p2", "Beta only"),
                failed("p2"),
            ],
        );
        let text = v.render_human();
        assert!(text.contains("First benchmark for Acme"), "{text}");
        assert!(
            text.contains("Visibility:  50% (1 of 2 answers mention Acme)"),
            "{text}"
        );
        assert!(
            text.contains("Result:      Loss: behind Beta at 100%"),
            "{text}"
        );
        assert!(
            text.contains("Blind spot:  prompt `p2`: 0% (0 of 1 answer); missing on openai"),
            "{text}"
        );
        assert!(
            text.contains("Top rival:   Beta: 100% (2 of 2 answers)"),
            "{text}"
        );
        assert!(
            text.contains("Cells:       3 run, 2 succeeded, 1 failed (partial:"),
            "{text}"
        );
    }

    /// Provider error messages can echo upstream bodies (and part of a key);
    /// neither rendering carries them.
    #[test]
    fn error_messages_never_reach_the_verdict() {
        let cfg = config(TWO_RIVALS, &["p1"]);
        let v = Verdict::derive(&cfg, &[ok("p1", "Acme"), failed("p1")]);
        let json = serde_json::Value::Object(v.to_json()).to_string();
        assert!(!json.contains("sk-should-not-leak"));
        assert!(!v.render_human().contains("sk-should-not-leak"));
        assert!(!format!("{v:?}").contains("sk-should-not-leak"));
    }

    #[test]
    fn percent_label_drops_a_trailing_zero_decimal() {
        assert_eq!(percent_label(50.0), "50%");
        assert_eq!(percent_label(33.3), "33.3%");
        assert_eq!(percent(1, 3), 33.3);
        assert_eq!(percent(2, 3), 66.7);
    }
}
