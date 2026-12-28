//! Roadmap Epic 32 Story 4 — `audit` tool.
//!
//! Story 67.1: the audit runs in-process through `anseo_audit`, the same
//! engine and gate evaluation as `anseo audit` and `POST /v1/audit`, so it
//! works with no API, database, or project key. `persist: true` routes through
//! `POST /v1/audit` instead so the run is recorded.

use std::future::Future;
use std::time::Duration;

use super::{parse_schema, Tool};
use crate::error::McpToolError;
use crate::http_client::ApiClient;
use anseo_audit::{
    crawl_and_audit, evaluate_gate, AuditOptions, AuditReport, FailOn, FindingStatus,
};
use anseo_wire_schema::mcp::tools::{AuditFindingRecord, AuditInput, AuditOutput};
use tokio::runtime::{Handle, RuntimeFlavor};
use ulid::Ulid;

const INPUT_SCHEMA: &str =
    include_str!("../../../../crates/wire-schema/schemas/mcp/audit.input.json");

pub struct Audit;

fn make_upstream_err(msg: &str) -> McpToolError {
    McpToolError::Upstream(anseo_wire_schema::mcp::McpError {
        kind: anseo_wire_schema::mcp::McpErrorKind::InternalError,
        message: msg.to_string(),
        details: None,
        request_id: Ulid::new().to_string(),
        upstream: None,
    })
}

/// Drive `fut` to completion from the synchronous [`Tool::call`].
///
/// `block_in_place` panics on a current-thread runtime, so in that case (and
/// with no runtime at all) the future runs on its own thread and runtime.
#[allow(clippy::result_large_err)]
fn run_blocking<F>(fut: F) -> Result<F::Output, McpToolError>
where
    F: Future + Send,
    F::Output: Send,
{
    if let Ok(handle) = Handle::try_current() {
        if handle.runtime_flavor() == RuntimeFlavor::MultiThread {
            return Ok(tokio::task::block_in_place(|| handle.block_on(fut)));
        }
    }
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map(|rt| rt.block_on(fut))
            })
            .join()
    })
    .map_err(|_| make_upstream_err("audit task panicked"))?
    .map_err(|e| make_upstream_err(&format!("failed to start audit runtime: {e}")))
}

/// Default path: crawl and score inside this process.
#[allow(clippy::result_large_err)]
async fn audit_in_process(input: &AuditInput) -> Result<AuditReport, McpToolError> {
    // Same default and clamp as `POST /v1/audit`.
    let options = AuditOptions {
        max_pages: input.max_pages.map_or(25, |n| n as usize).clamp(1, 200),
        timeout: Duration::from_secs(10),
    };
    let report = crawl_and_audit(&input.target, options)
        .await
        .map_err(|e| make_upstream_err(&e.to_string()))?;

    if input.fail_on.is_empty() {
        return Ok(report);
    }
    let fail_on: Vec<FailOn> = input.fail_on.iter().map(|s| FailOn::parse(s)).collect();
    let gate = evaluate_gate(&report, &fail_on);
    Ok(report.with_gate(gate))
}

/// `persist: true` path: the API runs the audit and records it.
#[allow(clippy::result_large_err)]
async fn audit_via_api(input: &AuditInput, api: &ApiClient) -> Result<AuditReport, McpToolError> {
    let mut body = serde_json::json!({ "target": input.target });
    if let Some(max_pages) = input.max_pages {
        body["max_pages"] = serde_json::json!(max_pages);
    }
    if !input.fail_on.is_empty() {
        body["fail_on"] = serde_json::json!(input.fail_on);
    }

    let resp = api
        .post("/v1/audit")
        .json(&body)
        .send()
        .await
        .map_err(|e| make_upstream_err(&super::send_error_message(&e, api)))?;

    if !resp.status().is_success() {
        // Story 36.5: 404 from a project-scoped call → UnknownProject.
        if let Some(e) = super::map_project_not_found(resp.status(), api) {
            return Err(e);
        }
        return Err(make_upstream_err(&format!(
            "upstream /v1/audit returned {}",
            resp.status()
        )));
    }

    resp.json()
        .await
        .map_err(|e| make_upstream_err(&format!("failed to parse response: {e}")))
}

/// Flatten a report into the MCP shape: non-pass findings only.
fn to_output(report: AuditReport) -> AuditOutput {
    let pages_crawled = report.pages.len() as u32;
    let findings = report
        .pages
        .into_iter()
        .flat_map(|page| {
            let page_url = page.url;
            page.findings
                .into_iter()
                .filter(|f| f.is_violation())
                .map(move |f| AuditFindingRecord {
                    page_url: page_url.clone(),
                    rule_id: f.rule_id,
                    category: f.category.as_str().to_string(),
                    severity: f.severity.as_str().to_string(),
                    status: match f.status {
                        FindingStatus::Pass => "pass",
                        FindingStatus::Warn => "warn",
                        FindingStatus::Fail => "fail",
                    }
                    .to_string(),
                    message: f.message,
                })
        })
        .collect();

    AuditOutput {
        target: report.target,
        overall_score: report.overall_score,
        pages_crawled,
        findings,
        gate_passed: report.gate.map(|g| g.passed),
        trace_id: Ulid::new().to_string(),
    }
}

impl Tool for Audit {
    fn name(&self) -> &'static str {
        "audit"
    }

    fn description(&self) -> &'static str {
        "Crawl a URL/sitemap and score citation-readiness against open, in-tree heuristics (Identity, Extractability, Corroboration). Optionally apply CI-gate thresholds. Runs locally with no Anseo API or project key unless `persist` is true."
    }

    fn input_schema(&self) -> serde_json::Value {
        parse_schema(INPUT_SCHEMA)
    }

    #[allow(clippy::result_large_err)]
    fn call(
        &self,
        args: serde_json::Value,
        api: &ApiClient,
    ) -> Result<serde_json::Value, McpToolError> {
        let input = serde_json::from_value::<AuditInput>(args)
            .map_err(|e| make_upstream_err(&format!("invalid params: {e}")))?;

        let report = run_blocking(async {
            if input.persist {
                audit_via_api(&input, api).await
            } else {
                audit_in_process(&input).await
            }
        })??;

        serde_json::to_value(to_output(report))
            .map_err(|e| make_upstream_err(&format!("failed to serialize output: {e}")))
    }
}
