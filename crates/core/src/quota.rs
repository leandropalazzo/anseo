//! Story 57.3 — open-core run-quota seam.
//!
//! Provides the public boundary type for per-org daily run limits:
//!
//! * [`RunQuota`] — async trait checked before every schedule dispatch.
//! * [`QuotaDecision`] — the outcome of a quota check.
//! * [`Unlimited`] — always-permitted type for the future 57.14 OSS default.
//!
//! # Wiring guide
//!
//! The transitional default is `PlanRunQuota` (defined in `apps/worker`), which
//! reproduces today's billing-based cap until story 57.14 replaces it with
//! [`Unlimited`] for OSS deployments. `PlanRunQuota` is wired by
//! `load_dispatch_context` and passed through `DispatchContext.run_quota` to
//! `fan_out_dispatch`.
//!
//! # on_exceeded contract
//!
//! Callers that receive [`QuotaDecision::Exceeded`] MUST call
//! [`RunQuota::on_exceeded`] exactly once before discarding the run. The plan
//! name and counts embedded in `Exceeded` are available to the caller for
//! structured logging; `on_exceeded` handles durable observability (audit events).

use async_trait::async_trait;
use uuid::Uuid;

/// Decision returned by a [`RunQuota`] check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaDecision {
    /// The org is within its quota; dispatch may proceed.
    Allowed,
    /// The org has reached its daily run cap. Dispatch must not proceed.
    Exceeded {
        /// The cap that was reached.
        cap: u32,
        /// The plan name (e.g. `"free"`) for structured log / audit metadata.
        plan: String,
        /// Total runs dispatched today for this org.
        runs_today: u64,
    },
}

/// Per-org daily run quota check and exceeded-notification hook.
///
/// Implementations must be `Send + Sync` because they live inside
/// `Arc<dyn RunQuota>` in `DispatchContext`. The `fan_out_dispatch` function
/// calls [`RunQuota::check`] before dispatch and, on [`QuotaDecision::Exceeded`],
/// calls [`RunQuota::on_exceeded`] once and returns early.
///
/// The transitional default `PlanRunQuota` (in `apps/worker`) reproduces
/// today's billing-based cap. [`Unlimited`] is defined here for the 57.14
/// OSS switch but is NOT the current default.
#[async_trait]
pub trait RunQuota: Send + Sync {
    /// A short identifier used in tests to distinguish implementations.
    /// Default returns `"unknown"`; concrete types override this.
    fn kind(&self) -> &'static str {
        "unknown"
    }

    /// Check whether this org may dispatch another run today.
    async fn check(&self, org_id: Uuid) -> QuotaDecision;

    /// Called after a quota exceedance is detected.
    ///
    /// Implementations emit durable observability signals (e.g. an
    /// `org.run_cap_exceeded` audit event). The default implementation is a
    /// no-op; `PlanRunQuota` writes the audit event that today's code emits.
    async fn on_exceeded(&self, org_id: Uuid, cap: u32, runs_today: u64);
}

/// Always-permitted quota. No database access.
///
/// Defined for the 57.14 OSS default; not wired as the default in this story.
/// Composed deployments that do not enforce run caps may use this type directly.
pub struct Unlimited;

#[async_trait]
impl RunQuota for Unlimited {
    fn kind(&self) -> &'static str {
        "unlimited"
    }

    async fn check(&self, _org_id: Uuid) -> QuotaDecision {
        QuotaDecision::Allowed
    }

    async fn on_exceeded(&self, _org_id: Uuid, _cap: u32, _runs_today: u64) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_always_allows() {
        let q = Unlimited;
        assert_eq!(q.check(Uuid::new_v4()).await, QuotaDecision::Allowed);
        assert_eq!(q.check(Uuid::new_v4()).await, QuotaDecision::Allowed);
    }

    #[tokio::test]
    async fn unlimited_on_exceeded_is_noop() {
        let q = Unlimited;
        q.on_exceeded(Uuid::new_v4(), 10, 10).await;
    }

    #[test]
    fn quota_decision_exceeded_carries_all_fields() {
        let d = QuotaDecision::Exceeded {
            cap: 10,
            plan: "free".into(),
            runs_today: 10,
        };
        match d {
            QuotaDecision::Exceeded {
                cap,
                ref plan,
                runs_today,
            } => {
                assert_eq!(cap, 10);
                assert_eq!(plan, "free");
                assert_eq!(runs_today, 10);
            }
            QuotaDecision::Allowed => panic!("expected Exceeded"),
        }
    }
}
