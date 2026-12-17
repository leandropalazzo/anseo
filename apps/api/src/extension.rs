//! Route extension seam (Story 57.1).
//!
//! A composing binary (for example a private overlay build) adds its own route
//! families to the public router through [`ApiExtension`] instead of editing
//! [`crate::router_with`]. Each method returns routes that are mounted inside
//! an existing layer stack, so extension routes inherit exactly the
//! authentication and middleware of the surface they join:
//!
//! * [`ApiExtension::public_routes`]: the unauthenticated `/v1` surface (no API
//!   key, no project guard).
//! * [`ApiExtension::tenant_routes`]: the project-scoped `/v1` surface
//!   (`require_api_key`, project-header guard, geo gate, capability check and
//!   per-org rate limit).
//! * [`ApiExtension::operator_admin_routes`]: the operator surface
//!   (`require_operator_key`: 503 when the operator key is not configured, 401
//!   when no key is presented, 403 for any other key).
//!
//! Paths are relative to `/v1`. Composition is runtime: the public crates never
//! name a composing crate, and there is no cargo feature for it.

use axum::Router;

use crate::AppState;

/// A set of route families contributed by a composing binary.
///
/// Every method defaults to an empty router, so an extension implements only
/// the surfaces it uses.
pub trait ApiExtension: Send + Sync {
    /// Routes mounted on the unauthenticated public `/v1` surface.
    fn public_routes(&self) -> Router<AppState> {
        Router::new()
    }

    /// Routes mounted on the project-scoped `/v1` surface (project API key).
    fn tenant_routes(&self) -> Router<AppState> {
        Router::new()
    }

    /// Routes mounted on the operator `/v1` surface (operator key).
    fn operator_admin_routes(&self) -> Router<AppState> {
        Router::new()
    }
}

/// Whether the router registers the legacy route families listed in
/// [`LEGACY_PRO_ROUTE_FAMILIES`].
///
/// Transitional: the public binary uses [`LegacyProSurface::Include`] (today's
/// route table, unchanged). A composing binary that serves these families from
/// its own extension uses [`LegacyProSurface::Exclude`] so the public
/// registrations are left out and its own registrations do not collide with
/// them. Removed by Story 57.14 together with the families themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LegacyProSurface {
    /// Register every public route family (the public binary's behaviour).
    #[default]
    Include,
    /// Leave out the families in [`LEGACY_PRO_ROUTE_FAMILIES`].
    Exclude,
}

/// Route families (module names under `apps/api/src/routes/`) left out by
/// [`LegacyProSurface::Exclude`]. Every registration of these modules is
/// skipped: `billing` (operator and public routers), `sso` (org and public
/// routers), `orgs`, `org_audit`, `org_branding`, `portal_grants`,
/// `impersonation` and the public `signup` router.
///
/// Removed by Story 57.14.
pub const LEGACY_PRO_ROUTE_FAMILIES: &[&str] = &[
    "billing",
    "sso",
    "orgs",
    "org_audit",
    "org_branding",
    "portal_grants",
    "impersonation",
    "signup",
];

impl LegacyProSurface {
    /// True when the route family named `family` is registered under this
    /// setting.
    pub fn includes(self, family: &str) -> bool {
        match self {
            LegacyProSurface::Include => true,
            LegacyProSurface::Exclude => !LEGACY_PRO_ROUTE_FAMILIES.contains(&family),
        }
    }
}

/// Merge `family`'s router into `router` unless `legacy` excludes it.
pub(crate) fn merge_family(
    router: Router<AppState>,
    legacy: LegacyProSurface,
    family: &str,
    build: impl FnOnce() -> Router<AppState>,
) -> Router<AppState> {
    if legacy.includes(family) {
        router.merge(build())
    } else {
        router
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_keeps_every_family() {
        for family in LEGACY_PRO_ROUTE_FAMILIES {
            assert!(LegacyProSurface::Include.includes(family));
        }
        assert!(LegacyProSurface::Include.includes("dsar"));
    }

    #[test]
    fn exclude_drops_only_listed_families() {
        for family in LEGACY_PRO_ROUTE_FAMILIES {
            assert!(!LegacyProSurface::Exclude.includes(family));
        }
        for kept in [
            "account",
            "dsar",
            "cost",
            "notifications",
            "bundle_import",
            "claims",
        ] {
            assert!(
                LegacyProSurface::Exclude.includes(kept),
                "{kept} must stay registered"
            );
        }
    }

    #[test]
    fn default_is_include() {
        assert_eq!(LegacyProSurface::default(), LegacyProSurface::Include);
    }
}
