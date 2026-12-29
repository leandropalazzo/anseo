//! Story 66.1 — WorkOS AuthKit access-token verification.
//!
//! Deliberately separate from [`crate::BearerTokenAuth`], whose behaviour is
//! unchanged. AuthKit access tokens differ from the generic OIDC shape:
//!
//! * only RS256 is accepted;
//! * there is no default `aud`; the token is bound by `client_id`;
//! * `org_id` is a WorkOS identifier (`org_…`), never an Anseo UUID;
//! * there is no MFA-completion claim, so none is read.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::Deserialize;

use crate::{AuthnError, JwksClient};

/// Maximum tolerated clock skew for `exp`, `nbf` and `iat`.
pub const CLOCK_SKEW_SECS: u64 = 60;

/// Default base of the WorkOS OpenID configuration documents.
pub const DEFAULT_WORKOS_API_BASE_URL: &str = "https://api.workos.com";

/// Claims of a verified WorkOS access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkOsClaims {
    /// WorkOS user id.
    pub sub: String,
    /// WorkOS session id.
    pub sid: String,
    /// WorkOS organization id, present when an organization is selected.
    pub org_id: Option<String>,
    /// Role slug of the selected membership.
    pub role: Option<String>,
}

#[derive(Deserialize)]
struct RawWorkOsClaims {
    sub: Option<String>,
    sid: Option<String>,
    iss: Option<String>,
    client_id: Option<String>,
    aud: Option<serde_json::Value>,
    iat: Option<u64>,
    org_id: Option<String>,
    role: Option<String>,
}

/// Verifier settings, normally read from the environment.
#[derive(Debug, Clone, Default)]
pub struct WorkOsConfig {
    /// `WORKOS_CLIENT_ID` (required).
    pub client_id: String,
    /// `WORKOS_ISSUER`; taken from discovery when unset.
    pub issuer: Option<String>,
    /// `WORKOS_JWKS_URL`; taken from discovery when unset.
    pub jwks_url: Option<String>,
    /// `WORKOS_AUDIENCE`; set only when a JWT template adds `aud`.
    pub audience: Option<String>,
    /// `WORKOS_API_BASE_URL`; override for tests.
    pub api_base_url: Option<String>,
}

impl WorkOsConfig {
    pub fn from_env() -> Result<Self, AuthnError> {
        fn var(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        }
        Ok(Self {
            client_id: var("WORKOS_CLIENT_ID")
                .ok_or_else(|| AuthnError::Config("WORKOS_CLIENT_ID is not set".into()))?,
            issuer: var("WORKOS_ISSUER"),
            jwks_url: var("WORKOS_JWKS_URL"),
            audience: var("WORKOS_AUDIENCE"),
            api_base_url: var("WORKOS_API_BASE_URL"),
        })
    }

    /// The OpenID configuration document for this application.
    pub fn discovery_url(&self) -> String {
        let base = self
            .api_base_url
            .as_deref()
            .unwrap_or(DEFAULT_WORKOS_API_BASE_URL)
            .trim_end_matches('/');
        format!(
            "{base}/user_management/{}/.well-known/openid-configuration",
            self.client_id
        )
    }
}

#[derive(Deserialize)]
struct OpenIdConfiguration {
    issuer: String,
    jwks_uri: String,
}

/// Signing keys and discovery must travel over TLS, except on loopback.
fn require_secure_url(url: &str) -> Result<(), AuthnError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| AuthnError::Config(format!("`{url}` is not a URL")))?;
    let loopback = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback) {
        Ok(())
    } else {
        Err(AuthnError::Config(format!("`{url}` must use https")))
    }
}

async fn discover(url: &str) -> Result<OpenIdConfiguration, AuthnError> {
    require_secure_url(url)?;
    let fetch_error = |e: reqwest::Error| AuthnError::JwksFetch(e.to_string());
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(fetch_error)?
        .get(url)
        .send()
        .await
        .map_err(fetch_error)?
        .error_for_status()
        .map_err(fetch_error)?
        .json()
        .await
        .map_err(fetch_error)
}

/// Minimum interval between JWKS refreshes forced by an unknown `kid`, or
/// retried after a failed load. The `kid` is attacker-controlled, so without
/// this every forged token would cost one request to the identity provider.
pub const UNKNOWN_KID_REFRESH_COOLDOWN: Duration = Duration::from_secs(60);

/// Verifies WorkOS AuthKit access tokens against the published JWKS.
pub struct WorkOsTokenVerifier {
    jwks: JwksClient,
    /// When a refresh that counts against the cooldown last started. The lock
    /// also makes concurrent refreshes single-flight.
    forced_refresh: Arc<tokio::sync::Mutex<Option<Instant>>>,
    loaded: Arc<AtomicBool>,
    issuer: String,
    client_id: String,
    audience: Option<String>,
}

impl WorkOsTokenVerifier {
    /// Resolve the JWKS URL and issuer (from discovery for whichever is not
    /// configured) and build the verifier.
    pub async fn from_config(config: WorkOsConfig) -> Result<Self, AuthnError> {
        let (jwks_url, issuer) = match (&config.jwks_url, &config.issuer) {
            (Some(jwks), Some(issuer)) => (jwks.clone(), issuer.clone()),
            (jwks, issuer) => {
                let doc = discover(&config.discovery_url()).await?;
                (
                    jwks.clone().unwrap_or(doc.jwks_uri),
                    issuer.clone().unwrap_or(doc.issuer),
                )
            }
        };
        require_secure_url(&jwks_url)?;
        Ok(Self {
            jwks: JwksClient::new(jwks_url),
            forced_refresh: Arc::new(tokio::sync::Mutex::new(None)),
            loaded: Arc::new(AtomicBool::new(false)),
            issuer,
            client_id: config.client_id,
            audience: config.audience,
        })
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Verify a raw JWT (no `Bearer ` prefix).
    ///
    /// An unknown `kid` refreshes the JWKS at most once before the token is
    /// rejected, and no more often than [`UNKNOWN_KID_REFRESH_COOLDOWN`].
    pub async fn verify(&self, token: &str) -> Result<WorkOsClaims, AuthnError> {
        let kid = header_kid(token)?;
        let key = match self.jwks.decoding_key(Some(&kid))? {
            Some(key) => key,
            None => self.refreshed_key(&kid).await?,
        };

        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = CLOCK_SKEW_SECS;
        validation.validate_exp = true;
        validation.validate_nbf = true;
        // `aud` is absent by default; it is checked below when present.
        validation.validate_aud = false;
        validation.set_issuer(&[&self.issuer]);
        validation.set_required_spec_claims(&["exp", "iss"]);

        let claims = decode::<RawWorkOsClaims>(token, &key, &validation)
            .map_err(|e| {
                use jsonwebtoken::errors::ErrorKind;
                match e.kind() {
                    ErrorKind::ExpiredSignature => AuthnError::Expired,
                    ErrorKind::ImmatureSignature => AuthnError::NotYetValid,
                    ErrorKind::InvalidIssuer => AuthnError::WrongIssuer,
                    ErrorKind::InvalidSignature => AuthnError::InvalidSignature,
                    _ => AuthnError::Malformed(e.to_string()),
                }
            })?
            .claims;
        self.check_claims(claims)
    }

    async fn refreshed_key(&self, kid: &str) -> Result<DecodingKey, AuthnError> {
        let unknown = || AuthnError::NoMatchingKey(Some(kid.to_string()));
        let mut forced = Arc::clone(&self.forced_refresh).lock_owned().await;
        // Another request may have refreshed while this one waited.
        if let Some(key) = self.jwks.decoding_key(Some(kid))? {
            return Ok(key);
        }
        let loaded = self.loaded.load(Ordering::Acquire);
        if forced.is_some_and(|at| at.elapsed() < UNKNOWN_KID_REFRESH_COOLDOWN) {
            return Err(if loaded {
                unknown()
            } else {
                AuthnError::JwksFetch("no signing keys loaded; retrying after cooldown".into())
            });
        }
        // Stamped before the fetch so a failing provider is limited too.
        *forced = Some(Instant::now());
        // The refresh runs on its own task and keeps the lock, so a caller that
        // goes away mid-fetch neither abandons the load nor frees the cooldown.
        let jwks = self.jwks.clone();
        let loaded_flag = Arc::clone(&self.loaded);
        let wanted = kid.to_string();
        tokio::spawn(async move {
            jwks.refresh().await?;
            loaded_flag.store(true, Ordering::Release);
            let key = jwks
                .decoding_key(Some(&wanted))?
                .ok_or(AuthnError::NoMatchingKey(Some(wanted)))?;
            // A first load that served its token was not forced by an unknown
            // `kid`, so it leaves the allowance for a key rotation unspent.
            if !loaded {
                *forced = None;
            }
            Ok(key)
        })
        .await
        .map_err(|e| AuthnError::JwksFetch(e.to_string()))?
    }

    fn check_claims(&self, claims: RawWorkOsClaims) -> Result<WorkOsClaims, AuthnError> {
        if claims.iss.as_deref() != Some(self.issuer.as_str()) {
            return Err(AuthnError::WrongIssuer);
        }
        let iat = claims.iat.ok_or(AuthnError::MissingClaim("iat"))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        if iat > now.saturating_add(CLOCK_SKEW_SECS) {
            return Err(AuthnError::NotYetValid);
        }
        if claims.client_id.as_deref() != Some(self.client_id.as_str()) {
            return Err(AuthnError::WrongClientId);
        }
        // A configured audience must be present. An unexpected `aud` must
        // still name this application.
        let expected = self.audience.as_deref().unwrap_or(&self.client_id);
        match &claims.aud {
            Some(serde_json::Value::String(aud)) if aud == expected => {}
            Some(serde_json::Value::Array(all))
                if all.iter().any(|a| a.as_str() == Some(expected)) => {}
            None if self.audience.is_none() => {}
            _ => return Err(AuthnError::WrongAudience),
        }
        let required = |value: Option<String>, name| {
            value
                .filter(|v| !v.trim().is_empty())
                .ok_or(AuthnError::MissingClaim(name))
        };
        Ok(WorkOsClaims {
            sub: required(claims.sub, "sub")?,
            sid: required(claims.sid, "sid")?,
            org_id: claims.org_id.filter(|v| !v.is_empty()),
            role: claims.role,
        })
    }
}

/// Reject every algorithm but RS256 from the raw header, before any key is
/// looked up or fetched, and return the `kid`.
fn header_kid(token: &str) -> Result<String, AuthnError> {
    let malformed = |e: &str| AuthnError::Malformed(e.to_string());
    let encoded = token.split('.').next().unwrap_or_default();
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| malformed("header is not base64url"))?;
    let header: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| malformed("header is not JSON"))?;
    match header.get("alg").and_then(|v| v.as_str()) {
        Some("RS256") => {}
        Some(alg) if alg.eq_ignore_ascii_case("none") => return Err(AuthnError::AlgNone),
        other => {
            return Err(AuthnError::UnsupportedAlgorithm(
                other.unwrap_or("missing").to_string(),
            ))
        }
    }
    header
        .get("kid")
        .and_then(|v| v.as_str())
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .ok_or_else(|| malformed("header has no kid"))
}
