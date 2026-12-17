//! Open-core boundary for hallucination / brand-accuracy monitoring.
//!
//! The OSS tier stores claims and ground-truth facts (see the `extracted_claims`
//! and `brand_ground_truth_facts` tables) but does **not** evaluate them.
//! The commercial tier provides a real implementation via `crates/hallucination`
//! and wires it into the API via dependency-injection at startup.
//!
//! # Wiring guide
//!
//! OSS deployments: use [`NoopEvaluator`] (the default). The API returns 402
//! for any evaluation request.
//!
//! Composed deployments: build the API state with `anseo_api::boot::build_parts`
//! and replace the default with `AppState::with_hallucination` before building
//! the router; the evaluator then lives in the `AppState.hallucination` field
//! (`Arc<dyn HallucinationEvaluator>`).
//!
//! # Entitlements slug
//!
//! The [`crate::entitlements`] seam gates brand-accuracy evaluation under the
//! feature slug `"hallucination.premium"`. Story 34-2 wires the 402 response
//! from `claims.rs` through `Entitlements::check` using that slug; this crate
//! documents the slug so both sides of the boundary agree on the name.

/// Evaluation outcome for a single extracted claim.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaimVerdict {
    Accurate,
    Inaccurate { rationale: String },
    Unverifiable { rationale: String },
}

/// Error returned when hallucination evaluation is attempted without entitlement.
#[derive(Debug, thiserror::Error)]
pub enum EvaluationError {
    #[error("Hallucination monitoring requires a Pro or Enterprise plan")]
    UpgradeRequired,
    #[error("Evaluation failed: {0}")]
    Internal(String),
}

/// One ground-truth fact offered to [`HallucinationEvaluator::evaluate_claim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundTruthFactRef<'a> {
    /// Entity the fact belongs to.
    pub entity: &'a str,
    /// Stable key of the fact (for example `founded_year`).
    pub fact_key: &'a str,
    /// The fact's value.
    pub fact_value: &'a str,
}

/// Input to [`HallucinationEvaluator::evaluate_claim`]: a claim about an entity
/// and the ground-truth facts to check it against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimEvaluationInput<'a> {
    /// Entity the claim is about.
    pub entity: &'a str,
    /// The extracted claim text.
    pub claim_text: &'a str,
    /// Ground-truth facts for the entity.
    pub facts: &'a [GroundTruthFactRef<'a>],
}

/// Result of [`HallucinationEvaluator::evaluate_claim`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimEvaluation {
    /// The verdict for the claim.
    pub verdict: ClaimVerdict,
    /// Key of the fact the verdict was decided against, when the evaluator
    /// identifies one.
    pub matched_fact_key: Option<String>,
}

/// Trait for the hallucination evaluation engine.
///
/// OSS ships [`NoopEvaluator`]; Pro wires in the real engine from
/// `crates/hallucination`.  Implementations must be `Send + Sync` because they
/// live inside `Arc<dyn HallucinationEvaluator>` in `AppState`.
pub trait HallucinationEvaluator: Send + Sync {
    /// Evaluate a single `claim` against a set of `ground_truth` fact strings.
    ///
    /// # Errors
    ///
    /// Returns [`EvaluationError::UpgradeRequired`] for OSS deployments.
    /// Returns [`EvaluationError::Internal`] for transient backend failures.
    fn evaluate(
        &self,
        claim: &str,
        ground_truth: &[String],
    ) -> Result<ClaimVerdict, EvaluationError>;

    /// Evaluate a claim with its entity and keyed facts.
    ///
    /// The default implementation keeps existing evaluators working: it passes
    /// the fact values to [`HallucinationEvaluator::evaluate`] and reports no
    /// matched fact key. Evaluators that use the entity or the fact keys
    /// override it.
    ///
    /// # Errors
    ///
    /// Same as [`HallucinationEvaluator::evaluate`].
    fn evaluate_claim(
        &self,
        input: &ClaimEvaluationInput<'_>,
    ) -> Result<ClaimEvaluation, EvaluationError> {
        let ground_truth: Vec<String> = input
            .facts
            .iter()
            .map(|fact| fact.fact_value.to_string())
            .collect();
        let verdict = self.evaluate(input.claim_text, &ground_truth)?;
        Ok(ClaimEvaluation {
            verdict,
            matched_fact_key: None,
        })
    }
}

/// No-op evaluator shipped with OSS deployments.
///
/// Every call returns [`EvaluationError::UpgradeRequired`]. The API layer
/// translates this to HTTP 402 Payment Required with an upgrade prompt.
pub struct NoopEvaluator;

impl HallucinationEvaluator for NoopEvaluator {
    fn evaluate(
        &self,
        _claim: &str,
        _ground_truth: &[String],
    ) -> Result<ClaimVerdict, EvaluationError> {
        Err(EvaluationError::UpgradeRequired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records what `evaluate` received so the default `evaluate_claim` can be
    /// shown to delegate to it.
    struct Recording {
        seen: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl HallucinationEvaluator for Recording {
        fn evaluate(
            &self,
            claim: &str,
            ground_truth: &[String],
        ) -> Result<ClaimVerdict, EvaluationError> {
            self.seen
                .lock()
                .unwrap()
                .push((claim.to_string(), ground_truth.to_vec()));
            Ok(ClaimVerdict::Accurate)
        }
    }

    #[test]
    fn default_evaluate_claim_delegates_to_evaluate() {
        let evaluator = Recording {
            seen: Mutex::new(Vec::new()),
        };
        let facts = [
            GroundTruthFactRef {
                entity: "Acme",
                fact_key: "founded_year",
                fact_value: "1999",
            },
            GroundTruthFactRef {
                entity: "Acme",
                fact_key: "hq_city",
                fact_value: "Dublin",
            },
        ];
        let input = ClaimEvaluationInput {
            entity: "Acme",
            claim_text: "Acme was founded in 1999",
            facts: &facts,
        };
        let out = evaluator.evaluate_claim(&input).unwrap();
        assert_eq!(
            out,
            ClaimEvaluation {
                verdict: ClaimVerdict::Accurate,
                matched_fact_key: None,
            }
        );
        let seen = evaluator.seen.lock().unwrap();
        assert_eq!(
            seen.as_slice(),
            &[(
                "Acme was founded in 1999".to_string(),
                vec!["1999".to_string(), "Dublin".to_string()]
            )]
        );
    }

    #[test]
    fn noop_evaluator_requires_upgrade_on_both_methods() {
        assert!(matches!(
            NoopEvaluator.evaluate("claim", &[]),
            Err(EvaluationError::UpgradeRequired)
        ));
        let input = ClaimEvaluationInput {
            entity: "Acme",
            claim_text: "claim",
            facts: &[],
        };
        assert!(matches!(
            NoopEvaluator.evaluate_claim(&input),
            Err(EvaluationError::UpgradeRequired)
        ));
    }
}
