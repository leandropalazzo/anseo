//! Limits on the public share route.
//!
//! Each share link and each organization has its own token bucket, built on
//! [RateLimitStore]. Keys come from the resolved link, never from the
//! client's address, because every viewer may arrive through one proxy.
//! A render is admitted only when the link's concurrent-render cap, the link
//! bucket and the organization bucket all allow it; a refusal consumes none
//! of them.
//!
//! The defaults are provisional until the 30 December 2026 review.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::middleware::rate_limit::RateLimitStore;

pub const LINK_PER_MINUTE_ENV: &str = "ANSEO_SHARE_LINK_RENDERS_PER_MINUTE";
pub const ORG_PER_MINUTE_ENV: &str = "ANSEO_SHARE_ORG_RENDERS_PER_MINUTE";
pub const LINK_CONCURRENT_ENV: &str = "ANSEO_SHARE_LINK_CONCURRENT_RENDERS";

pub const DEFAULT_LINK_PER_MINUTE: u32 = 20;
pub const DEFAULT_ORG_PER_MINUTE: u32 = 60;
pub const DEFAULT_LINK_CONCURRENT: u32 = 4;

/// Ceiling on configured values, so a typo cannot disable the limit outright.
const MAX_LIMIT: u32 = 10_000;
const EVICT_EVERY: Duration = Duration::from_secs(60);
/// Longer than a full refill, so evicting never hands back spent tokens early.
const IDLE_TTL: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShareLimits {
    pub link_per_minute: u32,
    pub org_per_minute: u32,
    pub link_concurrent: u32,
}

impl Default for ShareLimits {
    fn default() -> Self {
        Self {
            link_per_minute: DEFAULT_LINK_PER_MINUTE,
            org_per_minute: DEFAULT_ORG_PER_MINUTE,
            link_concurrent: DEFAULT_LINK_CONCURRENT,
        }
    }
}

impl ShareLimits {
    /// Read the limits from the environment. An unset or invalid value keeps
    /// its default.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let read = |name: &str, default: u32| {
            let Some(raw) = get(name).filter(|v| !v.trim().is_empty()) else {
                return default;
            };
            match raw.trim().parse::<u32>() {
                Ok(value) if (1..=MAX_LIMIT).contains(&value) => value,
                _ => {
                    tracing::warn!(
                        event = "dashboards.share_limit_invalid",
                        variable = name,
                        default,
                        "ignoring an invalid share limit"
                    );
                    default
                }
            }
        };
        Self {
            link_per_minute: read(LINK_PER_MINUTE_ENV, DEFAULT_LINK_PER_MINUTE),
            org_per_minute: read(ORG_PER_MINUTE_ENV, DEFAULT_ORG_PER_MINUTE),
            link_concurrent: read(LINK_CONCURRENT_ENV, DEFAULT_LINK_CONCURRENT),
        }
    }
}

#[derive(Debug)]
struct Active {
    renders: HashMap<Uuid, u32>,
    last_evict: Instant,
}

#[derive(Debug, Clone)]
pub struct ShareRateLimiter {
    limits: ShareLimits,
    links: RateLimitStore,
    orgs: RateLimitStore,
    /// Also serializes admission across both stores.
    active: Arc<Mutex<Active>>,
}

impl Default for ShareRateLimiter {
    fn default() -> Self {
        Self::new(ShareLimits::default())
    }
}

impl ShareRateLimiter {
    pub fn new(limits: ShareLimits) -> Self {
        let per_minute = |n: u32| RateLimitStore::with_limits(n, f64::from(n) / 60.0);
        Self {
            limits,
            links: per_minute(limits.link_per_minute),
            orgs: per_minute(limits.org_per_minute),
            active: Arc::new(Mutex::new(Active {
                renders: HashMap::new(),
                last_evict: Instant::now(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Active> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admit one render, or return the seconds to wait.
    pub fn admit(&self, link: Uuid, org: Uuid) -> Result<ShareRenderPermit, u64> {
        let mut active = self.lock();
        if active.last_evict.elapsed() >= EVICT_EVERY {
            self.links.evict_stale(IDLE_TTL);
            self.orgs.evict_stale(IDLE_TTL);
            active.last_evict = Instant::now();
        }
        let running = active.renders.get(&link).copied().unwrap_or(0);
        if running >= self.limits.link_concurrent {
            return Err(1);
        }
        let wait = self.links.retry_after(link).max(self.orgs.retry_after(org));
        if wait > 0 {
            return Err(wait);
        }
        self.links.check(link);
        self.orgs.check(org);
        active.renders.insert(link, running + 1);
        Ok(ShareRenderPermit {
            limiter: self.clone(),
            link,
        })
    }
}

/// Holds a link's concurrent-render slot until dropped.
#[derive(Debug)]
pub struct ShareRenderPermit {
    limiter: ShareRateLimiter,
    link: Uuid,
}

impl Drop for ShareRenderPermit {
    fn drop(&mut self) {
        let mut active = self.limiter.lock();
        if let Some(running) = active.renders.get_mut(&self.link) {
            *running -= 1;
            if *running == 0 {
                active.renders.remove(&self.link);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limiter(link: u32, org: u32, concurrent: u32) -> ShareRateLimiter {
        ShareRateLimiter::new(ShareLimits {
            link_per_minute: link,
            org_per_minute: org,
            link_concurrent: concurrent,
        })
    }

    #[test]
    fn limits_come_from_the_environment_or_default() {
        assert_eq!(ShareLimits::from_lookup(|_| None), ShareLimits::default());
        let limits = ShareLimits::from_lookup(|name| match name {
            LINK_PER_MINUTE_ENV => Some("5".into()),
            ORG_PER_MINUTE_ENV => Some("0".into()),
            _ => Some("many".into()),
        });
        assert_eq!(limits.link_per_minute, 5);
        assert_eq!(limits.org_per_minute, DEFAULT_ORG_PER_MINUTE);
        assert_eq!(limits.link_concurrent, DEFAULT_LINK_CONCURRENT);
    }

    #[test]
    fn a_refusal_consumes_neither_bucket() {
        let (a, b, org) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let limiter = limiter(2, 3, 10);
        drop(limiter.admit(a, org).expect("a1"));
        drop(limiter.admit(a, org).expect("a2"));
        for _ in 0..5 {
            assert!(limiter.admit(a, org).is_err());
        }
        // The refusals did not spend the organization's last render.
        drop(limiter.admit(b, org).expect("b1"));
        assert!(limiter.admit(b, org).is_err());
        // Refused by the organization, link b kept its own render.
        drop(limiter.admit(b, Uuid::new_v4()).expect("b2"));
    }

    #[test]
    fn organizations_do_not_share_an_allowance() {
        let (org, other) = (Uuid::new_v4(), Uuid::new_v4());
        let limiter = limiter(5, 1, 10);
        drop(limiter.admit(Uuid::new_v4(), org).expect("first"));
        assert!(limiter.admit(Uuid::new_v4(), org).is_err());
        drop(limiter.admit(Uuid::new_v4(), other).expect("other org"));
    }

    #[test]
    fn concurrent_renders_are_capped_and_released() {
        let (a, org) = (Uuid::new_v4(), Uuid::new_v4());
        let limiter = limiter(2, 10, 1);
        let held = limiter.admit(a, org).expect("first");
        assert_eq!(limiter.admit(a, org).unwrap_err(), 1);
        drop(held);
        drop(limiter.admit(a, org).expect("second"));
        assert!(limiter.lock().renders.is_empty());
    }
}
