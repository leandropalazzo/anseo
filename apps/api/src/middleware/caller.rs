//! Story 57.2 — Caller resolution middleware.
//!
//! Runs after authentication (which stamps [`AuthenticatedProject`] or
//! [`AuthenticatedOperator`] into extensions) and before the authZ check.
//! Calls the [`CallerResolver`] with the detected auth scope to populate
//! [`CallerContext`] in request extensions for the downstream [`check_authz`]
//! middleware and route handlers.
//!
//! OSS default ([`NoCaller`]) always returns `Ok(None)`, keeping the
//! existing "no context → allow-all" behaviour.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use anseo_core::access::{AuthScope, CallerContext};

use crate::middleware::auth::{AuthenticatedOperator, AuthenticatedProject};
use crate::AppState;

/// Middleware: resolves a [`CallerContext`] via the configured
/// [`anseo_core::access::CallerResolver`] and stamps it into request extensions.
///
/// Auth scope is inferred from the extensions already stamped by the upstream
/// auth middleware:
/// - [`AuthenticatedProject`] → `AuthScope::Project(id)`
/// - [`AuthenticatedOperator`] → `AuthScope::Operator`
/// - Neither present → no scope; skip resolution (no `CallerContext` inserted)
///
/// On resolution error: `503 service_unavailable`.
/// On `Ok(None)` from the resolver: pass-through (no `CallerContext` inserted).
/// On `Ok(Some(ctx))`: inserts `CallerContext` into request extensions.
pub async fn populate_caller(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Result<Response, Response> {
    let scope = if let Some(AuthenticatedProject(pid)) =
        request.extensions().get::<AuthenticatedProject>().copied()
    {
        Some(AuthScope::Project(pid))
    } else if request
        .extensions()
        .get::<AuthenticatedOperator>()
        .is_some()
    {
        Some(AuthScope::Operator)
    } else {
        None
    };

    // An access token has already identified the caller (Story 66.1).
    let identified = request.extensions().get::<CallerContext>().is_some();
    let Some(scope) = scope.filter(|_| !identified) else {
        return Ok(next.run(request).await);
    };

    let (mut parts, body) = request.into_parts();

    let ctx: Option<CallerContext> = state
        .caller_resolver
        .resolve(&scope, &parts)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "caller resolution failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error": "service_unavailable", "message": "caller resolution failed", "detail": "caller resolution failed"})),
            )
                .into_response()
        })?;

    if let Some(ctx) = ctx {
        parts.extensions.insert(ctx);
    }

    Ok(next.run(Request::from_parts(parts, body)).await)
}
