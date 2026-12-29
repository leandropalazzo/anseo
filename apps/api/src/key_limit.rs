//! What a hosted project API key may reach (Story 70.3).
//!
//! The key's project travels in a task-local ([`anseo_storage::key_scope`]),
//! which a spawned task or a streamed body does not inherit. A hosted caller
//! with no operator is an API key whether or not the scope is still there, so a
//! lost scope limits it to nothing rather than to everything.

use anseo_core::access::CallerContext;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyLimit {
    /// A signed-in user, an operator or public request, or self-host.
    Unlimited,
    /// A hosted API key bound to this project.
    Project(Uuid),
    /// A hosted API key whose project scope is missing: nothing is allowed.
    Unbound,
}

impl KeyLimit {
    pub fn of(state: &AppState, caller: Option<CallerContext>) -> Self {
        match anseo_storage::key_scope::current() {
            Some(project) => Self::Project(project),
            None if state.auth_provider.is_workos()
                && caller.is_some_and(|c| c.operator_id.is_none()) =>
            {
                Self::Unbound
            }
            None => Self::Unlimited,
        }
    }

    pub fn is_limited(self) -> bool {
        self != Self::Unlimited
    }
}

/// Whether recipe parameters or dashboard filters name a domain. A domain is
/// owned by the organization, not by one project, so a hosted API key may not
/// select one.
pub fn names_domain(parameters: &Value) -> bool {
    parameters.get("domain").is_some_and(|v| !v.is_null())
}

/// The refusal for anything outside the key's project.
pub fn key_forbidden() -> Response {
    let detail = "this API key is limited to its own project";
    (
        StatusCode::FORBIDDEN,
        Json(json!({"error": "project_key_forbidden", "message": detail, "detail": detail})),
    )
        .into_response()
}
