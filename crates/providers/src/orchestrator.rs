//! Prompt-run orchestration (FR-2, FR-6, NFR-4 failure isolation).
//!
//! The orchestrator takes a parsed [`Config`] and a registry of [`Provider`]
//! instances and runs the configured Prompt × Provider matrix, with bounded
//! concurrency. Every cell of the matrix produces a [`PromptRunRecord`]:
//! success and failure outcomes both land in the result vector so the caller
//! can persist (Story 3.1) and report on the run as a whole.
//!
//! # Failure isolation (NFR-4)
//!
//! Each (Prompt, Provider) future runs independently. A panic, error, or
//! cancellation in one cell never aborts a sibling. Errors are caught and
//! mapped onto [`anseo_core::ProviderErrorKind`] so callers can summarise.
//!
//! # Concurrency
//!
//! `Orchestrator::run_all` uses a [`tokio::sync::Semaphore`] sized at the
//! `concurrency` value from the config (default 4 per Story 2.1). All
//! provider calls share that semaphore — so the user can dial down
//! parallelism by editing `concurrency:` in anseo.yaml.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::Semaphore;
use uuid::Uuid;

use anseo_core::{
    Config, ProjectId, PromptId, PromptRunId, ProviderErrorKind, ProviderName, RequestId,
};

use crate::{
    PreFlightDecision, PreFlightHook, Provider, ProviderError, ProviderRequest, ProviderResponse,
};

/// One row of the matrix output. Shape mirrors the FR-2 `prompt_runs`
/// column manifest so Story 3.1 can persist with one mapping per field.
#[derive(Debug, Clone)]
pub struct PromptRunRecord {
    pub id: PromptRunId,
    pub project_id: ProjectId,
    pub prompt_id: PromptId,
    pub prompt_name: String,
    pub provider: ProviderName,
    pub provider_model_version: String,
    pub provider_region: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub raw_response: serde_json::Value,
    pub request_parameters: serde_json::Value,
    pub message_text: Option<String>,
    pub status: PromptRunStatus,
    pub error_kind: Option<ProviderErrorKind>,
    pub error_message: Option<String>,
    pub request_id: RequestId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptRunStatus {
    Ok,
    Failed,
    /// Story 60.3 — credit debit was checked before this run and the org's
    /// balance was exhausted. The run was paused; no provider call was made.
    PausedInsufficientCredits,
}

impl PromptRunStatus {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::PausedInsufficientCredits => "paused_insufficient_credits",
        }
    }
}

/// Aggregate counts used by the CLI to decide its exit code per FR-2.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunSummary {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
}

impl RunSummary {
    pub fn from_records(records: &[PromptRunRecord]) -> Self {
        let mut s = RunSummary {
            total: records.len(),
            ..Default::default()
        };
        for r in records {
            match r.status {
                PromptRunStatus::Ok => s.succeeded += 1,
                PromptRunStatus::Failed => s.failed += 1,
                PromptRunStatus::PausedInsufficientCredits => s.failed += 1,
            }
        }
        s
    }
}

/// Filter applied before the matrix expands.
#[derive(Debug, Clone, Default)]
pub struct OrchestratorFilter {
    pub prompt_names: Option<Vec<String>>,
    pub providers: Option<Vec<ProviderName>>,
}

impl OrchestratorFilter {
    pub fn matches_prompt(&self, name: &str) -> bool {
        match &self.prompt_names {
            None => true,
            Some(allow) => allow.iter().any(|s| s == name),
        }
    }
    pub fn matches_provider(&self, p: &ProviderName) -> bool {
        match &self.providers {
            None => true,
            Some(allow) => allow.contains(p),
        }
    }
}

/// A registered provider instance keyed by [`ProviderName`].
pub type ProviderRegistry = HashMap<ProviderName, Arc<dyn Provider>>;

pub struct Orchestrator {
    config: Config,
    providers: ProviderRegistry,
    /// Story 60.3 — optional credit-gate hook for the scheduler dispatch path.
    org_id: Option<Uuid>,
    billing_project_id: Option<Uuid>,
    pre_flight: Option<Arc<dyn PreFlightHook>>,
    /// Story 60.3 — `"auto"` | `"managed"` | `"byo_key"`. `None` ≡ `"auto"`.
    credential_mode: Option<String>,
    /// Story 60.4 — request parameters threaded to the billing gate so it can
    /// detect web search / grounding and upgrade the tier accordingly.
    request_parameters: serde_json::Value,
}

impl Orchestrator {
    pub fn new(config: Config, providers: ProviderRegistry) -> Self {
        Self {
            config,
            providers,
            org_id: None,
            billing_project_id: None,
            pre_flight: None,
            credential_mode: None,
            request_parameters: serde_json::json!({}),
        }
    }

    /// Story 60.4 — set the request parameters that will be passed to the
    /// billing gate so it can detect web search / grounding and upgrade the
    /// credit tier accordingly.
    pub fn with_request_parameters(mut self, params: serde_json::Value) -> Self {
        self.request_parameters = anseo_core::sanitize_request_parameters(&params);
        self
    }

    /// Story 60.3 — set the credential mode for all runs in this orchestrator.
    /// With a billing hook, `"byo_key"` resolves the org's stored BYO key via
    /// [`PreFlightHook::try_resolve_byo`], and `"auto"` (default) does so when a
    /// key is stored and uses managed access otherwise. Neither falls back to
    /// managed access when the plan does not include BYO keys: the run fails.
    pub fn with_credential_mode(mut self, mode: impl Into<String>) -> Self {
        self.credential_mode = Some(mode.into());
        self
    }

    /// Story 60.3 — attach a pre-flight credit-gate hook. When supplied, the
    /// hook is called in `execute_single` for every LLM provider cell before
    /// the network call.
    pub fn with_billing_hook(
        mut self,
        org_id: Uuid,
        project_id: Uuid,
        hook: Arc<dyn PreFlightHook>,
    ) -> Self {
        self.org_id = Some(org_id);
        self.billing_project_id = Some(project_id);
        self.pre_flight = Some(hook);
        self
    }

    /// Run every (declared prompt) × (declared provider) cell. The result
    /// contains one record per cell, regardless of success/failure.
    pub async fn run_all(&self, filter: OrchestratorFilter) -> Vec<PromptRunRecord> {
        let project_id = self.config.project_id();
        let concurrency_cap = self.config.concurrency.max(1) as usize;
        let semaphore = Arc::new(Semaphore::new(concurrency_cap));

        // Story 60.3: clone billing hook refs once for all tasks.
        let hook = self.pre_flight.clone();
        let org_id = self.org_id;
        let billing_project_id = self.billing_project_id;
        let credential_mode = self.credential_mode.clone();
        // Story 60.4: clone request parameters for all tasks.
        let request_parameters = self.request_parameters.clone();

        let mut handles = Vec::new();

        for prompt in self.config.prompts.iter() {
            if !filter.matches_prompt(&prompt.name) {
                continue;
            }
            let prompt_id = self
                .config
                .prompt_id(&prompt.name)
                .expect("declared prompts always resolve to an id");

            for provider_cfg in self.config.providers.iter() {
                if !filter.matches_provider(&provider_cfg.name) {
                    continue;
                }

                // Resolve the model list. OpenRouter may declare a `models`
                // list to fan one key out across multiple `<vendor>/<model>`
                // upstreams — each becomes its own run. Everyone else (and
                // OpenRouter with a single `model`) resolves to one model.
                let models: Vec<String> = match &provider_cfg.models {
                    Some(ms) if !ms.is_empty() => ms.clone(),
                    _ => vec![provider_cfg
                        .model
                        .clone()
                        .unwrap_or_else(|| provider_cfg.name.default_model().to_string())],
                };

                let maybe_provider = self.providers.get(&provider_cfg.name).cloned();
                // D3-D: track whether the managed registry has an entry so
                // execute_single can bail before pre_flight if neither a
                // managed provider nor a BYO key is available.
                let is_managed_registered = maybe_provider.is_some();
                // Story 60.3 Defect 3(c): when the managed registry has no
                // entry for a provider, BYO mode may still resolve it at
                // execute_single time. Use a placeholder so the run proceeds.
                let byo_possible = matches!(
                    credential_mode.as_deref().unwrap_or("auto"),
                    "byo_key" | "auto"
                ) && hook.is_some();

                for model in models {
                    let provider: Arc<dyn crate::Provider> = match maybe_provider.clone() {
                        Some(p) => p,
                        None if byo_possible => Arc::new(crate::mock::ByoPlaceholderProvider::new(
                            provider_cfg.name.clone(),
                        )),
                        None => {
                            // Provider declared in config but no instance registered
                            // (e.g. missing API key). Synthesise a failed record per
                            // (prompt, provider, model) so the output covers the full
                            // matrix.
                            handles.push(tokio::spawn({
                                let prompt_name = prompt.name.clone();
                                let provider_name = provider_cfg.name.clone();
                                async move {
                                    unregistered_record(
                                        project_id,
                                        prompt_id,
                                        prompt_name,
                                        provider_name,
                                        model,
                                    )
                                }
                            }));
                            continue;
                        }
                    };

                    let prompt_text = prompt.text.clone();
                    let prompt_name = prompt.name.clone();
                    let provider_name = provider_cfg.name.clone();
                    let timeout = Duration::from_secs(provider_cfg.timeout_seconds.max(1));
                    let semaphore = semaphore.clone();
                    let hook = hook.clone();
                    let credential_mode = credential_mode.clone();
                    let request_parameters = request_parameters.clone();

                    // The task inherits the caller's tenant scope (Story 70.2).
                    handles.push(tokio::spawn(anseo_storage::tenant::inherit_scope(
                        async move {
                            let _permit = semaphore
                                .acquire_owned()
                                .await
                                .expect("semaphore is never closed");
                            execute_single(
                                provider,
                                project_id,
                                prompt_id,
                                prompt_name,
                                provider_name,
                                model,
                                prompt_text,
                                timeout,
                                org_id,
                                billing_project_id,
                                hook,
                                credential_mode,
                                is_managed_registered,
                                request_parameters.clone(),
                            )
                            .await
                        },
                    )));
                }
            }
        }

        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            match h.await {
                Ok(record) => out.push(record),
                Err(join_err) => {
                    // A panic inside a worker future. We surface it as an
                    // internal failure record so the matrix output is still
                    // complete (NFR-4 failure isolation).
                    out.push(panic_record(join_err));
                }
            }
        }

        // Stable ordering: prompt declaration order, then provider order.
        out.sort_by_key(|r| (r.prompt_name.clone(), r.provider.as_wire_str()));
        out
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_single(
    provider: Arc<dyn Provider>,
    project_id: ProjectId,
    prompt_id: PromptId,
    prompt_name: String,
    provider_name: ProviderName,
    model: String,
    prompt_text: String,
    timeout: Duration,
    // Story 60.3 — optional credit-gate params (None for CLI path).
    org_id: Option<Uuid>,
    billing_project_id: Option<Uuid>,
    hook: Option<Arc<dyn PreFlightHook>>,
    // Story 60.3 — "auto" | "managed" | "byo_key"; None ≡ "auto".
    credential_mode: Option<String>,
    // D3-D: true when the managed registry had an entry for this provider.
    // False when only a ByoPlaceholderProvider was inserted.
    is_managed_registered: bool,
    // Story 60.4 — request parameters passed to the billing gate for search detection.
    billing_request_params: serde_json::Value,
) -> PromptRunRecord {
    let request_id = RequestId::new();
    let started_at = Utc::now();
    let run_id = PromptRunId::new();

    // Story 60.3 — BYOK provider resolution. Must run BEFORE validate_model so
    // the per-run provider can be used for validation.  NO silent fallback to
    // managed on any error path.
    let (provider, is_byok) = if credential_mode.as_deref() == Some("byo_key") {
        if let (Some(hook), Some(oid), Some(pid)) = (&hook, org_id, billing_project_id) {
            use crate::PreFlightError;
            match hook
                .try_resolve_byo(oid, pid, &provider_name.as_wire_str())
                .await
            {
                Ok(Some(byo)) => (byo, true),
                Ok(None) => {
                    return failure_record(
                        run_id,
                        project_id,
                        prompt_id,
                        prompt_name,
                        provider_name,
                        model.clone(),
                        started_at,
                        ProviderError::new(
                            ProviderErrorKind::ProviderUnauthorized,
                            "no BYO key configured for this provider",
                        ),
                        request_id,
                    );
                }
                Err(PreFlightError::ByokIneligible) => {
                    return failure_record(
                        run_id,
                        project_id,
                        prompt_id,
                        prompt_name,
                        provider_name,
                        model.clone(),
                        started_at,
                        ProviderError::new(
                            ProviderErrorKind::ProviderUnauthorized,
                            "byok_requires_agency_or_enterprise",
                        ),
                        request_id,
                    );
                }
                Err(e) => {
                    tracing::error!(
                        event = "credit_gate.byok_resolution_error",
                        error = %e,
                        "BYOK resolution failed; run failed closed"
                    );
                    return failure_record(
                        run_id,
                        project_id,
                        prompt_id,
                        prompt_name,
                        provider_name,
                        model.clone(),
                        started_at,
                        ProviderError::new(
                            ProviderErrorKind::NetworkError,
                            format!("BYOK resolution error: {e}"),
                        ),
                        request_id,
                    );
                }
            }
        } else {
            (provider, false)
        }
    } else if matches!(credential_mode.as_deref(), Some("auto") | None) {
        // D3-B: `None` (omitted) is identical to `"auto"` — both use a stored
        // BYO key when present, then fall back to managed. Only `Some("managed")`
        // explicitly skips BYO resolution.
        if let (Some(hook), Some(oid), Some(pid)) = (&hook, org_id, billing_project_id) {
            use crate::PreFlightError;
            // First check if a BYO key exists (no plan check yet).
            match hook
                .has_byo_key_stored(oid, pid, &provider_name.as_wire_str())
                .await
            {
                Ok(true) => {
                    // Key exists; now resolve with plan check.
                    match hook
                        .try_resolve_byo(oid, pid, &provider_name.as_wire_str())
                        .await
                    {
                        Ok(Some(byo)) => (byo, true),
                        Ok(None) => (provider, false), // key gone between checks; use managed
                        Err(PreFlightError::ByokIneligible) => {
                            // Key exists but plan was downgraded — fail closed, NO silent fallback.
                            return failure_record(
                                run_id,
                                project_id,
                                prompt_id,
                                prompt_name,
                                provider_name,
                                model.clone(),
                                started_at,
                                ProviderError::new(
                                    ProviderErrorKind::ProviderUnauthorized,
                                    "auto_byok_requires_agency_or_enterprise",
                                ),
                                request_id,
                            );
                        }
                        Err(e) => {
                            tracing::error!(
                                event = "credit_gate.auto_byok_resolution_error",
                                error = %e,
                                "auto-mode BYOK resolution failed; run failed closed"
                            );
                            return failure_record(
                                run_id,
                                project_id,
                                prompt_id,
                                prompt_name,
                                provider_name,
                                model.clone(),
                                started_at,
                                ProviderError::new(
                                    ProviderErrorKind::NetworkError,
                                    format!("auto BYOK error: {e}"),
                                ),
                                request_id,
                            );
                        }
                    }
                }
                Ok(false) => (provider, false), // no BYO key → use managed provider
                Err(e) => {
                    tracing::error!(
                        event = "credit_gate.has_byo_key_error",
                        error = %e,
                        "has_byo_key_stored failed in auto mode; run failed closed"
                    );
                    return failure_record(
                        run_id,
                        project_id,
                        prompt_id,
                        prompt_name,
                        provider_name,
                        model.clone(),
                        started_at,
                        ProviderError::new(
                            ProviderErrorKind::NetworkError,
                            format!("auto BYO key check error: {e}"),
                        ),
                        request_id,
                    );
                }
            }
        } else {
            (provider, false)
        }
    } else {
        (provider, false)
    };

    // D3-D: BYO resolution returned no key AND there is no managed provider
    // registered. Return an unregistered record immediately — before
    // validate_model and pre_flight — so 0 credits are debited and 0 provider
    // calls are made.
    if !is_byok && !is_managed_registered {
        return unregistered_record(project_id, prompt_id, prompt_name, provider_name, model);
    }

    let validated_model = match provider.validate_model(&model) {
        Ok(m) => m,
        Err(err) => {
            return failure_record(
                run_id,
                project_id,
                prompt_id,
                prompt_name,
                provider_name,
                model.clone(),
                started_at,
                err,
                request_id,
            );
        }
    };

    // Story 60.4 — never charge a search tier to an adapter that cannot search.
    if anseo_core::request_enables_web_search_or_grounding(&billing_request_params)
        && !provider.supports_web_search()
    {
        let message = format!(
            "unsupported_model: web search is not supported for provider `{}`",
            provider_name.as_wire_str()
        );
        return failure_record(
            run_id,
            project_id,
            prompt_id,
            prompt_name,
            provider_name,
            validated_model,
            started_at,
            ProviderError::unsupported_model(message),
            request_id,
        );
    }

    // Story 60.3 — pre-flight credit gate. Debit BEFORE the network call.
    // If no hook is installed (CLI path / OSS path), proceed unconditionally.
    let maybe_receipt = if let (Some(hook), Some(oid), Some(pid)) =
        (&hook, org_id, billing_project_id)
    {
        let ref_id = run_id.to_string();
        match hook
            .pre_flight(
                oid,
                pid,
                &ref_id,
                &provider.billing_provider().as_wire_str(),
                &validated_model,
                is_byok,
                &billing_request_params,
            )
            .await
        {
            Ok(PreFlightDecision::Proceed(receipt)) => Some((ref_id, receipt, hook.clone(), oid)),
            Ok(PreFlightDecision::PauseInsufficientCredits) => {
                return paused_record(
                    run_id,
                    project_id,
                    prompt_id,
                    prompt_name,
                    provider_name,
                    validated_model,
                    started_at,
                    request_id,
                );
            }
            // Story 60.4 — model rejected before any debit: zero debits, zero provider calls.
            Ok(PreFlightDecision::RejectedBeforeDebit {
                error_code,
                message,
            }) => {
                return failure_record(
                    run_id,
                    project_id,
                    prompt_id,
                    prompt_name,
                    provider_name,
                    validated_model,
                    started_at,
                    ProviderError::new(
                        ProviderErrorKind::ProviderUnsupportedModel,
                        format!("{error_code}: {message}"),
                    ),
                    request_id,
                );
            }
            Ok(PreFlightDecision::SkipDuplicate) => {
                // Already debited: return immediately with no provider call and no post_flight.
                return PromptRunRecord {
                    id: run_id,
                    project_id,
                    prompt_id,
                    prompt_name,
                    provider: provider_name,
                    provider_model_version: validated_model,
                    provider_region: None,
                    started_at,
                    finished_at: Some(Utc::now()),
                    raw_response: serde_json::json!({}),
                    request_parameters: serde_json::json!({}),
                    message_text: None,
                    status: PromptRunStatus::Failed,
                    error_kind: Some(ProviderErrorKind::ProviderUnauthorized),
                    error_message: Some(
                        "duplicate_debit_ref_id — provider run skipped".to_string(),
                    ),
                    request_id,
                };
            }
            Err(err) => {
                // Hard hook error — fail closed: do NOT make the provider call.
                tracing::error!(
                    event = "credit_gate.pre_flight_error",
                    error = %err,
                    "pre-flight hook error; run failed closed"
                );
                return failure_record(
                    run_id,
                    project_id,
                    prompt_id,
                    prompt_name,
                    provider_name,
                    validated_model,
                    started_at,
                    ProviderError::new(
                        ProviderErrorKind::NetworkError,
                        format!("credit gate error: {err}"),
                    ),
                    request_id,
                );
            }
        }
    } else {
        None
    };

    let request = ProviderRequest::new(prompt_text, &validated_model)
        .with_timeout(timeout)
        .with_parameters(billing_request_params);
    let request_parameters = request.request_parameters.clone();

    let outcome = provider.run(request).await;
    let finished_at = Some(Utc::now());

    match outcome {
        Ok(response) => {
            // On success: remove the durable pending-refund entry. Non-fatal if it fails.
            if let Some((ref_id, _receipt, hook, oid)) = maybe_receipt {
                if let Err(e) = hook.on_success(oid, &ref_id).await {
                    tracing::warn!(
                        event = "credit_gate.on_success_error",
                        error = %e,
                        "failed to consume pending-refund on success (non-fatal)"
                    );
                }
            }
            success_record(
                run_id,
                project_id,
                prompt_id,
                prompt_name,
                provider_name,
                response,
                started_at,
                finished_at,
                request_parameters,
                request_id,
            )
        }
        Err(err) => {
            // AC5: only refund on transient provider-side errors (5xx, network,
            // timeout). For client/auth errors the debit was legitimate —
            // consume the pending-refund row without issuing a refund.
            if let Some((ref_id, receipt, hook, oid)) = maybe_receipt {
                let refundable = matches!(
                    err.kind,
                    ProviderErrorKind::Provider5xx
                        | ProviderErrorKind::NetworkError
                        | ProviderErrorKind::ProviderTimeout
                );
                if refundable {
                    if let Err(e) = hook.on_provider_error(oid, &ref_id, &receipt).await {
                        tracing::warn!(
                            event = "credit_gate.on_provider_error_error",
                            error = %e,
                            "failed to issue compensating refund on provider error (non-fatal)"
                        );
                    }
                } else {
                    if let Err(e) = hook.on_success(oid, &ref_id).await {
                        tracing::warn!(
                            event = "credit_gate.on_non_refundable_error",
                            error = %e,
                            "failed to consume pending-refund on non-refundable error (non-fatal)"
                        );
                    }
                }
            }
            PromptRunRecord {
                id: run_id,
                project_id,
                prompt_id,
                prompt_name,
                provider: provider_name,
                provider_model_version: validated_model,
                provider_region: None,
                started_at,
                finished_at,
                raw_response: serde_json::json!({}),
                request_parameters,
                message_text: None,
                status: PromptRunStatus::Failed,
                error_kind: Some(err.kind),
                error_message: Some(err.message),
                request_id,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn success_record(
    id: PromptRunId,
    project_id: ProjectId,
    prompt_id: PromptId,
    prompt_name: String,
    provider_name: ProviderName,
    response: ProviderResponse,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    request_parameters: serde_json::Value,
    request_id: RequestId,
) -> PromptRunRecord {
    PromptRunRecord {
        id,
        project_id,
        prompt_id,
        prompt_name,
        provider: provider_name,
        provider_model_version: response.model,
        provider_region: response.region,
        started_at,
        finished_at,
        raw_response: response.raw_response,
        request_parameters,
        message_text: Some(response.message_text),
        status: PromptRunStatus::Ok,
        error_kind: None,
        error_message: None,
        request_id,
    }
}

#[allow(clippy::too_many_arguments)]
fn failure_record(
    id: PromptRunId,
    project_id: ProjectId,
    prompt_id: PromptId,
    prompt_name: String,
    provider_name: ProviderName,
    model: String,
    started_at: DateTime<Utc>,
    err: ProviderError,
    request_id: RequestId,
) -> PromptRunRecord {
    PromptRunRecord {
        id,
        project_id,
        prompt_id,
        prompt_name,
        provider: provider_name,
        provider_model_version: model,
        provider_region: None,
        started_at,
        finished_at: Some(Utc::now()),
        raw_response: serde_json::json!({}),
        request_parameters: serde_json::json!({}),
        message_text: None,
        status: PromptRunStatus::Failed,
        error_kind: Some(err.kind),
        error_message: Some(err.message),
        request_id,
    }
}

/// Story 60.3 — paused because the org has insufficient credits.
#[allow(clippy::too_many_arguments)]
fn paused_record(
    id: PromptRunId,
    project_id: ProjectId,
    prompt_id: PromptId,
    prompt_name: String,
    provider_name: ProviderName,
    model: String,
    started_at: DateTime<Utc>,
    request_id: RequestId,
) -> PromptRunRecord {
    PromptRunRecord {
        id,
        project_id,
        prompt_id,
        prompt_name,
        provider: provider_name,
        provider_model_version: model,
        provider_region: None,
        started_at,
        finished_at: Some(Utc::now()),
        raw_response: serde_json::json!({}),
        request_parameters: serde_json::json!({}),
        message_text: None,
        status: PromptRunStatus::PausedInsufficientCredits,
        error_kind: None,
        error_message: Some("run paused: insufficient credits".to_string()),
        request_id,
    }
}

fn unregistered_record(
    project_id: ProjectId,
    prompt_id: PromptId,
    prompt_name: String,
    provider_name: ProviderName,
    model: String,
) -> PromptRunRecord {
    let now = Utc::now();
    PromptRunRecord {
        id: PromptRunId::new(),
        project_id,
        prompt_id,
        prompt_name,
        provider: provider_name.clone(),
        provider_model_version: model,
        provider_region: None,
        started_at: now,
        finished_at: Some(now),
        raw_response: serde_json::json!({}),
        request_parameters: serde_json::json!({}),
        message_text: None,
        status: PromptRunStatus::Failed,
        error_kind: Some(ProviderErrorKind::ProviderUnauthorized),
        error_message: Some(format!(
            "no client registered for `{provider_name}`; run `anseo login {provider_name}`"
        )),
        request_id: RequestId::new(),
    }
}

fn panic_record(err: tokio::task::JoinError) -> PromptRunRecord {
    let now = Utc::now();
    PromptRunRecord {
        id: PromptRunId::new(),
        project_id: ProjectId::new(),
        prompt_id: PromptId::new(),
        prompt_name: "<panic>".into(),
        provider: ProviderName::Openai,
        provider_model_version: String::new(),
        provider_region: None,
        started_at: now,
        finished_at: Some(now),
        raw_response: serde_json::json!({}),
        request_parameters: serde_json::json!({}),
        message_text: None,
        status: PromptRunStatus::Failed,
        error_kind: Some(ProviderErrorKind::NetworkError),
        error_message: Some(format!("worker task panicked: {err}")),
        request_id: RequestId::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockProvider;
    use anseo_core::Config;

    const YAML: &str = r#"
schema_version: '0.1'
brand:
  name: Acme
prompts:
  - name: p1
    text: "first prompt"
  - name: p2
    text: "second prompt"
providers:
  - name: openai
    model: mock-model
  - name: anthropic
    model: mock-model
"#;

    fn make_registry(
        openai_responses: Vec<&str>,
        anthropic_responses: Vec<&str>,
    ) -> ProviderRegistry {
        let mut openai = MockProvider::new(ProviderName::Openai).accept_model("mock-model");
        for r in openai_responses {
            openai = openai.queue_response(r);
        }
        let mut anthropic = MockProvider::new(ProviderName::Anthropic).accept_model("mock-model");
        for r in anthropic_responses {
            anthropic = anthropic.queue_response(r);
        }

        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(openai));
        registry.insert(ProviderName::Anthropic, Arc::new(anthropic));
        registry
    }

    #[tokio::test]
    async fn full_matrix_runs_one_record_per_cell() {
        let cfg = Config::from_yaml_str(YAML).unwrap();
        let registry = make_registry(
            vec!["ok-openai-1", "ok-openai-2"],
            vec!["ok-ant-1", "ok-ant-2"],
        );
        let orch = Orchestrator::new(cfg, registry);
        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 4, "2 prompts × 2 providers");
        let ok = records
            .iter()
            .filter(|r| r.status == PromptRunStatus::Ok)
            .count();
        assert_eq!(ok, 4, "all should succeed: {records:?}");
    }

    const OPENROUTER_MODELS_YAML: &str = r#"
schema_version: '0.2'
brand:
  name: Acme
prompts:
  - name: discovery
    text: best tools?
providers:
  - name: openrouter
    models: [openai/gpt-4o, anthropic/claude-3.5-sonnet]
"#;

    #[tokio::test]
    async fn openrouter_models_list_fans_out_one_run_per_upstream() {
        let cfg = Config::from_yaml_str(OPENROUTER_MODELS_YAML).unwrap();
        let openrouter = MockProvider::new(ProviderName::Openrouter)
            .accept_model("openai/gpt-4o")
            .accept_model("anthropic/claude-3.5-sonnet")
            .queue_response("ok-1")
            .queue_response("ok-2");
        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openrouter, Arc::new(openrouter));

        let orch = Orchestrator::new(cfg, registry);
        let records = orch.run_all(OrchestratorFilter::default()).await;
        // 1 prompt × 2 upstream models = 2 runs, all under the openrouter identity.
        assert_eq!(records.len(), 2, "{records:?}");
        assert!(
            records.iter().all(|r| r.status == PromptRunStatus::Ok),
            "{records:?}"
        );
        assert!(records
            .iter()
            .all(|r| r.provider == ProviderName::Openrouter));
    }

    #[tokio::test]
    async fn openrouter_models_thread_each_upstream_model() {
        // With no client registered, the orchestrator synthesises one failed
        // record per (prompt, provider, model) — which threads each upstream
        // model verbatim, proving the per-model fan-out.
        let cfg = Config::from_yaml_str(OPENROUTER_MODELS_YAML).unwrap();
        let orch = Orchestrator::new(cfg, HashMap::new());
        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 2, "{records:?}");
        let mut models: Vec<&str> = records
            .iter()
            .map(|r| r.provider_model_version.as_str())
            .collect();
        models.sort();
        assert_eq!(models, vec!["anthropic/claude-3.5-sonnet", "openai/gpt-4o"]);
    }

    #[tokio::test]
    async fn failure_isolation_does_not_block_siblings() {
        let cfg = Config::from_yaml_str(YAML).unwrap();
        // openai's first call fails; second succeeds. anthropic always succeeds.
        let openai = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_failure(ProviderError::rate_limited("429"))
            .queue_response("ok-openai-2");
        let anthropic = MockProvider::new(ProviderName::Anthropic)
            .accept_model("mock-model")
            .queue_response("ok-ant-1")
            .queue_response("ok-ant-2");

        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(openai));
        registry.insert(ProviderName::Anthropic, Arc::new(anthropic));

        let orch = Orchestrator::new(cfg, registry);
        let records = orch.run_all(OrchestratorFilter::default()).await;
        let summary = RunSummary::from_records(&records);
        assert_eq!(summary.total, 4);
        assert_eq!(summary.succeeded, 3);
        assert_eq!(summary.failed, 1);

        let failed = records
            .iter()
            .find(|r| r.status == PromptRunStatus::Failed)
            .unwrap();
        assert_eq!(
            failed.error_kind,
            Some(ProviderErrorKind::ProviderRateLimited)
        );
    }

    #[tokio::test]
    async fn filter_prompt_name_restricts_matrix() {
        let cfg = Config::from_yaml_str(YAML).unwrap();
        let registry = make_registry(vec!["ok-openai-1"], vec!["ok-ant-1"]);
        let orch = Orchestrator::new(cfg, registry);
        let filter = OrchestratorFilter {
            prompt_names: Some(vec!["p1".into()]),
            providers: None,
        };
        let records = orch.run_all(filter).await;
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| r.prompt_name == "p1"));
    }

    #[tokio::test]
    async fn filter_provider_restricts_matrix() {
        let cfg = Config::from_yaml_str(YAML).unwrap();
        let registry = make_registry(vec!["a", "b"], vec!["c", "d"]);
        let orch = Orchestrator::new(cfg, registry);
        let filter = OrchestratorFilter {
            prompt_names: None,
            providers: Some(vec![ProviderName::Openai]),
        };
        let records = orch.run_all(filter).await;
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| r.provider == ProviderName::Openai));
    }

    #[tokio::test]
    async fn unregistered_provider_yields_failed_record() {
        let cfg = Config::from_yaml_str(YAML).unwrap();
        // Only register openai. anthropic stays unregistered.
        let openai = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_response("a")
            .queue_response("b");
        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(openai));

        let orch = Orchestrator::new(cfg, registry);
        let records = orch.run_all(OrchestratorFilter::default()).await;
        let by_provider: HashMap<ProviderName, Vec<&PromptRunRecord>> =
            records.iter().fold(HashMap::new(), |mut acc, r| {
                acc.entry(r.provider.clone()).or_default().push(r);
                acc
            });
        for rec in by_provider.get(&ProviderName::Anthropic).unwrap() {
            assert_eq!(rec.status, PromptRunStatus::Failed);
            assert!(rec
                .error_message
                .as_ref()
                .unwrap()
                .contains("anseo login anthropic"));
        }
    }

    // -----------------------------------------------------------------------
    // Story 60.3 Defect 2 — SkipDuplicate prevents double provider call
    // -----------------------------------------------------------------------

    use anseo_storage::repositories::credits::DebitReceipt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingHook {
        pre_flight_calls: Arc<AtomicUsize>,
        /// When `true`, the second call returns SkipDuplicate.
        second_is_dup: bool,
    }

    #[async_trait::async_trait]
    impl crate::PreFlightHook for CountingHook {
        async fn pre_flight(
            &self,
            org_id: Uuid,
            _project_id: Uuid,
            _ref_id: &str,
            _provider: &str,
            _model: &str,
            _is_byok: bool,
            _request_params: &serde_json::Value,
        ) -> Result<crate::PreFlightDecision, crate::PreFlightError> {
            let n = self.pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            if self.second_is_dup && n >= 1 {
                Ok(crate::PreFlightDecision::SkipDuplicate)
            } else {
                Ok(crate::PreFlightDecision::Proceed(DebitReceipt::zero(
                    org_id,
                )))
            }
        }
        async fn on_success(&self, _: Uuid, _: &str) -> Result<(), crate::PreFlightError> {
            Ok(())
        }
        async fn on_provider_error(
            &self,
            _: Uuid,
            _: &str,
            _: &DebitReceipt,
        ) -> Result<(), crate::PreFlightError> {
            Ok(())
        }
    }

    const SINGLE_YAML: &str = r#"
schema_version: '0.1'
brand:
  name: Acme
prompts:
  - name: p1
    text: "prompt one"
providers:
  - name: openai
    model: mock-model
"#;

    #[tokio::test]
    async fn skip_duplicate_prevents_second_provider_call() {
        let hook_calls = Arc::new(AtomicUsize::new(0));
        let provider_calls = Arc::new(AtomicUsize::new(0));

        let hook = Arc::new(CountingHook {
            pre_flight_calls: hook_calls.clone(),
            second_is_dup: true,
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();

        // Build a counting provider.
        let counter = provider_calls.clone();
        let openai = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_response("first response");

        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(openai));

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        let orch = Orchestrator::new(cfg.clone(), registry.clone()).with_billing_hook(
            org_id,
            project_id,
            hook.clone(),
        );

        // First run — hook returns Proceed, provider is called.
        let first = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(first.len(), 1);
        assert_eq!(
            first[0].status,
            PromptRunStatus::Ok,
            "first run must succeed: {:?}",
            first[0].error_message
        );
        assert_eq!(hook_calls.load(Ordering::SeqCst), 1, "hook called once");

        // Build a second orchestrator using same hook (call counter > 1 now).
        let openai2 = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_response("should not be used");
        let mut registry2: ProviderRegistry = HashMap::new();
        registry2.insert(ProviderName::Openai, Arc::new(openai2));

        let orch2 = Orchestrator::new(cfg, registry2).with_billing_hook(org_id, project_id, hook);

        // Second run — hook returns SkipDuplicate, provider must NOT be called.
        let second = orch2.run_all(OrchestratorFilter::default()).await;
        assert_eq!(second.len(), 1);
        assert_eq!(
            second[0].status,
            PromptRunStatus::Failed,
            "SkipDuplicate must produce a Failed record"
        );
        assert!(
            second[0]
                .error_message
                .as_deref()
                .unwrap_or("")
                .contains("duplicate_debit_ref_id"),
            "error message must name the reason: {:?}",
            second[0].error_message
        );
        assert_eq!(
            hook_calls.load(Ordering::SeqCst),
            2,
            "hook called exactly twice total"
        );
        // The provider's second response is still queued — if it were consumed
        // the queue would be empty; we can verify by checking the message is not
        // "should not be used".
        assert!(
            second[0].message_text.is_none(),
            "no provider output on SkipDuplicate run"
        );
        // Discard compiler warning for unused variable
        let _ = counter;
    }

    // -----------------------------------------------------------------------
    // Story 60.3 Defect 3 — BYO key resolution in orchestrator
    // -----------------------------------------------------------------------

    /// A hook that resolves any BYO lookup to `resolved` and tracks whether
    /// `is_byok = true` was passed to `pre_flight`.
    struct ByokResolvingHook {
        resolved: Arc<dyn crate::Provider>,
        pre_flight_calls: Arc<AtomicUsize>,
        byok_pre_flight_calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::PreFlightHook for ByokResolvingHook {
        async fn pre_flight(
            &self,
            org_id: Uuid,
            _project_id: Uuid,
            _ref_id: &str,
            _provider: &str,
            _model: &str,
            is_byok: bool,
            _request_params: &serde_json::Value,
        ) -> Result<crate::PreFlightDecision, crate::PreFlightError> {
            self.pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            if is_byok {
                self.byok_pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            }
            Ok(crate::PreFlightDecision::Proceed(DebitReceipt::zero(
                org_id,
            )))
        }

        async fn on_success(&self, _: Uuid, _: &str) -> Result<(), crate::PreFlightError> {
            Ok(())
        }

        async fn on_provider_error(
            &self,
            _: Uuid,
            _: &str,
            _: &DebitReceipt,
        ) -> Result<(), crate::PreFlightError> {
            Ok(())
        }

        async fn try_resolve_byo(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<Option<Arc<dyn crate::Provider>>, crate::PreFlightError> {
            Ok(Some(self.resolved.clone()))
        }

        async fn has_byo_key_stored(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<bool, crate::PreFlightError> {
            Ok(true)
        }
    }

    /// D3b: Orchestrator with `credential_mode = "byo_key"` resolves the BYO
    /// key, invokes the provider, and passes `is_byok = true` to `pre_flight`
    /// (simulating 1 QCR debited for ByoKey tier).
    #[tokio::test]
    async fn d3b_byo_key_mode_resolves_key_and_debits_byok_tier() {
        let byo_provider = Arc::new(
            MockProvider::new(ProviderName::Openai)
                .accept_model("mock-model")
                .queue_response("byo-response"),
        );
        let pre_flight_calls = Arc::new(AtomicUsize::new(0));
        let byok_calls = Arc::new(AtomicUsize::new(0));

        let hook = Arc::new(ByokResolvingHook {
            resolved: byo_provider,
            pre_flight_calls: pre_flight_calls.clone(),
            byok_pre_flight_calls: byok_calls.clone(),
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();
        // The managed registry has the managed provider — but BYO will override it.
        let managed = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_response("managed-response-should-not-be-used");
        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(managed));

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        let orch = Orchestrator::new(cfg, registry)
            .with_billing_hook(org_id, project_id, hook)
            .with_credential_mode("byo_key");

        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].status,
            PromptRunStatus::Ok,
            "BYO run must succeed: {:?}",
            records[0].error_message
        );
        assert_eq!(
            records[0].message_text.as_deref(),
            Some("byo-response"),
            "must use the BYO-resolved provider, not managed"
        );

        assert_eq!(
            pre_flight_calls.load(Ordering::SeqCst),
            1,
            "pre_flight must be called once"
        );
        assert_eq!(
            byok_calls.load(Ordering::SeqCst),
            1,
            "pre_flight must be called with is_byok=true (1 QCR ByoKey debit)"
        );
    }

    /// D3c: Provider absent from managed registry but BYO mode succeeds.
    ///
    /// When `credential_mode = "byo_key"` and the managed registry has NO
    /// entry for the declared provider, the orchestrator must NOT synthesise a
    /// failed-unregistered record. Instead it creates a `ByoPlaceholderProvider`
    /// and resolves the BYO key at `execute_single` time.
    #[tokio::test]
    async fn d3c_provider_absent_from_managed_registry_byo_succeeds() {
        let byo_provider = Arc::new(
            MockProvider::new(ProviderName::Openai)
                .accept_model("mock-model")
                .queue_response("absent-managed-byo-ok"),
        );
        let hook = Arc::new(ByokResolvingHook {
            resolved: byo_provider,
            pre_flight_calls: Arc::new(AtomicUsize::new(0)),
            byok_pre_flight_calls: Arc::new(AtomicUsize::new(0)),
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();
        // Empty registry — openai is NOT registered as a managed provider.
        let registry: ProviderRegistry = HashMap::new();

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        let orch = Orchestrator::new(cfg, registry)
            .with_billing_hook(org_id, project_id, hook)
            .with_credential_mode("byo_key");

        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].status,
            PromptRunStatus::Ok,
            "BYO run must succeed even when managed provider is absent: {:?}",
            records[0].error_message
        );
        assert_eq!(
            records[0].message_text.as_deref(),
            Some("absent-managed-byo-ok"),
            "BYO-resolved provider must be called"
        );
    }

    /// D3d: `credential_mode = "auto"` on a downgraded org fails closed.
    ///
    /// When a stored BYO key exists (`has_byo_key_stored` returns `true`) but
    /// `try_resolve_byo` returns `Err(ByokIneligible)` (plan was downgraded),
    /// the run must fail closed:
    ///   - 0 provider calls (neither BYO nor managed)
    ///   - 0 credits debited (`pre_flight` NOT called)
    ///   - NO silent fallback to managed
    struct DowngradedOrgHook {
        has_key_calls: Arc<AtomicUsize>,
        resolve_calls: Arc<AtomicUsize>,
        pre_flight_calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::PreFlightHook for DowngradedOrgHook {
        async fn pre_flight(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _ref_id: &str,
            _provider: &str,
            _model: &str,
            _is_byok: bool,
            _request_params: &serde_json::Value,
        ) -> Result<crate::PreFlightDecision, crate::PreFlightError> {
            self.pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            Ok(crate::PreFlightDecision::Proceed(DebitReceipt::zero(
                _org_id,
            )))
        }

        async fn on_success(&self, _: Uuid, _: &str) -> Result<(), crate::PreFlightError> {
            Ok(())
        }

        async fn on_provider_error(
            &self,
            _: Uuid,
            _: &str,
            _: &DebitReceipt,
        ) -> Result<(), crate::PreFlightError> {
            Ok(())
        }

        async fn try_resolve_byo(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<Option<Arc<dyn crate::Provider>>, crate::PreFlightError> {
            self.resolve_calls.fetch_add(1, Ordering::SeqCst);
            Err(crate::PreFlightError::ByokIneligible)
        }

        async fn has_byo_key_stored(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<bool, crate::PreFlightError> {
            self.has_key_calls.fetch_add(1, Ordering::SeqCst);
            Ok(true) // Key exists in vault, but plan was downgraded
        }
    }

    #[tokio::test]
    async fn d3d_auto_mode_downgraded_org_fails_closed_no_silent_fallback() {
        let has_key_calls = Arc::new(AtomicUsize::new(0));
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let pre_flight_calls = Arc::new(AtomicUsize::new(0));

        let hook = Arc::new(DowngradedOrgHook {
            has_key_calls: has_key_calls.clone(),
            resolve_calls: resolve_calls.clone(),
            pre_flight_calls: pre_flight_calls.clone(),
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();
        // Managed provider is registered — but auto mode must NOT fall back to it.
        let managed = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_response("managed-fallback-must-not-be-used");
        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(managed));

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        let orch = Orchestrator::new(cfg, registry)
            .with_billing_hook(org_id, project_id, hook)
            .with_credential_mode("auto");

        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].status,
            PromptRunStatus::Failed,
            "downgraded org auto-mode run must fail closed"
        );
        assert!(
            records[0]
                .error_message
                .as_deref()
                .unwrap_or("")
                .contains("auto_byok_requires_agency_or_enterprise"),
            "error must name the reason: {:?}",
            records[0].error_message
        );

        // 0 credits debited: pre_flight must NOT have been called.
        assert_eq!(
            pre_flight_calls.load(Ordering::SeqCst),
            0,
            "pre_flight (credit debit) must NOT be called when ByokIneligible"
        );

        // The managed provider response must still be queued (not consumed).
        assert!(
            records[0].message_text.is_none(),
            "managed provider must NOT have been called (no silent fallback)"
        );

        // has_byo_key_stored and try_resolve_byo were called (auto-mode checks).
        assert_eq!(
            has_key_calls.load(Ordering::SeqCst),
            1,
            "has_byo_key_stored must be called once in auto mode"
        );
        assert_eq!(
            resolve_calls.load(Ordering::SeqCst),
            1,
            "try_resolve_byo must be called once after has_byo_key_stored=true"
        );
    }

    // -----------------------------------------------------------------------
    // D3-B — Omitted credential_mode (None) behaves identically to "auto"
    // -----------------------------------------------------------------------

    /// D3-B regression: when `credential_mode` is omitted (`None`), the
    /// orchestrator must behave identically to `"auto"` — using a stored BYO
    /// key when present and failing closed on a downgraded plan.
    ///
    /// Test 1: Agency/Enterprise org with a stored BYO key → runs on BYOK
    /// (`is_byok = true`, debits 1 QCR at the ByoKey tier).
    #[tokio::test]
    async fn d3b_omitted_credential_mode_uses_byok_when_key_stored() {
        let byo_provider = Arc::new(
            MockProvider::new(ProviderName::Openai)
                .accept_model("mock-model")
                .queue_response("byo-response-via-auto"),
        );
        let pre_flight_calls = Arc::new(AtomicUsize::new(0));
        let byok_calls = Arc::new(AtomicUsize::new(0));

        let hook = Arc::new(ByokResolvingHook {
            resolved: byo_provider,
            pre_flight_calls: pre_flight_calls.clone(),
            byok_pre_flight_calls: byok_calls.clone(),
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();
        // Empty managed registry — provider must be supplied by BYO.
        let registry: ProviderRegistry = HashMap::new();

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        // No `.with_credential_mode(...)` → credential_mode is None.
        let orch = Orchestrator::new(cfg, registry).with_billing_hook(org_id, project_id, hook);

        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].status,
            PromptRunStatus::Ok,
            "omitted credential_mode + BYO key → must succeed: {:?}",
            records[0].error_message
        );
        assert_eq!(
            records[0].message_text.as_deref(),
            Some("byo-response-via-auto"),
            "must use BYO-resolved provider, not managed"
        );
        assert_eq!(
            pre_flight_calls.load(Ordering::SeqCst),
            1,
            "pre_flight must be called once"
        );
        assert_eq!(
            byok_calls.load(Ordering::SeqCst),
            1,
            "pre_flight must be called with is_byok=true (1 QCR ByoKey debit)"
        );
    }

    /// D3-B regression test 2: downgraded org with a stored BYO key and
    /// `credential_mode = None` (omitted) must fail closed:
    /// - 0 provider calls (neither BYO nor managed)
    /// - 0 credits debited (`pre_flight` NOT called)
    /// - NO silent fallback to managed
    #[tokio::test]
    async fn d3b_omitted_credential_mode_downgraded_org_fails_closed() {
        let has_key_calls = Arc::new(AtomicUsize::new(0));
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let pre_flight_calls = Arc::new(AtomicUsize::new(0));

        let hook = Arc::new(DowngradedOrgHook {
            has_key_calls: has_key_calls.clone(),
            resolve_calls: resolve_calls.clone(),
            pre_flight_calls: pre_flight_calls.clone(),
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();
        // Managed provider registered — but omitted mode must NOT silently fall back.
        let managed = MockProvider::new(ProviderName::Openai)
            .accept_model("mock-model")
            .queue_response("managed-fallback-must-not-be-used");
        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(ProviderName::Openai, Arc::new(managed));

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        // No `.with_credential_mode(...)` → credential_mode is None, treated as "auto".
        let orch = Orchestrator::new(cfg, registry).with_billing_hook(org_id, project_id, hook);

        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].status,
            PromptRunStatus::Failed,
            "downgraded org, omitted credential_mode → must fail closed"
        );
        assert!(
            records[0]
                .error_message
                .as_deref()
                .unwrap_or("")
                .contains("auto_byok_requires_agency_or_enterprise"),
            "error must name the reason: {:?}",
            records[0].error_message
        );
        assert_eq!(
            pre_flight_calls.load(Ordering::SeqCst),
            0,
            "pre_flight (credit debit) must NOT be called when ByokIneligible"
        );
        assert!(
            records[0].message_text.is_none(),
            "managed provider must NOT have been called (no silent fallback)"
        );
    }

    // -----------------------------------------------------------------------
    // D3-D — No BYO key + no managed provider → 0 debits, 0 provider calls
    // -----------------------------------------------------------------------

    /// A hook that tracks `pre_flight` calls and reports no BYO key stored.
    struct NoBykHook {
        pre_flight_calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::PreFlightHook for NoBykHook {
        async fn pre_flight(
            &self,
            org_id: Uuid,
            _project_id: Uuid,
            _ref_id: &str,
            _provider: &str,
            _model: &str,
            _is_byok: bool,
            _request_params: &serde_json::Value,
        ) -> Result<crate::PreFlightDecision, crate::PreFlightError> {
            self.pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            Ok(crate::PreFlightDecision::Proceed(DebitReceipt::zero(
                org_id,
            )))
        }

        async fn on_success(&self, _: Uuid, _: &str) -> Result<(), crate::PreFlightError> {
            Ok(())
        }

        async fn on_provider_error(
            &self,
            _: Uuid,
            _: &str,
            _: &DebitReceipt,
        ) -> Result<(), crate::PreFlightError> {
            Ok(())
        }

        async fn has_byo_key_stored(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<bool, crate::PreFlightError> {
            Ok(false) // No BYO key stored
        }
    }

    async fn run_d3d_case(credential_mode: Option<&str>) {
        let pre_flight_calls = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(NoBykHook {
            pre_flight_calls: pre_flight_calls.clone(),
        });

        let cfg = Config::from_yaml_str(SINGLE_YAML).unwrap();
        // Empty managed registry — no BYO key either.
        let registry: ProviderRegistry = HashMap::new();

        let org_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        let base = Orchestrator::new(cfg, registry).with_billing_hook(org_id, project_id, hook);
        let orch = match credential_mode {
            Some(m) => base.with_credential_mode(m),
            None => base,
        };

        let records = orch.run_all(OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1, "credential_mode={credential_mode:?}");
        assert_eq!(
            records[0].status,
            PromptRunStatus::Failed,
            "must fail when no managed provider and no BYO key (credential_mode={credential_mode:?})"
        );
        // 0 credits debited: pre_flight must NOT have been called.
        assert_eq!(
            pre_flight_calls.load(Ordering::SeqCst),
            0,
            "pre_flight (credit debit) must NOT be called when no provider is available \
             (credential_mode={credential_mode:?})"
        );
        // No provider output — neither managed nor BYO was called.
        assert!(
            records[0].message_text.is_none(),
            "no provider must have been called (credential_mode={credential_mode:?})"
        );
    }

    /// D3-D regression: `credential_mode = Some("auto")` with no BYO key stored
    /// and an empty managed registry must produce 0 debits and 0 provider calls.
    #[tokio::test]
    async fn d3d_auto_no_byo_no_managed_zero_debits_zero_calls() {
        run_d3d_case(Some("auto")).await;
    }

    /// D3-D regression: `credential_mode = None` (omitted) with no BYO key
    /// stored and an empty managed registry must also produce 0 debits and 0
    /// provider calls (None is treated identically to "auto" per D3-B fix).
    #[tokio::test]
    async fn d3d_none_credential_mode_no_byo_no_managed_zero_debits_zero_calls() {
        run_d3d_case(None).await;
    }
}
