//! Story 66.1 — Resend HTTP transport for hosted transactional email.
//!
//! * One `Idempotency-Key` per logical message, reused across retries.
//! * Network errors, `429` and `5xx` are retried with bounded backoff; any
//!   other non-success status fails at once.
//! * The API key appears in no log line, error or `Debug` output.
//!
//! Suppression, consent and the audit log stay in [`crate::dispatch`].

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderValue, AUTHORIZATION, RETRY_AFTER};
use sha2::{Digest, Sha256};

use crate::template::Message;
use crate::transport::{SmtpConfigError, SmtpTransport, Transport, TransportError};

pub const DEFAULT_RESEND_BASE_URL: &str = "https://api.resend.com";

const MAX_ATTEMPTS: u32 = 4;
const BASE_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Errors raised when the mail environment cannot produce a transport.
#[derive(Debug, thiserror::Error)]
pub enum MailConfigError {
    #[error("RESEND_API_KEY is not set; hosted mode cannot send mail without it")]
    MissingApiKey,
    #[error("{0} must be set when RESEND_API_KEY is configured")]
    MissingVar(&'static str),
    #[error("RESEND_API_KEY contains characters that cannot be sent in a header")]
    InvalidApiKey,
    #[error("RESEND_API_BASE_URL must use https")]
    InsecureBaseUrl,
    #[error("could not build the HTTP client: {0}")]
    Client(String),
    #[error(transparent)]
    Smtp(#[from] SmtpConfigError),
}

#[derive(Clone)]
pub struct ResendTransport {
    http: reqwest::Client,
    base_url: String,
    authorization: HeaderValue,
    from: String,
    reply_to: String,
    base_backoff: Duration,
}

impl fmt::Debug for ResendTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResendTransport")
            .field("base_url", &self.base_url)
            .field("from", &self.from)
            .field("reply_to", &self.reply_to)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

impl ResendTransport {
    pub fn new(
        api_key: &str,
        from: impl Into<String>,
        reply_to: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Result<Self, MailConfigError> {
        let mut authorization = HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|_| MailConfigError::InvalidApiKey)?;
        authorization.set_sensitive(true);
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"]
            .iter()
            .any(|p| {
                base_url
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            });
        if !base_url.starts_with("https://") && !loopback {
            return Err(MailConfigError::InsecureBaseUrl);
        }
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            // A redirect must never carry the credential or the message.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| MailConfigError::Client(e.to_string()))?;
        Ok(Self {
            http,
            base_url,
            authorization,
            from: from.into(),
            reply_to: reply_to.into(),
            base_backoff: BASE_BACKOFF,
        })
    }

    /// The configured sender.
    pub fn from_address(&self) -> &str {
        &self.from
    }

    /// Shorten the retry delay (tests).
    pub fn with_base_backoff(mut self, backoff: Duration) -> Self {
        self.base_backoff = backoff;
        self
    }

    /// `Ok(None)` when `RESEND_API_KEY` is not configured.
    pub fn from_env() -> Result<Option<Self>, MailConfigError> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, MailConfigError> {
        let get = |name: &str| {
            var(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let Some(api_key) = get("RESEND_API_KEY") else {
            return Ok(None);
        };
        let require = |name: &'static str| get(name).ok_or(MailConfigError::MissingVar(name));
        // `ANSEO_EMAIL_FROM` is the sender setting; `ANSEO_MAIL_FROM` is the
        // Story 66.1 name, still honoured.
        let from = match get("ANSEO_EMAIL_FROM") {
            Some(from) => from,
            None => require("ANSEO_MAIL_FROM")?,
        };
        Self::new(
            &api_key,
            from,
            require("ANSEO_MAIL_REPLY_TO")?,
            get("RESEND_API_BASE_URL").unwrap_or_else(|| DEFAULT_RESEND_BASE_URL.to_string()),
        )
        .map(Some)
    }
}

/// Deterministic for one triggering event, template and recipient, so one
/// event may mail several people without their keys colliding.
pub fn idempotency_key(message: &Message) -> String {
    let mut hasher = Sha256::new();
    let parts: Vec<&str> = match &message.event_id {
        Some(event) => vec!["event", event, &message.template, &message.to],
        None => vec![
            "content",
            &message.template,
            &message.to,
            &message.subject,
            &message.body,
        ],
    };
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    format!("anseo-{}", hex::encode(hasher.finalize()))
}

/// Resend tag values allow ASCII letters, digits, `_` and `-` only.
fn tag_value(raw: &str) -> String {
    raw.chars()
        .take(256)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn text_as_html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;");
    format!("<p>{}</p>", escaped.replace('\n', "<br>\n"))
}

#[async_trait]
impl Transport for ResendTransport {
    async fn send(&self, message: &Message) -> Result<(), TransportError> {
        let key = idempotency_key(message);
        let body = serde_json::json!({
            "from": self.from,
            "to": [message.to],
            "reply_to": self.reply_to,
            "subject": message.subject,
            "html": message.html.clone().unwrap_or_else(|| text_as_html(&message.body)),
            "text": message.body,
            "tags": [
                { "name": "template", "value": tag_value(&message.template) },
                { "name": "stream", "value": message.stream.as_str() },
            ],
        });

        let mut attempt = 1;
        loop {
            let response = self
                .http
                .post(format!("{}/emails", self.base_url))
                .header(AUTHORIZATION, self.authorization.clone())
                .header("Idempotency-Key", &key)
                .json(&body)
                .send()
                .await;

            let (failure, retryable, retry_after) = match response {
                Ok(r) if r.status().is_success() => return Ok(()),
                Ok(r) => {
                    let status = r.status();
                    let retry_after = r
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse().ok())
                        .map(Duration::from_secs);
                    // Only the error's short code: the free text can echo
                    // addresses.
                    let code = r
                        .json::<serde_json::Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("name")?.as_str().map(str::to_string))
                        .filter(|c| c.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
                        .unwrap_or_else(|| "unknown_error".into());
                    let retryable = status.as_u16() == 429 || status.is_server_error();
                    (
                        format!("resend returned HTTP {} ({code})", status.as_u16()),
                        retryable,
                        retry_after,
                    )
                }
                Err(e) => (
                    format!("resend request failed: {}", e.without_url()),
                    true,
                    None,
                ),
            };

            if !retryable || attempt >= MAX_ATTEMPTS {
                return Err(TransportError::Send(format!(
                    "{failure} after {attempt} attempt(s)"
                )));
            }
            tracing::warn!(
                event = "comms.resend_retry",
                attempt,
                error = %failure,
                "retrying mail send"
            );
            let backoff = self.base_backoff * 2u32.pow(attempt - 1);
            tokio::time::sleep(retry_after.unwrap_or(backoff).max(backoff).min(MAX_BACKOFF)).await;
            attempt += 1;
        }
    }
}

/// Stands in when hosted mode has no usable mail configuration: every send
/// fails and is audited as failed.
#[derive(Debug, Clone, Copy)]
pub struct UnconfiguredResend;

#[async_trait]
impl Transport for UnconfiguredResend {
    async fn send(&self, _message: &Message) -> Result<(), TransportError> {
        Err(TransportError::ResendNotConfigured)
    }
}

/// Choose the production transport.
///
/// Resend when `RESEND_API_KEY` is configured. Without it, hosted mode is an
/// error and self-host keeps [`SmtpTransport`] (which fails loudly until wired).
pub fn transport_from_env(
    hosted: bool,
    smtp_host: &str,
) -> Result<Box<dyn Transport>, MailConfigError> {
    select(ResendTransport::from_env()?, hosted, smtp_host)
}

fn select(
    resend: Option<ResendTransport>,
    hosted: bool,
    smtp_host: &str,
) -> Result<Box<dyn Transport>, MailConfigError> {
    match resend {
        Some(transport) => Ok(Box::new(transport)),
        None if hosted => Err(MailConfigError::MissingApiKey),
        None => Ok(Box::new(SmtpTransport::new(smtp_host, 587)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>(set: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            set.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn debug_and_errors_never_contain_the_key() {
        let t =
            ResendTransport::new("re_SECRET123", "a@x", "s@x", DEFAULT_RESEND_BASE_URL).unwrap();
        assert!(!format!("{t:?}").contains("SECRET123"));
        assert!(!format!("{t:#?}").contains("SECRET123"));
        let bad = ResendTransport::new("re_SECRET\n123", "a@x", "s@x", DEFAULT_RESEND_BASE_URL)
            .unwrap_err();
        assert!(!bad.to_string().contains("SECRET"));
    }

    #[test]
    fn plain_http_is_loopback_only() {
        for url in ["http://api.resend.com", "http://localhost.evil.com"] {
            assert!(matches!(
                ResendTransport::new("re_k", "a@x", "s@x", url),
                Err(MailConfigError::InsecureBaseUrl)
            ));
        }
        assert!(ResendTransport::new("re_k", "a@x", "s@x", "http://127.0.0.1:9/").is_ok());
    }

    #[test]
    fn selection_requires_a_key_in_hosted_mode() {
        assert!(ResendTransport::from_vars(vars(&[])).unwrap().is_none());
        assert!(matches!(
            select(None, true, "smtp.x"),
            Err(MailConfigError::MissingApiKey)
        ));
        assert!(select(None, false, "smtp.x").is_ok());
        assert!(matches!(
            ResendTransport::from_vars(vars(&[("RESEND_API_KEY", "re_k")])),
            Err(MailConfigError::MissingVar("ANSEO_MAIL_FROM"))
        ));
        let full = [
            ("RESEND_API_KEY", "re_k"),
            ("ANSEO_MAIL_FROM", "Anseo <hello@anseo.ai>"),
            ("ANSEO_MAIL_REPLY_TO", "support@anseo.ai"),
        ];
        assert!(ResendTransport::from_vars(vars(&full)).unwrap().is_some());
    }
}
