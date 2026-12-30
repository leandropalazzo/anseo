//! Who may see a governed recipe's data. Authenticated paths take their
//! capabilities from this module before executing a recipe. Share links render
//! with the capabilities pinned when the link was created. Brand grants are a
//! separate check.

use anseo_analytics::semantic::{recipe_capabilities, Gate, Recipe};
use anseo_core::access::{CallerContext, Decision};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::key_limit::{key_forbidden, KeyLimit};
use crate::middleware::authz::enforce_capability;
use crate::AppState;

/// `403` unless the caller may run `recipe`. A recipe with no usable
/// protection is refused to everyone, including single-tenant API-key calls.
/// `503` when the capability lookup cannot be completed.
pub async fn enforce_recipe(
    state: &AppState,
    caller: Option<CallerContext>,
    recipe: &Recipe,
) -> Result<(), Response> {
    // An organization-wide recipe reaches beyond a hosted API key's project.
    if !recipe.brand_scoped && KeyLimit::of(state, caller).is_limited() {
        return Err(key_forbidden());
    }
    match recipe.gate() {
        Gate::Open => Ok(()),
        Gate::Requires { slug, .. } => enforce_capability(state, caller, slug).await.map(|_| ()),
        Gate::Closed => Err(forbidden("this recipe is not available to any role")),
    }
}

/// The declared recipe capabilities the caller holds, for
/// [`Recipe::permitted_by`]. Without a caller context (self-host
/// single-tenant) every capability is held. `503` when the policy cannot tell.
pub async fn granted_capabilities(
    state: &AppState,
    caller: Option<CallerContext>,
) -> Result<Vec<String>, Response> {
    let mut granted = Vec::new();
    for (declared, slug) in recipe_capabilities() {
        let decision = match caller {
            None => Decision::Allow { role: None },
            Some(ctx) => state.policy.authorize(&ctx, slug).await,
        };
        match decision {
            Decision::Allow { .. } => granted.push((*declared).to_string()),
            Decision::Deny { .. } => {}
            Decision::Unavailable => {
                return Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({
                        "error": "service_unavailable",
                        "message": "role lookup failed",
                        "detail": "role lookup failed"
                    })),
                )
                    .into_response())
            }
        }
    }
    Ok(granted)
}

/// The same envelope as a denied route capability.
pub fn forbidden(detail: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"error": "auth_forbidden", "message": detail, "detail": detail})),
    )
        .into_response()
}
