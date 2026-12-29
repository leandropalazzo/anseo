//! Story 20.4 / 66.1 — request org context.
//!
//! `app.org` is never set at session level. Tenant requests run inside
//! [`anseo_storage::tenant::with_org`], which makes each statement's
//! transaction begin with `set_config('app.org', $1, true)`.

use std::collections::HashMap;

use axum::extract::{Path, Request};
use axum::middleware::Next;
use axum::response::Response;
use uuid::Uuid;

/// Re-export so callers that import from this module still compile.
pub use anseo_core::access::CallerContext;

/// Transitional alias — will be removed in story 57.14 when every call site
/// has been migrated to [`CallerContext`] directly.
pub type OrgContext = CallerContext;

/// Story 66.1 — run an operator-credential request under the tenant named by
/// its `:org_id` path segment, so row security admits that organization's rows
/// and no other. Routes without the segment pass through unscoped.
///
/// Layer it inside `require_operator_key`: the path is only trusted from the
/// operator credential.
pub async fn scope_to_path_org(
    params: Option<Path<HashMap<String, String>>>,
    request: Request,
    next: Next,
) -> Response {
    match params.and_then(|Path(p)| p.get("org_id").and_then(|id| Uuid::parse_str(id).ok())) {
        Some(org_id) => anseo_storage::tenant::with_org(org_id, next.run(request)).await,
        None => next.run(request).await,
    }
}
