use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use anseo_core::ProjectId;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum CrawlerIngestError {
    #[error("invalid crawler event: {0}")]
    Invalid(String),
    #[error("storage error: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[cfg(feature = "clickhouse")]
    #[error("clickhouse transport error: {0}")]
    ClickHouseTransport(#[from] reqwest::Error),
    #[cfg(feature = "clickhouse")]
    #[error("clickhouse returned non-2xx ({status}): {body}")]
    ClickHouseStatus { status: u16, body: String },
}

impl From<CrawlerIngestError> for anseo_core::OpenGeoError {
    fn from(err: CrawlerIngestError) -> Self {
        anseo_core::OpenGeoError::Internal(anyhow::anyhow!(err))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum PrivacyMode {
    Raw,
    Truncated,
    #[default]
    Hashed,
}

impl FromStr for PrivacyMode {
    type Err = CrawlerIngestError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "raw" => Ok(Self::Raw),
            "truncated" => Ok(Self::Truncated),
            "hashed" => Ok(Self::Hashed),
            other => Err(CrawlerIngestError::Invalid(format!(
                "unknown privacy mode `{other}`; expected raw, truncated, or hashed"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoredClientIp {
    Raw(String),
    Truncated(String),
    Hashed(String),
    Missing,
}

impl StoredClientIp {
    pub fn raw_column(&self) -> Option<&str> {
        match self {
            Self::Raw(v) => Some(v),
            _ => None,
        }
    }

    pub fn truncated_column(&self) -> Option<&str> {
        match self {
            Self::Truncated(v) => Some(v),
            _ => None,
        }
    }

    pub fn hash_column(&self) -> Option<&str> {
        match self {
            Self::Hashed(v) => Some(v),
            _ => None,
        }
    }

    /// The kind and the value of the address as the row stores it. This is the
    /// only form in which a client address enters a content id.
    fn stored_form(&self) -> (&'static str, &str) {
        match self {
            Self::Raw(v) => ("raw", v),
            Self::Truncated(v) => ("truncated", v),
            Self::Hashed(v) => ("hashed", v),
            Self::Missing => ("none", ""),
        }
    }

    pub fn apply(ip: Option<&str>, mode: PrivacyMode, salt: &str) -> Self {
        let Some(ip) = ip.map(str::trim).filter(|ip| !ip.is_empty()) else {
            return Self::Missing;
        };
        match mode {
            PrivacyMode::Raw => Self::Raw(ip.to_string()),
            PrivacyMode::Truncated => Self::Truncated(truncate_ip(ip)),
            PrivacyMode::Hashed => {
                let mut h = Sha256::new();
                h.update(salt.as_bytes());
                h.update(b":");
                h.update(ip.as_bytes());
                Self::Hashed(hex::encode(h.finalize()))
            }
        }
    }
}

fn truncate_ip(ip: &str) -> String {
    match IpAddr::from_str(ip) {
        Ok(IpAddr::V4(v4)) => {
            let [a, b, c, _] = v4.octets();
            Ipv4Addr::new(a, b, c, 0).to_string()
        }
        Ok(IpAddr::V6(v6)) => {
            let mut segments = v6.segments();
            segments[4] = 0;
            segments[5] = 0;
            segments[6] = 0;
            segments[7] = 0;
            Ipv6Addr::from(segments).to_string()
        }
        Err(_) => "invalid".to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawCrawlerHit {
    /// The record's own id from the source system (a CDN request id, a GA4
    /// event id, the `{id}` of a custom log pattern). `None` for a record
    /// without one: it gets a content id when it is normalized.
    pub raw_event_id: Option<String>,
    /// The time in the record. `None` when it could not be read: the event is
    /// then stored with the time of ingest.
    pub ts: Option<DateTime<Utc>>,
    pub user_agent: String,
    pub path: String,
    pub status: u16,
    pub source_adapter: String,
    pub client_ip: Option<String>,
    pub region: Option<String>,
}

impl RawCrawlerHit {
    /// Normalizes one record that is a batch of its own. For the records of a
    /// request, a file or a payload list use [`Self::normalize_in_batch`], so
    /// that equal records in it are counted.
    pub fn normalize(
        self,
        project_id: ProjectId,
        privacy_mode: PrivacyMode,
        privacy_salt: &str,
        ip_verified: bool,
    ) -> Option<NormalizedCrawlerEvent> {
        self.normalize_in_batch(
            &mut ContentIds::new(),
            project_id,
            privacy_mode,
            privacy_salt,
            ip_verified,
        )
    }

    /// Turns the record into the event that is stored. This is the one place
    /// that decides the stored form of the client address, and the one place
    /// that gives a record without an id of its own its content id (see
    /// [`ContentIds`]). The id is made after privacy processing, from stored
    /// values only. Call it for every record of the batch, in order, with the
    /// same `ids`. Returns `None`, and counts nothing, for a user agent that is
    /// not a known bot.
    pub fn normalize_in_batch(
        self,
        ids: &mut ContentIds,
        project_id: ProjectId,
        privacy_mode: PrivacyMode,
        privacy_salt: &str,
        ip_verified: bool,
    ) -> Option<NormalizedCrawlerEvent> {
        let bot_id = identify_bot(&self.user_agent)?;
        let path = normalize_path(&self.path);
        let region = self.region.filter(|r| !r.trim().is_empty());
        let client_ip =
            StoredClientIp::apply(self.client_ip.as_deref(), privacy_mode, privacy_salt);
        let raw_event_id = match self.raw_event_id {
            Some(id) => id,
            None => ids.next_id(
                &self.source_adapter,
                &StoredContent {
                    ts: self.ts,
                    bot_id: &bot_id,
                    path: &path,
                    status: self.status,
                    region: region.as_deref(),
                    client_ip: &client_ip,
                },
            ),
        };
        Some(NormalizedCrawlerEvent {
            project_id,
            ts: self.ts.unwrap_or_else(Utc::now),
            bot_id,
            path,
            status: self.status,
            source_adapter: self.source_adapter,
            raw_event_id,
            ip_verified,
            region,
            client_ip,
            privacy_mode,
        })
    }
}

/// The values of an event that a content id is made of. Every one of them is
/// stored in the event's row as it stands here.
struct StoredContent<'a> {
    /// The time read from the record. `None` when the row gets the time of
    /// ingest instead: that time is new on every post and stays out of the id.
    ts: Option<DateTime<Utc>>,
    bot_id: &'a str,
    path: &'a str,
    status: u16,
    region: Option<&'a str>,
    client_ip: &'a StoredClientIp,
}

impl StoredContent<'_> {
    /// SHA-256 over seven fields in a fixed order, each written as
    /// `{length in bytes}:{value},` so no two field lists give the same text.
    fn hash(&self) -> [u8; 32] {
        let ts = self
            .ts
            .map(|ts| ts.timestamp_micros().to_string())
            .unwrap_or_default();
        let status = self.status.to_string();
        let (address_kind, address) = self.client_ip.stored_form();
        let mut h = Sha256::new();
        for field in [
            ts.as_str(),
            self.bot_id,
            self.path,
            status.as_str(),
            self.region.unwrap_or(""),
            address_kind,
            address,
        ] {
            h.update(field.len().to_string().as_bytes());
            h.update(b":");
            h.update(field.as_bytes());
            h.update(b",");
        }
        h.finalize().into()
    }
}

/// Event ids for records that carry no id of their own.
///
/// The id is `{source_adapter}:c1:{hash}:{n}`.
///
/// - `c1` names this form of the id. A later form gets another name, so ids
///   of two forms can never be taken for each other.
/// - `hash` is the SHA-256, in lower-case hex, of the event's stored content:
///   the time from the record in microseconds since 1970 (empty when the
///   record has no readable time), the bot id, the stored path, the status,
///   the region (empty when there is none), the kind of the stored client
///   address (`raw`, `truncated`, `hashed` or `none`) and the stored address
///   itself (the whole address, the shortened address, the salted hash, or
///   empty). Each value is written as `{length in bytes}:{value},`.
/// - `n` counts the records with the same hash that came earlier in the same
///   batch.
///
/// Nothing else of the record is hashed. Every input is a value of the same
/// row, so the id tells a reader of the table nothing the row does not tell:
/// the client address is in it only in the form privacy mode left of it.
///
/// So:
///
/// - the id does not depend on where the record stands in the batch;
/// - the same batch sent again with the same privacy mode and salt gives the
///   same ids, and the sink stores nothing twice;
/// - two records with the same stored content in one batch get `:0` and `:1`,
///   and both are stored; in two batches they are one event;
/// - with another privacy mode or salt the stored address is another value,
///   so the same record gets another id.
///
/// Use one value per batch (one request, one file, one payload list). The
/// sink's key also holds the project, so ids of different projects never meet.
#[derive(Debug, Default)]
pub struct ContentIds {
    seen: HashMap<String, u64>,
}

impl ContentIds {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_id(&mut self, source_adapter: &str, content: &StoredContent<'_>) -> String {
        let stem = format!("{source_adapter}:c1:{}", hex::encode(content.hash()));
        let earlier = self.seen.entry(stem.clone()).or_insert(0);
        let id = format!("{stem}:{earlier}");
        *earlier += 1;
        id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedCrawlerEvent {
    pub project_id: ProjectId,
    pub ts: DateTime<Utc>,
    pub bot_id: String,
    pub path: String,
    pub status: u16,
    pub source_adapter: String,
    pub raw_event_id: String,
    pub ip_verified: bool,
    pub region: Option<String>,
    pub client_ip: StoredClientIp,
    pub privacy_mode: PrivacyMode,
}

pub fn identify_bot(user_agent: &str) -> Option<String> {
    let ua = user_agent.to_ascii_lowercase();
    let known = [
        ("oai-searchbot", "openai-oai-searchbot"),
        ("chatgpt-user", "openai-chatgpt-user"),
        ("gptbot", "openai-gptbot"),
        ("claudebot", "anthropic-claudebot"),
        ("perplexitybot", "perplexitybot"),
        ("google-extended", "google-extended"),
        ("googlebot", "googlebot"),
        ("ccbot", "common-crawl-ccbot"),
        ("bytespider", "bytedance-bytespider"),
        ("amazonbot", "amazonbot"),
    ];
    known
        .iter()
        .find(|(needle, _)| ua.contains(*needle))
        .map(|(_, bot)| (*bot).to_string())
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return "/".to_string();
    }
    if let Some(without_scheme) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        if let Some(idx) = without_scheme.find('/') {
            return without_scheme[idx..].to_string();
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_and_truncated_privacy_do_not_keep_raw_ip() {
        let hashed = StoredClientIp::apply(Some("203.0.113.99"), PrivacyMode::Hashed, "salt");
        assert!(hashed.raw_column().is_none());
        assert!(matches!(hashed, StoredClientIp::Hashed(_)));

        let truncated = StoredClientIp::apply(Some("203.0.113.99"), PrivacyMode::Truncated, "");
        assert_eq!(truncated, StoredClientIp::Truncated("203.0.113.0".into()));
        assert!(truncated.raw_column().is_none());
    }

    #[test]
    fn normalizer_keeps_story_31_shape() {
        let raw = RawCrawlerHit {
            raw_event_id: Some("nginx:1".into()),
            ts: Some(Utc::now()),
            user_agent: "Mozilla/5.0 GPTBot".into(),
            path: "https://example.com/docs?q=1".into(),
            status: 200,
            source_adapter: "nginx".into(),
            client_ip: Some("203.0.113.9".into()),
            region: Some("NL".into()),
        };

        let event = raw
            .normalize(ProjectId::new(), PrivacyMode::Hashed, "salt", true)
            .expect("ai bot");
        assert_eq!(event.bot_id, "openai-gptbot");
        assert_eq!(event.path, "/docs?q=1");
        assert!(event.ip_verified);
        assert!(event.client_ip.raw_column().is_none());
    }
}
