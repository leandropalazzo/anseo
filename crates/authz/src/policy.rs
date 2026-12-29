//! Story 57.2 — Storage-backed access policy (Pro-style implementation).
//!
//! [`StoragePolicy`] implements [`anseo_core::access::AccessPolicy`] with live
//! DB lookups from `operator_org_roles` and `brand_grants`. It lives here so
//! the same code that will move to the private overlay in story 57.6 is already
//! next to the RBAC matrix it depends on.
//!
//! The OSS binary wires [`anseo_core::access::AllowAll`] instead; this type is
//! only constructed by the composed deployment path (`AppState::with_policy`).
//!
//! # 503 invariant
//!
//! Every DB lookup failure returns [`anseo_core::access::Decision::Unavailable`],
//! which callers map to `503 service_unavailable`. It is never silently converted
//! to 403 or 200.

use std::sync::Arc;

use anseo_core::access::{AccessPolicy, CallerContext, Decision};
use anseo_core::ids::ProjectId;
use anseo_storage::Storage;
use async_trait::async_trait;
use ulid::Ulid;
use uuid::Uuid;

use crate::matrix::{is_allowed, Capability, Role};

/// Database-backed access policy.
///
/// Resolves the caller's role from `operator_org_roles` and applies the RBAC
/// matrix. Used by composed deployments; the OSS binary uses
/// [`anseo_core::access::AllowAll`] by default.
pub struct StoragePolicy {
    storage: Arc<Storage>,
    /// Refuse brand data to an API key that carries no project binding.
    hosted: bool,
}

impl StoragePolicy {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self {
            storage,
            hosted: false,
        }
    }

    /// The policy of a hosted deployment: a caller without an `operator_id`
    /// is a project API key and may see only the project it is bound to
    /// ([`anseo_storage::key_scope`]). An unbound one is refused.
    pub fn hosted(storage: Arc<Storage>) -> Self {
        Self {
            storage,
            hosted: true,
        }
    }

    /// Brand access for a caller without an `operator_id` (Story 70.3).
    async fn key_brand_access(&self, ctx: &CallerContext, brand_id: Uuid) -> Decision {
        let Some(key_project) = anseo_storage::key_scope::current() else {
            return if self.hosted {
                Decision::Deny {
                    detail: "this API key is not bound to a project".to_string(),
                }
            } else {
                Decision::Allow { role: None }
            };
        };
        if brand_id != key_project {
            return Decision::Deny {
                detail: "this API key is scoped to a different project".to_string(),
            };
        }
        let project_id = ProjectId(Ulid::from_bytes(*brand_id.as_bytes()));
        match self
            .storage
            .identity()
            .project_in_org(ctx.org_id, project_id)
            .await
        {
            Ok(true) => Decision::Allow {
                role: Some("operator".to_string()),
            },
            Ok(false) => Decision::Deny {
                detail: "brand not in caller's org".to_string(),
            },
            Err(e) => {
                tracing::error!(error = %e, "project org lookup failed");
                Decision::Unavailable
            }
        }
    }
}

#[async_trait]
impl AccessPolicy for StoragePolicy {
    async fn authorize(&self, ctx: &CallerContext, cap: &str) -> Decision {
        let Some(cap_enum) = Capability::from_slug(cap) else {
            return Decision::Deny {
                detail: format!("unknown capability: {cap}"),
            };
        };

        let Some(operator_id) = ctx.operator_id else {
            // API-key auth with no operator_id — treat as Operator role.
            if is_allowed(Role::Operator, cap_enum) {
                return Decision::Allow {
                    role: Some("operator".to_string()),
                };
            }
            return Decision::Deny {
                detail: format!("role operator is not permitted to perform {cap}"),
            };
        };

        let role_str = match resolve_role(&self.storage, operator_id, ctx.org_id).await {
            Ok(Some(r)) => r,
            Ok(None) => {
                return Decision::Deny {
                    detail: "not a member of this org".to_string(),
                }
            }
            Err(()) => return Decision::Unavailable,
        };

        let Some(role_enum) = Role::from_slug(&role_str) else {
            return Decision::Deny {
                detail: format!("unknown role: {role_str}"),
            };
        };

        if is_allowed(role_enum, cap_enum) {
            Decision::Allow {
                role: Some(role_str),
            }
        } else {
            Decision::Deny {
                detail: format!("role {role_str} is not permitted to perform {cap}"),
            }
        }
    }

    async fn can_access_brand(&self, ctx: &CallerContext, brand_id: Uuid) -> Decision {
        let Some(operator_id) = ctx.operator_id else {
            return self.key_brand_access(ctx, brand_id).await;
        };

        // Verify the brand belongs to the caller's org.
        // The lookup is scoped to the caller's org so it works under row
        // security, and names the org so it holds without it.
        let project_id = ProjectId(Ulid::from_bytes(*brand_id.as_bytes()));
        let in_org = match self
            .storage
            .identity()
            .project_in_org(ctx.org_id, project_id)
            .await
        {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(error = %e, "project org lookup failed");
                return Decision::Unavailable;
            }
        };

        if !in_org {
            return Decision::Deny {
                detail: "brand not in caller's org".to_string(),
            };
        }

        // Resolve the caller's role.
        let role_str = match resolve_role(&self.storage, operator_id, ctx.org_id).await {
            Ok(Some(r)) => r,
            Ok(None) => {
                return Decision::Deny {
                    detail: "not a member of this org".to_string(),
                }
            }
            Err(()) => return Decision::Unavailable,
        };

        // Owner and Admin bypass brand-grant checks; Operator and Viewer need a
        // live brand_grants row; Billing and unknown roles have no brand access.
        match role_str.as_str() {
            "owner" | "admin" => Decision::Allow {
                role: Some(role_str),
            },
            "operator" | "viewer" => {
                match self
                    .storage
                    .orgs()
                    .has_brand_grant(ctx.org_id, operator_id, project_id)
                    .await
                {
                    Ok(true) => Decision::Allow {
                        role: Some(role_str),
                    },
                    Ok(false) => Decision::Deny {
                        detail: "no brand grant for this operator".to_string(),
                    },
                    Err(e) => {
                        tracing::error!(error = %e, "brand grant lookup failed");
                        Decision::Unavailable
                    }
                }
            }
            _ => Decision::Deny {
                detail: format!("role {role_str} has no brand-data access"),
            },
        }
    }
}

/// Look up the caller's role in `operator_org_roles`.
/// Returns `Err(())` on DB failure — callers map this to
/// [`Decision::Unavailable`] (503, never 403).
async fn resolve_role(
    storage: &Storage,
    operator_id: Uuid,
    org_id: Uuid,
) -> Result<Option<String>, ()> {
    storage
        .orgs()
        .member_role(org_id, operator_id)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "authz role lookup failed");
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn storage_policy_returns_unavailable_when_pool_unreachable() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(100))
            .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__unreachable__")
            .expect("connect_lazy");
        let storage = Storage::from_pool(pool);
        let policy = StoragePolicy::new(Arc::new(storage));
        let ctx = CallerContext {
            org_id: Uuid::new_v4(),
            operator_id: Some(Uuid::new_v4()),
        };

        let decision = policy
            .authorize(&ctx, anseo_core::access::caps::ORG_READ)
            .await;
        assert!(
            matches!(decision, Decision::Unavailable),
            "StoragePolicy must return Unavailable when pool is unreachable, got {decision:?}"
        );

        let decision2 = policy.can_access_brand(&ctx, Uuid::new_v4()).await;
        assert!(
            matches!(decision2, Decision::Unavailable),
            "can_access_brand must return Unavailable when pool is unreachable, got {decision2:?}"
        );
    }
}
