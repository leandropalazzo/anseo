//! Story 57.2 — open-core access-policy seam.
//!
//! Provides the public boundary types for caller resolution and access decisions:
//!
//! * [`CallerContext`] — resolved org and operator identity for a request.
//! * [`Decision`] — the outcome of a policy check.
//! * [`AccessPolicy`] — async trait; OSS default is [`AllowAll`].
//! * [`CallerResolver`] — async trait; OSS default is [`NoCaller`].
//! * [`caps`] — slug constants corresponding to every capability in the RBAC matrix.
//!
//! # Wiring guide
//!
//! OSS deployments use the defaults ([`AllowAll`], [`NoCaller`]) wired by
//! `AppState::new`. Composed deployments replace them via
//! `AppState::with_policy` and `AppState::with_caller_resolver`.
//!
//! # 503 invariant
//!
//! [`Decision::Unavailable`] always maps to `503 service_unavailable` in every
//! call site (`check_authz`, `ensure_brand_visible`). It is never silently
//! converted to 403 or 200.

use uuid::Uuid;

use crate::ids::ProjectId;

/// Resolved caller identity for the current request.
///
/// Set by `populate_caller` using the [`CallerResolver`] and read by
/// `check_authz` / `ensure_brand_visible`. When absent from request
/// extensions, the enforcement middleware treats the request as a
/// single-tenant API-key call and skips RBAC.
#[derive(Debug, Clone, Copy)]
pub struct CallerContext {
    pub org_id: Uuid,
    pub operator_id: Option<Uuid>,
}

/// Outcome of an [`AccessPolicy`] check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The caller is permitted. `role` carries the resolved role slug (e.g.
    /// `"admin"`) when the policy resolved one; `None` for policies that allow
    /// without a role (e.g. [`AllowAll`]).
    Allow { role: Option<String> },
    /// The caller is not permitted. `detail` is a human-readable reason
    /// included in the `403 auth_forbidden` response body.
    Deny { detail: String },
    /// A transient failure occurred (e.g. the role-lookup query failed).
    /// Maps to `503 service_unavailable`, never to 403 or 200.
    Unavailable,
}

/// Authentication scope passed to [`CallerResolver::resolve`].
#[derive(Debug, Clone, Copy)]
pub enum AuthScope {
    /// Project API-key auth — carries the resolved project id.
    Project(ProjectId),
    /// Operator-key auth (single global credential).
    Operator,
}

/// Error returned by [`CallerResolver::resolve`] on a transient failure.
/// Maps to `503 service_unavailable` in `populate_caller`.
#[derive(Debug)]
pub struct ResolveError;

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("caller resolution failed")
    }
}

impl std::error::Error for ResolveError {}

/// Async authorization policy. Implementations must be `Send + Sync` because
/// they live inside `Arc<dyn AccessPolicy>` in `AppState`.
///
/// The OSS default is [`AllowAll`] (lookup-free; every call returns
/// `Allow { role: None }`). The private overlay supplies a storage-backed
/// implementation.
#[async_trait::async_trait]
pub trait AccessPolicy: Send + Sync {
    /// Check whether the caller described by `ctx` may perform `capability`.
    ///
    /// `capability` is a slug from the [`caps`] module (e.g. `caps::ORG_READ`).
    ///
    /// Returns [`Decision::Unavailable`] on any transient lookup failure; the
    /// call site maps this to `503 service_unavailable`.
    async fn authorize(&self, ctx: &CallerContext, capability: &str) -> Decision;

    /// Check whether the caller described by `ctx` may access the brand
    /// identified by `brand_id`.
    ///
    /// Takes over the three lookups that `ensure_brand_visible` performed
    /// inline: project-org membership, role lookup, and brand-grant lookup.
    ///
    /// Returns [`Decision::Unavailable`] on any transient lookup failure.
    async fn can_access_brand(&self, ctx: &CallerContext, brand_id: Uuid) -> Decision;
}

/// Allow-all OSS default.
///
/// Returns `Allow { role: None }` for every request without any database
/// access. Wired into `AppState` by default; composed deployments replace it
/// with a storage-backed policy via `AppState::with_policy`.
pub struct AllowAll;

#[async_trait::async_trait]
impl AccessPolicy for AllowAll {
    async fn authorize(&self, _ctx: &CallerContext, _capability: &str) -> Decision {
        Decision::Allow { role: None }
    }

    async fn can_access_brand(&self, _ctx: &CallerContext, _brand_id: Uuid) -> Decision {
        Decision::Allow { role: None }
    }
}

/// Resolves a [`CallerContext`] from an authenticated request. Implementations
/// must be `Send + Sync`.
///
/// The OSS default is [`NoCaller`] (always returns `Ok(None)`). The private
/// overlay supplies a resolver backed by org-membership state.
#[async_trait::async_trait]
pub trait CallerResolver: Send + Sync {
    /// Attempt to resolve caller identity for the authenticated request.
    ///
    /// Returns `Ok(None)` when no caller context is available (single-tenant
    /// API-key mode). Returns `Ok(Some(ctx))` when a caller is identified.
    /// Returns `Err(ResolveError)` on a transient failure, which
    /// `populate_caller` maps to `503`.
    async fn resolve(
        &self,
        scope: &AuthScope,
        parts: &http::request::Parts,
    ) -> Result<Option<CallerContext>, ResolveError>;
}

/// No-caller OSS default.
///
/// Always returns `Ok(None)`, meaning no [`CallerContext`] is ever inserted
/// into request extensions. With `AllowAll` as the policy, this keeps the
/// existing "no context → allow" behaviour by construction.
pub struct NoCaller;

#[async_trait::async_trait]
impl CallerResolver for NoCaller {
    async fn resolve(
        &self,
        _scope: &AuthScope,
        _parts: &http::request::Parts,
    ) -> Result<Option<CallerContext>, ResolveError> {
        Ok(None)
    }
}

/// Capability slug constants for the RBAC matrix.
///
/// These string values are the cross-boundary identifiers passed to
/// [`AccessPolicy::authorize`] and stored in [`RequiredCapability`] extensions.
/// They correspond 1-to-1 with the `Capability` variants in `crates/authz`.
pub mod caps {
    pub const ORG_READ: &str = "org_read";
    pub const ORG_UPDATE: &str = "org_update";
    pub const ORG_DELETE: &str = "org_delete";
    pub const ORG_MFA_POLICY_SET: &str = "org_mfa_policy_set";

    pub const MEMBER_LIST: &str = "member_list";
    pub const MEMBER_INVITE: &str = "member_invite";
    pub const MEMBER_DEACTIVATE: &str = "member_deactivate";
    pub const MEMBER_ROLE_ASSIGN: &str = "member_role_assign";

    pub const BILLING_READ: &str = "billing_read";
    pub const BILLING_UPDATE: &str = "billing_update";
    pub const BILLING_PORTAL_ACCESS: &str = "billing_portal_access";

    pub const PROJECT_CREATE: &str = "project_create";
    pub const PROJECT_READ: &str = "project_read";
    pub const PROJECT_UPDATE: &str = "project_update";
    pub const PROJECT_DELETE: &str = "project_delete";
    pub const PROJECT_ARCHIVE: &str = "project_archive";

    pub const BRAND_CREATE: &str = "brand_create";
    pub const BRAND_READ: &str = "brand_read";
    pub const BRAND_UPDATE: &str = "brand_update";
    pub const BRAND_DELETE: &str = "brand_delete";

    pub const PROMPT_CREATE: &str = "prompt_create";
    pub const PROMPT_READ: &str = "prompt_read";
    pub const PROMPT_UPDATE: &str = "prompt_update";
    pub const PROMPT_DELETE: &str = "prompt_delete";
    pub const RUN_CREATE: &str = "run_create";
    pub const RUN_READ: &str = "run_read";

    pub const API_KEY_CREATE: &str = "api_key_create";
    pub const API_KEY_REVOKE: &str = "api_key_revoke";
    pub const API_KEY_LIST: &str = "api_key_list";

    pub const WEBHOOK_CREATE: &str = "webhook_create";
    pub const WEBHOOK_UPDATE: &str = "webhook_update";
    pub const WEBHOOK_DELETE: &str = "webhook_delete";
    pub const WEBHOOK_READ: &str = "webhook_read";

    pub const AUDIT_READ: &str = "audit_read";
    pub const BRAND_GRANT_MANAGE: &str = "brand_grant_manage";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn allow_all_always_allows_without_db() {
        let policy = AllowAll;
        let ctx = CallerContext {
            org_id: Uuid::new_v4(),
            operator_id: Some(Uuid::new_v4()),
        };
        assert!(matches!(
            policy.authorize(&ctx, caps::ORG_READ).await,
            Decision::Allow { role: None }
        ));
        assert!(matches!(
            policy.can_access_brand(&ctx, Uuid::new_v4()).await,
            Decision::Allow { role: None }
        ));
    }

    #[tokio::test]
    async fn no_caller_always_returns_none() {
        let resolver = NoCaller;
        let ctx = CallerContext {
            org_id: Uuid::new_v4(),
            operator_id: None,
        };
        let scope = AuthScope::Project(ProjectId::new());
        let (parts, _body) = http::Request::new(()).into_parts();
        let result = resolver.resolve(&scope, &parts).await.unwrap();
        assert!(result.is_none());
        let _ = ctx; // suppress unused
    }

    #[test]
    fn caller_context_is_copy() {
        let ctx = CallerContext {
            org_id: Uuid::new_v4(),
            operator_id: Some(Uuid::new_v4()),
        };
        let _ = ctx; // Copy implicit
    }

    #[test]
    fn decision_deny_carries_detail() {
        let d = Decision::Deny {
            detail: "test".into(),
        };
        assert_eq!(
            d,
            Decision::Deny {
                detail: "test".into()
            }
        );
    }

    #[test]
    fn caps_are_non_empty_slugs() {
        for cap in [
            caps::ORG_READ,
            caps::BILLING_READ,
            caps::BRAND_GRANT_MANAGE,
            caps::AUDIT_READ,
        ] {
            assert!(!cap.is_empty());
            assert!(cap.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }
}
