//! Server-side Cloudflare Turnstile verification (Siteverify).

use serde::Deserialize;

/// Cloudflare's documented upper bound on a response token.
const MAX_TOKEN_LEN: usize = 2048;
/// The data-action of the workspace-creation widget.
const EXPECTED_ACTION: &str = "create_workspace";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Challenge {
    Passed,
    /// Missing, invalid, expired or already used.
    Failed,
    /// Siteverify could not give an answer about this token.
    Unavailable,
}

pub(crate) struct Turnstile {
    http: reqwest::Client,
    url: reqwest::Url,
    secret: String,
}

#[derive(Deserialize)]
struct SiteverifyResponse {
    success: bool,
    #[serde(default)]
    action: Option<String>,
    #[serde(default, rename = "error-codes")]
    error_codes: Vec<String>,
}

impl Turnstile {
    pub(crate) fn new(http: reqwest::Client, url: reqwest::Url, secret: String) -> Self {
        Self { http, url, secret }
    }

    pub(crate) async fn verify(
        &self,
        token: &str,
        client_ip: Option<std::net::IpAddr>,
    ) -> Challenge {
        if token.is_empty() || token.len() > MAX_TOKEN_LEN {
            return Challenge::Failed;
        }
        let ip = client_ip.map(|ip| ip.to_string());
        let mut form = vec![("secret", self.secret.as_str()), ("response", token)];
        if let Some(ip) = ip.as_deref() {
            form.push(("remoteip", ip));
        }
        let answer = async {
            self.http
                .post(self.url.clone())
                .form(&form)
                .send()
                .await?
                .error_for_status()?
                .json::<SiteverifyResponse>()
                .await
        }
        .await;
        match answer {
            // A token solved for another widget (for example sign-up) is not accepted.
            Ok(answer) if answer.success && answer.action.as_deref() != Some(EXPECTED_ACTION) => {
                Challenge::Failed
            }
            Ok(answer) if answer.success => Challenge::Passed,
            // These say our request or their service failed, not the token.
            Ok(answer)
                if answer.error_codes.iter().any(|code| {
                    matches!(
                        code.as_str(),
                        "missing-input-secret"
                            | "invalid-input-secret"
                            | "bad-request"
                            | "internal-error"
                    )
                }) =>
            {
                tracing::error!(
                    event = "provisioning.turnstile_error",
                    error_codes = ?answer.error_codes,
                );
                Challenge::Unavailable
            }
            Ok(_) => Challenge::Failed,
            Err(e) => {
                tracing::error!(event = "provisioning.turnstile_unreachable", error = %e.without_url());
                Challenge::Unavailable
            }
        }
    }
}
