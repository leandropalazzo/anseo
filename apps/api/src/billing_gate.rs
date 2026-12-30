//! Story 60.3 — `BillingCreditGate` for the API server.
//!
//! Identical behaviour to `anseo_worker::dispatch::BillingCreditGate`: debits
//! credits before each managed LLM call and issues compensating refunds on
//! provider errors. Defined here (rather than imported from the worker crate)
//! because `apps/api` does not depend on `apps/worker`.

use std::sync::Arc;

use anseo_billing::{
    plan_limits, request_enables_web_search_or_grounding, EngineCreditTier,
    ManagedRunClassification, Plan,
};
use anseo_core::access::CallerContext;
use anseo_core::ProjectId;
use anseo_providers::{
    PreFlightDecision, PreFlightError, PreFlightHook, Provider, ProviderError, ProviderRequest,
    ProviderResponse,
};
use anseo_storage::repositories::credits::{CreditError, DebitReceipt};
use anseo_storage::Storage;
use axum::http::StatusCode;
use axum::Json;
use serde_json::json;
use uuid::Uuid;

use crate::AppState;

pub struct BillingCreditGate {
    storage: Arc<Storage>,
    /// Story 60.4: when true, frontier models (GPT-6.3 Astra, Claude Fable) are
    /// permitted in managed mode at 28 cr / 112 qcr. Controlled by
    /// `ANSEO_ALLOW_MANAGED_FRONTIER_MODELS` env var (default: false).
    allow_managed_frontier: bool,
}

impl BillingCreditGate {
    pub fn new(storage: Arc<Storage>) -> Self {
        let allow_managed_frontier = std::env::var("ANSEO_ALLOW_MANAGED_FRONTIER_MODELS")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        Self {
            storage,
            allow_managed_frontier,
        }
    }
}

#[async_trait::async_trait]
impl PreFlightHook for BillingCreditGate {
    async fn pre_flight(
        &self,
        org_id: Uuid,
        _project_id: Uuid,
        ref_id: &str,
        provider: &str,
        model: &str,
        is_byok: bool,
        request_params: &serde_json::Value,
    ) -> Result<PreFlightDecision, PreFlightError> {
        let search_enabled = request_enables_web_search_or_grounding(request_params);
        let tier = if is_byok {
            EngineCreditTier::ByoKey
        } else {
            match EngineCreditTier::classify_managed_with_search(
                provider,
                model,
                search_enabled,
                self.allow_managed_frontier,
            ) {
                ManagedRunClassification::Charge(t) => t,
                ManagedRunClassification::RejectFrontierRequiresByok => {
                    return Ok(PreFlightDecision::RejectedBeforeDebit {
                        error_code: "frontier_model_requires_byok".to_string(),
                        message: format!(
                            "model `{model}` is a frontier model and requires BYOK; \
                             use credential_mode=byo_key with an Agency or Enterprise plan"
                        ),
                    });
                }
                ManagedRunClassification::RejectUnsupported(msg) => {
                    return Ok(PreFlightDecision::RejectedBeforeDebit {
                        error_code: "unsupported_model".to_string(),
                        message: msg,
                    });
                }
            }
        };
        let cost_qcr = tier.cost_qcr();

        // Non-LLM operations (crawl, ingest, audit) are free — skip the debit.
        if cost_qcr == 0 {
            return Ok(PreFlightDecision::Proceed(DebitReceipt::zero(org_id)));
        }

        let credits = self.storage.credits();
        match credits
            .debit_credits_atomic(org_id, cost_qcr, Some(ref_id), Some(tier.as_str()))
            .await
        {
            Ok(receipt) => {
                if let Err(e) = credits
                    .upsert_pending_refund(org_id, ref_id, receipt.monthly_qcr, receipt.topup_qcr)
                    .await
                {
                    tracing::warn!(
                        event = "credit_gate.pending_refund_failed",
                        error = %e,
                        "failed to record pending-refund entry (non-fatal)"
                    );
                }
                // AC6: emit 80%/100% threshold signals when the balance drops.
                maybe_signal_thresholds(&self.storage, org_id, receipt.monthly_qcr).await;
                Ok(PreFlightDecision::Proceed(receipt))
            }
            // AC5: idempotent — already debited for this ref_id; skip to avoid double-charge.
            Err(CreditError::DuplicateDebitRefId(_)) => Ok(PreFlightDecision::SkipDuplicate),
            Err(CreditError::InsufficientCredits { .. }) => {
                // Also signal 100% (fully exhausted) for notification purposes.
                maybe_signal_exhausted(&self.storage, org_id).await;
                Ok(PreFlightDecision::PauseInsufficientCredits)
            }
            Err(e) => Err(PreFlightError::Storage(e.to_string())),
        }
    }

    async fn on_success(&self, org_id: Uuid, ref_id: &str) -> Result<(), PreFlightError> {
        self.storage
            .credits()
            .consume_pending_refund(org_id, ref_id)
            .await
            .map_err(|e| PreFlightError::Storage(e.to_string()))
    }

    async fn on_provider_error(
        &self,
        org_id: Uuid,
        ref_id: &str,
        receipt: &DebitReceipt,
    ) -> Result<(), PreFlightError> {
        let credits = self.storage.credits();
        // CRITICAL: only consume the pending-refund entry when the refund
        // actually succeeds. If refund fails, leave the pending entry durable
        // so the worker reconciliation sweep can retry it later.
        match credits.refund_credits_atomic(org_id, receipt).await {
            Ok(_) => credits
                .consume_pending_refund(org_id, ref_id)
                .await
                .map_err(|e| PreFlightError::Storage(e.to_string())),
            Err(e) => {
                tracing::warn!(
                    event = "credit_gate.refund_failed",
                    error = %e,
                    "compensating refund failed; leaving pending-refund entry for worker sweep"
                );
                Ok(())
            }
        }
    }

    async fn try_resolve_byo(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<Option<std::sync::Arc<dyn anseo_providers::Provider>>, PreFlightError> {
        // 1. Apply due subscription lifecycle helpers before reading the plan.
        let pool = self.storage.pool();
        if let Ok(mut tx) = self.storage.begin_in_org(org_id).await {
            let billing = anseo_storage::repositories::billing::BillingRepo::new(pool);
            let _ = billing.expire_due_topups_in_tx(&mut tx, org_id).await;
            let _ = billing
                .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
                .await;
            let _ = tx.commit().await;
        }

        // 2. Reload the current plan.
        let plan: Plan = self
            .storage
            .org_entitlements()
            .get(org_id)
            .await
            .map_err(|e| PreFlightError::Storage(e.to_string()))?
            .and_then(|e| e.plan.parse().ok())
            .unwrap_or(Plan::Free);

        // 3. BYOK eligibility — NO silent fallback to managed.
        if !plan.allows_byok() {
            return Err(PreFlightError::ByokIneligible);
        }

        // 4. Resolve the ProviderName.
        let Some(provider_name) = anseo_core::ProviderName::parse(provider) else {
            return Ok(None);
        };

        // 5. Decrypt the BYO key (project-scoped first, then org-wide default).
        let maybe_secret = self
            .storage
            .org_provider_keys()
            .decrypt_for_run(org_id, project_id, provider)
            .await
            .map_err(|e| PreFlightError::Vault(e.to_string()))?;

        let Some(secret) = maybe_secret else {
            return Ok(None);
        };

        // 6. Build a per-run provider from the BYO key.
        Ok(anseo_providers::registry::build_byo_provider(
            &provider_name,
            secret,
        ))
    }

    async fn has_byo_key_stored(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<bool, PreFlightError> {
        self.storage
            .org_provider_keys()
            .has_key_for_provider(org_id, project_id, provider)
            .await
            .map_err(|e| PreFlightError::Storage(e.to_string()))
    }
}

type CallError = (StatusCode, Json<serde_json::Value>);

fn call_error(status: StatusCode, error: &str, message: impl Into<String>) -> CallError {
    let message = message.into();
    (status, Json(json!({ "error": error, "message": message })))
}

/// One managed LLM call made outside the run orchestrator (the suggestion
/// routes), charged like a run (Story 70.3).
///
/// A hosted caller is debited before the provider is called and refunded if the
/// call fails: `402 insufficient_credits` without a balance, `503` without a
/// credit gate. Self-host, or a request without a caller context, is not charged.
pub(crate) async fn charged_completion(
    state: &AppState,
    caller: Option<CallerContext>,
    project_id: ProjectId,
    provider: &dyn Provider,
    provider_name: &str,
    request: ProviderRequest,
) -> Result<ProviderResponse, CallError> {
    let provider_failed = |e: ProviderError| {
        call_error(
            StatusCode::BAD_GATEWAY,
            "provider_error",
            format!("provider call failed: {e}"),
        )
    };
    let Some(ctx) = caller.filter(|_| state.auth_provider.is_workos()) else {
        return provider.run(request).await.map_err(provider_failed);
    };
    let unavailable = || {
        call_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "credit_gate_unavailable",
            "the credit gate is required for hosted LLM calls and is not available",
        )
    };
    let gate = state.credit_gate.as_ref().ok_or_else(unavailable)?;
    let ref_id = format!("suggest:{}", ulid::Ulid::new());
    let decision = gate
        .pre_flight(
            ctx.org_id,
            Uuid::from_bytes(project_id.0.to_bytes()),
            &ref_id,
            provider_name,
            &request.model,
            false,
            &serde_json::Value::Null,
        )
        .await
        .map_err(|e| {
            tracing::error!(event = "credit_gate.pre_flight_failed", error = %e);
            unavailable()
        })?;
    let receipt = match decision {
        PreFlightDecision::Proceed(receipt) => receipt,
        PreFlightDecision::PauseInsufficientCredits => {
            return Err(call_error(
                StatusCode::PAYMENT_REQUIRED,
                "insufficient_credits",
                "the organization has no Run Credits left for this call",
            ))
        }
        PreFlightDecision::RejectedBeforeDebit {
            error_code,
            message,
        } => {
            return Err(call_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                &error_code,
                message,
            ))
        }
        PreFlightDecision::SkipDuplicate => {
            return Err(call_error(
                StatusCode::CONFLICT,
                "duplicate_request",
                "this call was already charged",
            ))
        }
    };
    let outcome = provider.run(request).await;
    let settled = match &outcome {
        Ok(_) => gate.on_success(ctx.org_id, &ref_id).await,
        Err(_) => gate.on_provider_error(ctx.org_id, &ref_id, &receipt).await,
    };
    if let Err(e) = settled {
        // The pending-refund entry stays for the worker sweep.
        tracing::warn!(event = "credit_gate.settle_failed", error = %e);
    }
    outcome.map_err(provider_failed)
}

/// AC6: after a successful monthly debit, check if the balance has crossed
/// the 80% or 100% usage threshold and emit a deduplicated signal if so.
async fn maybe_signal_thresholds(storage: &Storage, org_id: Uuid, monthly_qcr_debited: i32) {
    if monthly_qcr_debited == 0 {
        return;
    }

    let credits = storage.credits();

    let balance = match credits.get_balance(org_id).await {
        Ok(Some(b)) => b,
        _ => return,
    };

    let plan: Plan = storage
        .org_entitlements()
        .get(org_id)
        .await
        .ok()
        .flatten()
        .and_then(|e| e.plan.parse().ok())
        .unwrap_or(Plan::Free);

    let monthly_alloc: u32 = match plan_limits(plan).monthly_credits_qcr {
        Some(alloc) if alloc > 0 => alloc,
        Some(_) => return, // zero allocation — skip
        None => {
            // Enterprise: use custom allowance if set.
            match storage
                .billing()
                .get_entitlement_extended(org_id)
                .await
                .ok()
                .flatten()
                .and_then(|e| e.monthly_allowance_qcr)
                .filter(|&a| a > 0)
            {
                Some(a) => a as u32,
                None => return, // Enterprise with no custom allowance — skip
            }
        }
    };

    let remaining = balance.monthly_remaining_qcr.max(0) as u32;
    let credit_period = balance.monthly_reset_at.format("%Y-%m").to_string();

    if remaining == 0 {
        if let Ok(true) = credits
            .signal_threshold_once(org_id, &credit_period, 100)
            .await
        {
            tracing::info!(
                event = "billing.threshold_signal",
                org_id = %org_id,
                threshold_pct = 100,
                remaining_qcr = remaining,
                used_qcr = monthly_alloc - remaining,
                allowance_qcr = monthly_alloc,
                "credit threshold signal emitted"
            );
        }
        if let Ok(true) = credits
            .signal_threshold_once(org_id, &credit_period, 80)
            .await
        {
            tracing::info!(
                event = "billing.threshold_signal",
                org_id = %org_id,
                threshold_pct = 80,
                remaining_qcr = remaining,
                used_qcr = monthly_alloc - remaining,
                allowance_qcr = monthly_alloc,
                "credit threshold signal emitted"
            );
        }
    } else if remaining <= monthly_alloc / 5 {
        if let Ok(true) = credits
            .signal_threshold_once(org_id, &credit_period, 80)
            .await
        {
            tracing::info!(
                event = "billing.threshold_signal",
                org_id = %org_id,
                threshold_pct = 80,
                remaining_qcr = remaining,
                used_qcr = monthly_alloc.saturating_sub(remaining),
                allowance_qcr = monthly_alloc,
                "credit threshold signal emitted"
            );
        }
    }
}

/// Signal 80% and 100% exhaustion thresholds when InsufficientCredits is returned.
async fn maybe_signal_exhausted(storage: &Storage, org_id: Uuid) {
    let credits = storage.credits();
    let credit_period = credits
        .get_balance(org_id)
        .await
        .ok()
        .flatten()
        .map(|b| b.monthly_reset_at.format("%Y-%m").to_string())
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
    let _ = credits
        .signal_threshold_once(org_id, &credit_period, 100)
        .await;
    let _ = credits
        .signal_threshold_once(org_id, &credit_period, 80)
        .await;
}
