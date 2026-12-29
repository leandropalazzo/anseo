//! Story 70.3 — the access policy of a hosted (WorkOS) deployment.
//!
//! Capabilities follow the caller's stored role through the slug form of the
//! role matrix ([`role_permits`]), which is tested against the matrix itself.
//! A caller without an `operator_id` is a project API key: it acts as
//! `operator` and may see only the project it is bound to.

use std::sync::Arc;

use anseo_core::access::{AccessPolicy, CallerContext, Decision};
use anseo_core::ProjectId;
use anseo_storage::Storage;
use async_trait::async_trait;
use ulid::Ulid;
use uuid::Uuid;

use crate::middleware::workos_auth::{is_known_role, role_permits};

fn deny(detail: impl Into<String>) -> Decision {
    Decision::Deny {
        detail: detail.into(),
    }
}

fn allow(role: &str) -> Decision {
    Decision::Allow {
        role: Some(role.to_string()),
    }
}

fn unavailable(error: impl std::fmt::Display, what: &str) -> Decision {
    tracing::error!(%error, "{what} lookup failed");
    Decision::Unavailable
}

fn project_id(brand_id: Uuid) -> ProjectId {
    ProjectId(Ulid::from_bytes(*brand_id.as_bytes()))
}

/// Brand access of a hosted API key: only its bound project, inside its
/// organization. A key without a binding sees nothing.
async fn key_brand_access(storage: &Storage, ctx: &CallerContext, brand_id: Uuid) -> Decision {
    let Some(key_project) = anseo_storage::key_scope::current() else {
        return deny("this API key is not bound to a project");
    };
    if brand_id != key_project {
        return deny("this API key is scoped to a different project");
    }
    match storage
        .identity()
        .project_in_org(ctx.org_id, project_id(brand_id))
        .await
    {
        Ok(true) => allow("operator"),
        Ok(false) => deny("brand not in caller's org"),
        Err(e) => unavailable(e, "project org"),
    }
}

/// The default policy when hosted.
pub struct HostedPolicy {
    storage: Arc<Storage>,
}

impl HostedPolicy {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }

    async fn role(&self, ctx: &CallerContext, operator_id: Uuid) -> Result<String, Decision> {
        match self
            .storage
            .orgs()
            .member_role(ctx.org_id, operator_id)
            .await
        {
            Ok(Some(role)) if is_known_role(&role) => Ok(role),
            Ok(Some(role)) => Err(deny(format!("unknown role: {role}"))),
            Ok(None) => Err(deny("not a member of this org")),
            Err(e) => Err(unavailable(e, "role")),
        }
    }
}

#[async_trait]
impl AccessPolicy for HostedPolicy {
    async fn authorize(&self, ctx: &CallerContext, capability: &str) -> Decision {
        let role = match ctx.operator_id {
            None => "operator".to_string(),
            Some(operator_id) => match self.role(ctx, operator_id).await {
                Ok(role) => role,
                Err(decision) => return decision,
            },
        };
        if role_permits(&role, capability) {
            allow(&role)
        } else {
            deny(format!(
                "role {role} is not permitted to perform {capability}"
            ))
        }
    }

    async fn can_access_brand(&self, ctx: &CallerContext, brand_id: Uuid) -> Decision {
        let Some(operator_id) = ctx.operator_id else {
            return key_brand_access(&self.storage, ctx, brand_id).await;
        };
        let project = project_id(brand_id);
        match self
            .storage
            .identity()
            .project_in_org(ctx.org_id, project)
            .await
        {
            Ok(true) => {}
            Ok(false) => return deny("brand not in caller's org"),
            Err(e) => return unavailable(e, "project org"),
        }
        let role = match self.role(ctx, operator_id).await {
            Ok(role) => role,
            Err(decision) => return decision,
        };
        match role.as_str() {
            "owner" | "admin" => allow(&role),
            "operator" | "viewer" => {
                match self
                    .storage
                    .orgs()
                    .has_brand_grant(ctx.org_id, operator_id, project)
                    .await
                {
                    Ok(true) => allow(&role),
                    Ok(false) => deny("no brand grant for this operator"),
                    Err(e) => unavailable(e, "brand grant"),
                }
            }
            _ => deny(format!("role {role} has no brand-data access")),
        }
    }
}

/// A policy chosen by the deployment, which when hosted can only narrow the
/// brand access of an API key.
pub struct KeyBoundPolicy {
    storage: Arc<Storage>,
    inner: Arc<dyn AccessPolicy>,
}

impl KeyBoundPolicy {
    pub fn new(storage: Arc<Storage>, inner: Arc<dyn AccessPolicy>) -> Self {
        Self { storage, inner }
    }
}

#[async_trait]
impl AccessPolicy for KeyBoundPolicy {
    async fn authorize(&self, ctx: &CallerContext, capability: &str) -> Decision {
        self.inner.authorize(ctx, capability).await
    }

    async fn can_access_brand(&self, ctx: &CallerContext, brand_id: Uuid) -> Decision {
        if ctx.operator_id.is_none() {
            let bound = key_brand_access(&self.storage, ctx, brand_id).await;
            if !matches!(bound, Decision::Allow { .. }) {
                return bound;
            }
        }
        self.inner.can_access_brand(ctx, brand_id).await
    }
}
