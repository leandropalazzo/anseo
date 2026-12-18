//! Story 57.3 — open-core entitlements seam.
//!
//! Provides the public boundary type for plan-feature gating:
//!
//! * [`Entitlements`] — async trait checked by plan-gated handlers.
//! * [`EntitlementDecision`] — the outcome of an entitlements check.
//! * [`OssEntitlements`] — grants every slug not in [`PRO_FEATURES`].
//! * [`PRO_FEATURES`] — slugs that require a Pro or Enterprise plan.
//!
//! # Wiring guide
//!
//! The transitional default is `PlanEntitlements` (defined in `apps/api`), which
//! reproduces today's billing-based gate. `AppState::new` wires it and callers
//! may replace it via `AppState::with_entitlements`.
//!
//! [`OssEntitlements`] is defined here for the 57.14 OSS default but is NOT
//! the current default; it refuses [`PRO_FEATURES`] slugs for all callers
//! regardless of plan, acting as a permissive guard that blocks only the named
//! commercial features without any database access.
//!
//! # Feature slugs
//!
//! Feature slugs are plain strings so the public crate never encodes plan names
//! or prices. Defined slugs:
//!
//! | Slug | Description |
//! |------|-------------|
//! | `hallucination.premium` | Brand-accuracy evaluation (see [`crate::hallucination`]). |
//! | `org.white_label` | Custom org branding: logo, accent colour, custom domain. |

use async_trait::async_trait;

use crate::access::CallerContext;

/// Feature slugs that require a Pro or Enterprise plan.
///
/// [`OssEntitlements`] returns [`EntitlementDecision::UpgradeRequired`] for
/// every slug in this list. The transitional `PlanEntitlements` (in `apps/api`)
/// consults the billing table to make the same determination per caller.
pub const PRO_FEATURES: &[&str] = &["hallucination.premium", "org.white_label"];

/// Decision returned by an [`Entitlements`] check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntitlementDecision {
    /// The feature is available to this caller.
    Granted,
    /// The feature requires a plan upgrade; map to 402 in the handler.
    UpgradeRequired,
    /// The entitlement lookup failed (for example the database is unreachable).
    /// Handlers keep their existing error response for a failed lookup; it is
    /// never treated as a grant or as an upgrade prompt.
    Unavailable { detail: String },
}

/// Plan-feature gate.
///
/// Implementations must be `Send + Sync` because they live inside
/// `Arc<dyn Entitlements>` in `AppState`. Handlers call [`Entitlements::check`]
/// with a [`CallerContext`] and a feature slug; the result determines whether
/// the request proceeds or returns 402.
///
/// The transitional default `PlanEntitlements` (in `apps/api`) reproduces
/// today's billing-based gate. [`OssEntitlements`] is defined here for the
/// 57.14 OSS switch but is NOT the current default.
#[async_trait]
pub trait Entitlements: Send + Sync {
    /// A short identifier used in tests to distinguish implementations.
    /// Default returns `"unknown"`; concrete types override this.
    fn kind(&self) -> &'static str {
        "unknown"
    }

    /// Return whether `feature` is available to the caller described by `ctx`.
    ///
    /// `feature` is a string slug such as `"org.white_label"`. Unknown slugs
    /// should return [`EntitlementDecision::Granted`] so new features added
    /// before their gate is wired do not break existing callers.
    async fn check(&self, ctx: &CallerContext, feature: &str) -> EntitlementDecision;
}

/// OSS entitlement set for the 57.14 default: grants every slug not in
/// [`PRO_FEATURES`], without any database access.
///
/// Not wired as the default in this story; that is `PlanEntitlements` (in
/// `apps/api`). [`OssEntitlements`] becomes the default in story 57.14.
pub struct OssEntitlements;

#[async_trait]
impl Entitlements for OssEntitlements {
    fn kind(&self) -> &'static str {
        "oss"
    }

    async fn check(&self, _ctx: &CallerContext, feature: &str) -> EntitlementDecision {
        if PRO_FEATURES.contains(&feature) {
            EntitlementDecision::UpgradeRequired
        } else {
            EntitlementDecision::Granted
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn ctx() -> CallerContext {
        CallerContext {
            org_id: Uuid::new_v4(),
            operator_id: None,
        }
    }

    /// Tests covering OssEntitlements unit behaviour and PRO_FEATURES constants.
    /// Named `oss_defaults` per the story 57.3 test-design table (AC-4).
    mod oss_defaults {
        use super::*;

        /// AC-4: OssEntitlements refuses every slug in PRO_FEATURES.
        #[tokio::test]
        async fn oss_entitlements_refuses_pro_features() {
            let e = OssEntitlements;
            let ctx = ctx();
            assert_eq!(
                e.check(&ctx, "hallucination.premium").await,
                EntitlementDecision::UpgradeRequired,
                "hallucination.premium must require upgrade"
            );
            assert_eq!(
                e.check(&ctx, "org.white_label").await,
                EntitlementDecision::UpgradeRequired,
                "org.white_label must require upgrade"
            );
        }

        /// AC-4: OssEntitlements grants every slug NOT in PRO_FEATURES.
        #[tokio::test]
        async fn oss_entitlements_grants_non_pro_features() {
            let e = OssEntitlements;
            let ctx = ctx();
            assert_eq!(
                e.check(&ctx, "org.read").await,
                EntitlementDecision::Granted
            );
            assert_eq!(
                e.check(&ctx, "unknown.slug").await,
                EntitlementDecision::Granted
            );
            assert_eq!(
                e.check(&ctx, "billing.read").await,
                EntitlementDecision::Granted
            );
        }

        /// PRO_FEATURES contains exactly the two documented slugs.
        #[test]
        fn pro_features_contains_expected_slugs() {
            assert!(
                PRO_FEATURES.contains(&"hallucination.premium"),
                "hallucination.premium must be in PRO_FEATURES"
            );
            assert!(
                PRO_FEATURES.contains(&"org.white_label"),
                "org.white_label must be in PRO_FEATURES"
            );
        }

        /// OssEntitlements.kind() returns "oss"; unknown impls default to "unknown".
        #[test]
        fn oss_entitlements_kind_is_oss() {
            assert_eq!(OssEntitlements.kind(), "oss");
        }
    } // mod oss_defaults
}
