//! Phase 2 axum middleware. Story 12.1 lands `auth`; webhook signing
//! (Story 12.4) and notification dispatch (Story 12.5) will add siblings.
//! Story 20.4 adds `org_guc` for request-scoped org context.

pub mod auth;
pub mod authz;
pub mod caller;
pub mod geo_gate;
pub mod hosted_policy;
pub mod org_guc;
pub mod rate_limit;
pub mod route_access;
pub mod workos_auth;
