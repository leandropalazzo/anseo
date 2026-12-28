//! Story 22.2 — AuthZ enforcement middleware (single policy point).
//! Story 57.2 — Migrated to the `AccessPolicy` seam (async, slug-based).
//!
//! AC coverage:
//!   - AC-1: every privileged route calls `check_authz` (enforced by RequiredCapability)
//!   - AC-2: denial returns 403 `auth_forbidden` (JSON error envelope)
//!   - AC-3: `Unavailable` from the policy returns 503 `service_unavailable`
//!
//! Usage: wrap routes with `RequireCapability::layer(caps::X)` which inserts a
//! `RequiredCapability` extension; `check_authz` reads it and calls
//! `state.policy.authorize` with the caller's [`CallerContext`].
//!
//! Static grep-guard: `tests/authz_surface_coverage.rs` asserts that every
//! non-read-only v1 route either has `RequiredCapability` in the layer stack
//! or is explicitly documented as public (health, badge, OpenAPI schema).

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use anseo_core::access::{CallerContext, Decision};

use crate::AppState;

/// Extension injected by `RequireCapability::layer` — tells `check_authz`
/// which capability slug to enforce on the current route.
#[derive(Clone, Copy)]
pub struct RequiredCapability(pub &'static str);

/// Resolved caller role slug — stamped into extensions by `check_authz` when
/// the policy returns `Allow { role: Some(_) }`. Handlers that need the role
/// read this extension without a second lookup.
#[derive(Clone, Debug)]
pub struct CallerRoleSlug(pub String);

/// Middleware: calls the access policy and enforces the required capability.
///
/// Requires:
/// - [`CallerContext`] in extensions (populated by `populate_caller`)
/// - [`RequiredCapability`] in extensions (set by `RequireCapability::layer`)
///
/// When [`CallerContext`] is absent (self-host single-tenant mode), the check
/// is skipped and all capabilities are allowed — same behaviour as before the
/// seam, now by construction rather than by accident.
///
/// On deny: `403 auth_forbidden`.
/// On lookup failure (`Decision::Unavailable`): `503 service_unavailable`.
pub async fn check_authz(
    State(state): State<AppState>,
    mut request: Request<Body>,
    next: Next,
) -> Result<Response, Response> {
    // No required capability registered for this route → pass-through.
    let Some(&RequiredCapability(cap)) = request.extensions().get::<RequiredCapability>() else {
        return Ok(next.run(request).await);
    };

    // No CallerContext → self-host single-tenant mode → skip RBAC.
    let Some(ctx) = request.extensions().get::<CallerContext>().copied() else {
        return Ok(next.run(request).await);
    };

    match state.policy.authorize(&ctx, cap).await {
        Decision::Allow { role } => {
            if let Some(slug) = role {
                request.extensions_mut().insert(CallerRoleSlug(slug));
            }
            Ok(next.run(request).await)
        }
        Decision::Deny { detail } => Err(forbidden_response(&detail)),
        Decision::Unavailable => Err(service_unavailable_response("role lookup failed")),
    }
}

/// Programmatic capability check used by handlers that need to gate on a
/// capability without route-level `RequiredCapability` layering.
///
/// Returns `Ok(role_slug)` on allow, `Err(403)` on deny, `Err(503)` on
/// lookup failure.
pub async fn enforce_capability(
    state: &AppState,
    ctx: Option<CallerContext>,
    cap: &str,
) -> Result<Option<String>, Response> {
    let Some(ctx) = ctx else {
        return Ok(None);
    };
    match state.policy.authorize(&ctx, cap).await {
        Decision::Allow { role } => Ok(role),
        Decision::Deny { detail } => Err(forbidden_response(&detail)),
        Decision::Unavailable => Err(service_unavailable_response("role lookup failed")),
    }
}

fn forbidden_response(detail: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "error": "auth_forbidden",
            "message": detail,
            "detail": detail
        })),
    )
        .into_response()
}

fn service_unavailable_response(detail: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "error": "service_unavailable",
            "message": detail,
            "detail": detail
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_response_has_correct_shape() {
        let resp = forbidden_response("test detail");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn service_unavailable_response_has_correct_shape() {
        let resp = service_unavailable_response("lookup failed");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn caller_role_slug_is_clone() {
        let r = CallerRoleSlug("admin".to_string());
        let _ = r.clone();
    }
}
