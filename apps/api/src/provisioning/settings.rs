//! Configuration and per-process state of the provisioning endpoint.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::turnstile::Turnstile;
use super::workos_api::WorkosApi;
use super::{ClientIpPolicy, SelfServeSwitch};
use crate::middleware::rate_limit::RateLimitStore;

pub const DEFAULT_TURNSTILE_SITEVERIFY_URL: &str =
    "https://challenges.cloudflare.com/turnstile/v0/siteverify";

/// Provisioning attempts per WorkOS user: a burst of 5, then one a minute.
const USER_ATTEMPTS: (u32, f64) = (5, 1.0 / 60.0);
/// Provisioning attempts per client address: a burst of 20, then one a minute.
const IP_ATTEMPTS: (u32, f64) = (20, 1.0 / 60.0);
/// Replays by a user who already has a workspace.
const USER_REPLAYS: (u32, f64) = (60, 1.0);
const IP_REPLAYS: (u32, f64) = (300, 5.0);

/// Buckets idle this long have refilled completely and can be dropped.
const BUCKET_TTL: Duration = Duration::from_secs(60 * 60);

/// How long a call to WorkOS or to Turnstile Siteverify may take.
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// What an enabled deployment supplies.
pub struct ProvisioningConfig {
    /// `WORKOS_API_BASE_URL`.
    pub workos_api_base_url: String,
    /// `WORKOS_API_KEY`.
    pub workos_api_key: String,
    /// `TURNSTILE_SITEVERIFY_URL`.
    pub turnstile_siteverify_url: String,
    /// `TURNSTILE_SECRET_KEY`.
    pub turnstile_secret_key: String,
    pub client_ip: ClientIpPolicy,
    /// The time limit of each call to WorkOS and to Turnstile Siteverify.
    /// A deployment always gets [`DEFAULT_HTTP_TIMEOUT`]: no environment
    /// variable sets it. It is a field so that a test which holds a WorkOS
    /// call back can set a limit above its own hold.
    pub http_timeout: Duration,
}

struct Limiter {
    user: RateLimitStore,
    ip: RateLimitStore,
}

impl Limiter {
    fn new(user: (u32, f64), ip: (u32, f64)) -> Self {
        Self {
            user: RateLimitStore::with_limits(user.0, user.1),
            ip: RateLimitStore::with_limits(ip.0, ip.1),
        }
    }

    /// Consume one attempt, or return the seconds to wait.
    fn check(&self, sub: &str, ip: Option<IpAddr>) -> Result<(), u64> {
        self.user.evict_stale(BUCKET_TTL);
        self.ip.evict_stale(BUCKET_TTL);
        let user = bucket_key(sub.as_bytes());
        let ip = ip.map(|ip| match ip {
            IpAddr::V4(v4) => bucket_key(&v4.octets()),
            // One IPv6 subscriber holds at least a /64.
            IpAddr::V6(v6) => bucket_key(&v6.octets()[..8]),
        });
        // Look before consuming, so a refused user does not drain the address
        // bucket others may share.
        let wait = self
            .user
            .retry_after(user)
            .max(ip.map_or(0, |ip| self.ip.retry_after(ip)));
        if wait > 0 {
            return Err(wait);
        }
        let (allowed, wait) = self.user.check(user);
        if !allowed {
            return Err(wait);
        }
        match ip.map(|ip| self.ip.check(ip)) {
            Some((false, wait)) => Err(wait),
            _ => Ok(()),
        }
    }
}

fn bucket_key(raw: &[u8]) -> Uuid {
    let digest = Sha256::digest(raw);
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    Uuid::from_bytes(key)
}

/// The clients of an enabled deployment.
pub(crate) struct Enabled {
    pub(crate) workos: WorkosApi,
    pub(crate) turnstile: Turnstile,
    pub(crate) client_ip: ClientIpPolicy,
    attempts: Limiter,
    replays: Limiter,
}

impl Enabled {
    /// `replay` marks a caller who already has a workspace.
    pub(crate) fn rate_limit(
        &self,
        replay: bool,
        sub: &str,
        ip: Option<IpAddr>,
    ) -> Result<(), u64> {
        if replay {
            self.replays.check(sub, ip)
        } else {
            self.attempts.check(sub, ip)
        }
    }
}

/// The provisioning endpoint's state. Disabled by default; holds secrets, so it
/// is deliberately not `Debug`.
#[derive(Clone, Default)]
pub struct Provisioning(Option<Arc<Enabled>>);

impl Provisioning {
    pub fn disabled() -> Self {
        Self::default()
    }

    pub fn enabled(config: ProvisioningConfig) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(config.http_timeout)
            // A redirect must not carry a secret somewhere else.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("cannot build the provisioning HTTP client: {e}"))?;
        Ok(Self(Some(Arc::new(Enabled {
            workos: WorkosApi::new(
                http.clone(),
                secure_url("WORKOS_API_BASE_URL", &config.workos_api_base_url)?,
                secret("WORKOS_API_KEY", config.workos_api_key)?,
            ),
            turnstile: Turnstile::new(
                http,
                secure_url("TURNSTILE_SITEVERIFY_URL", &config.turnstile_siteverify_url)?,
                secret("TURNSTILE_SECRET_KEY", config.turnstile_secret_key)?,
            ),
            client_ip: config.client_ip,
            attempts: Limiter::new(USER_ATTEMPTS, IP_ATTEMPTS),
            replays: Limiter::new(USER_REPLAYS, IP_REPLAYS),
        }))))
    }

    /// Read the settings of a WorkOS deployment. Nothing else is required
    /// while the switch is off.
    pub fn from_env(switch: SelfServeSwitch) -> Result<Self, String> {
        if switch == SelfServeSwitch::Off {
            return Ok(Self::disabled());
        }
        fn var(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        }
        let required = |name: &str| {
            var(name)
                .ok_or_else(|| format!("{name} is required when self-serve provisioning is on"))
        };
        Self::enabled(ProvisioningConfig {
            workos_api_base_url: var("WORKOS_API_BASE_URL")
                .unwrap_or_else(|| anseo_authn::workos::DEFAULT_WORKOS_API_BASE_URL.to_string()),
            workos_api_key: required("WORKOS_API_KEY")?,
            turnstile_siteverify_url: var("TURNSTILE_SITEVERIFY_URL")
                .unwrap_or_else(|| DEFAULT_TURNSTILE_SITEVERIFY_URL.to_string()),
            turnstile_secret_key: required("TURNSTILE_SECRET_KEY")?,
            client_ip: ClientIpPolicy::from_env()?,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
        })
    }

    /// The clients of an enabled deployment. Shared, so that work started
    /// by a request can go on when its handler is dropped.
    pub(crate) fn shared(&self) -> Option<Arc<Enabled>> {
        self.0.clone()
    }
}

fn secret(name: &str, value: String) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err(format!("{name} is empty"));
    }
    Ok(value)
}

/// Secrets travel over TLS, except on loopback.
fn secure_url(name: &str, raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|_| format!("{name} is not a URL"))?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() == "https" || (url.scheme() == "http" && loopback) {
        Ok(url)
    } else {
        Err(format!("{name} must use https"))
    }
}
