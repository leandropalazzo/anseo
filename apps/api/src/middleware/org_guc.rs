//! Story 20.4 / 66.1 — request org context.
//!
//! `app.org` is never set at session level. Tenant requests run inside
//! [`anseo_storage::tenant::with_org`], which makes each statement's
//! transaction begin with `set_config('app.org', $1, true)`.

/// Re-export so callers that import from this module still compile.
pub use anseo_core::access::CallerContext;

/// Transitional alias — will be removed in story 57.14 when every call site
/// has been migrated to [`CallerContext`] directly.
pub type OrgContext = CallerContext;
