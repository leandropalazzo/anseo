use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anseo_core::ProjectId;
use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::bot_identity::BotRangeVerifier;
use crate::model::{CrawlerIngestError, PrivacyMode, RawCrawlerHit};
use crate::sink::IngestSink;

#[async_trait]
pub trait IngestAdapter {
    fn source_adapter(&self) -> &'static str;

    async fn read_hits(&mut self) -> Result<Vec<RawCrawlerHit>, CrawlerIngestError>;

    async fn ingest<S: IngestSink + Sync>(
        &mut self,
        sink: &S,
        project_id: ProjectId,
        verifier: &BotRangeVerifier,
        privacy_mode: PrivacyMode,
        privacy_salt: &str,
    ) -> Result<u64, CrawlerIngestError> {
        let hits = self.read_hits().await?;
        let mut events = Vec::new();
        for hit in hits {
            let ip_verified = hit
                .client_ip
                .as_deref()
                .map(|ip| verifier.verify_user_agent_ip(&hit.user_agent, ip))
                .unwrap_or(false);
            if let Some(event) = hit.normalize(project_id, privacy_mode, privacy_salt, ip_verified)
            {
                events.push(event);
            }
        }
        sink.insert_events(&events).await
    }
}

/// Event ids for records that carry no id of their own.
///
/// The id is `{source_adapter}:sha256:{hash of the record}:{n}`, where `n`
/// counts the equal records that came earlier in the same batch. So:
///
/// - the id does not depend on where the record stands in the batch;
/// - the same batch sent again gives the same ids, and the sink stores nothing
///   twice;
/// - two equal records in one batch get `:0` and `:1`, and both are stored.
///
/// Use one value per batch (one request, one file, one payload list). The
/// sink's key also holds the project, so ids of different projects never meet.
#[derive(Debug, Default)]
pub struct ContentIds {
    seen: HashMap<[u8; 32], u64>,
}

impl ContentIds {
    pub fn new() -> Self {
        Self::default()
    }

    /// The id of the next record with this content.
    pub fn next_id(&mut self, source_adapter: &str, content: &[u8]) -> String {
        let hash: [u8; 32] = Sha256::digest(content).into();
        let earlier = self.seen.entry(hash).or_insert(0);
        let id = format!("{source_adapter}:sha256:{}:{earlier}", hex::encode(hash));
        *earlier += 1;
        id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessLogFormat {
    Common,
    Combined,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdapterCursor {
    pub next_line: u64,
}

impl AdapterCursor {
    pub async fn load(path: &Path) -> Result<Self, CrawlerIngestError> {
        match tokio::fs::read_to_string(path).await {
            Ok(s) => Ok(Self {
                next_line: s.trim().parse().unwrap_or(0),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn save(&self, path: &Path) -> Result<(), CrawlerIngestError> {
        tokio::fs::write(path, self.next_line.to_string()).await?;
        Ok(())
    }
}

pub struct AccessLogAdapter {
    path: PathBuf,
    format: AccessLogFormat,
    custom_pattern: Option<String>,
    cursor: AdapterCursor,
    cursor_path: Option<PathBuf>,
}

impl AccessLogAdapter {
    pub fn new(path: impl Into<PathBuf>, format: AccessLogFormat) -> Self {
        Self {
            path: path.into(),
            format,
            custom_pattern: None,
            cursor: AdapterCursor::default(),
            cursor_path: None,
        }
    }

    pub fn with_custom_pattern(mut self, pattern: impl Into<String>) -> Self {
        self.custom_pattern = Some(pattern.into());
        self.format = AccessLogFormat::Custom;
        self
    }

    pub async fn with_cursor_file(
        mut self,
        cursor_path: impl Into<PathBuf>,
    ) -> Result<Self, CrawlerIngestError> {
        let cursor_path = cursor_path.into();
        self.cursor = AdapterCursor::load(&cursor_path).await?;
        self.cursor_path = Some(cursor_path);
        Ok(self)
    }

    /// Parses one line and names it by its position: `{source_adapter}:{line_no}`
    /// unless a custom pattern supplies an `{id}`. A position says nothing
    /// about the content, so a second batch reuses the ids of the first. Use
    /// [`Self::parse_line_in_batch`] for anything that is stored.
    pub fn parse_line(
        line_no: u64,
        line: &str,
        format: AccessLogFormat,
        custom_pattern: Option<&str>,
        source_adapter: &str,
    ) -> Option<RawCrawlerHit> {
        let fallback_id = format!("{source_adapter}:{line_no}");
        parse_with_fallback_id(fallback_id, line, format, custom_pattern, source_adapter)
    }

    /// Parses one line of a batch. The event id comes from the line's content
    /// (see [`ContentIds`]) unless a custom pattern supplies an `{id}`. Call it
    /// for every line of the batch, in order, with the same `ids`.
    pub fn parse_line_in_batch(
        ids: &mut ContentIds,
        line: &str,
        format: AccessLogFormat,
        custom_pattern: Option<&str>,
        source_adapter: &str,
    ) -> Option<RawCrawlerHit> {
        let fallback_id = ids.next_id(source_adapter, line.trim().as_bytes());
        parse_with_fallback_id(fallback_id, line, format, custom_pattern, source_adapter)
    }
}

fn parse_with_fallback_id(
    fallback_id: String,
    line: &str,
    format: AccessLogFormat,
    custom_pattern: Option<&str>,
    source_adapter: &str,
) -> Option<RawCrawlerHit> {
    match format {
        AccessLogFormat::Common | AccessLogFormat::Combined => {
            parse_common_or_combined(fallback_id, line, source_adapter)
        }
        AccessLogFormat::Custom => parse_custom(fallback_id, line, custom_pattern?, source_adapter),
    }
}

#[async_trait]
impl IngestAdapter for AccessLogAdapter {
    fn source_adapter(&self) -> &'static str {
        "web_log"
    }

    async fn read_hits(&mut self) -> Result<Vec<RawCrawlerHit>, CrawlerIngestError> {
        let content = tokio::fs::read_to_string(&self.path).await?;
        let mut hits = Vec::new();
        let mut next = self.cursor.next_line;
        // Equal lines are counted from the top of the file, also the lines the
        // cursor skips, so a line keeps its id whether the file is read in one
        // pass or in several.
        let mut ids = ContentIds::new();
        for (idx, line) in content.lines().enumerate() {
            let line_no = idx as u64;
            let fallback_id = ids.next_id(self.source_adapter(), line.trim().as_bytes());
            if line_no < self.cursor.next_line {
                continue;
            }
            next = line_no + 1;
            if let Some(hit) = parse_with_fallback_id(
                fallback_id,
                line,
                self.format,
                self.custom_pattern.as_deref(),
                self.source_adapter(),
            ) {
                hits.push(hit);
            }
        }
        self.cursor.next_line = next;
        if let Some(path) = &self.cursor_path {
            self.cursor.save(path).await?;
        }
        Ok(hits)
    }
}

fn parse_common_or_combined(
    fallback_id: String,
    line: &str,
    source_adapter: &str,
) -> Option<RawCrawlerHit> {
    let ip = line.split_whitespace().next()?.to_string();
    let ts = parse_between(line, '[', ']')
        .and_then(parse_access_log_ts)
        .unwrap_or_else(Utc::now);
    let request = parse_nth_quoted(line, 0)?;
    let user_agent = parse_nth_quoted(line, 2).unwrap_or_default();
    let mut request_parts = request.split_whitespace();
    let _method = request_parts.next();
    let path = request_parts.next().unwrap_or("/").to_string();
    let after_request = line.split_once(&format!("\"{request}\""))?.1;
    let status = after_request
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    Some(RawCrawlerHit {
        raw_event_id: fallback_id,
        ts,
        user_agent,
        path,
        status,
        source_adapter: source_adapter.to_string(),
        client_ip: Some(ip),
        region: None,
    })
}

fn parse_custom(
    fallback_id: String,
    line: &str,
    pattern: &str,
    source_adapter: &str,
) -> Option<RawCrawlerHit> {
    let labels: Vec<&str> = pattern
        .split_whitespace()
        .map(|part| part.trim_matches('{').trim_matches('}'))
        .collect();
    let fields: Vec<&str> = line.split_whitespace().collect();
    if labels.len() != fields.len() {
        return None;
    }
    let mut map = HashMap::new();
    for (label, field) in labels.into_iter().zip(fields) {
        map.insert(label, field);
    }
    let ts = map
        .get("ts")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    Some(RawCrawlerHit {
        raw_event_id: map
            .get("id")
            .map(|s| (*s).to_string())
            .unwrap_or(fallback_id),
        ts,
        user_agent: map.get("ua").or_else(|| map.get("user_agent"))?.to_string(),
        path: map.get("path")?.to_string(),
        status: map.get("status").and_then(|s| s.parse().ok()).unwrap_or(0),
        source_adapter: source_adapter.to_string(),
        client_ip: map.get("ip").map(|s| (*s).to_string()),
        region: map.get("region").map(|s| (*s).to_string()),
    })
}

fn parse_between(s: &str, left: char, right: char) -> Option<&str> {
    let start = s.find(left)? + left.len_utf8();
    let end = s[start..].find(right)? + start;
    Some(&s[start..end])
}

fn parse_nth_quoted(s: &str, n: usize) -> Option<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else {
            break;
        };
        out.push(after[..end].to_string());
        rest = &after[end + 1..];
    }
    out.get(n).cloned()
}

fn parse_access_log_ts(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_str(s, "%d/%b/%Y:%H:%M:%S %z")
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

macro_rules! json_adapter {
    ($name:ident, $source:literal, $parser:ident) => {
        pub struct $name {
            payloads: Vec<Value>,
        }

        impl $name {
            pub fn from_payloads(payloads: Vec<Value>) -> Self {
                Self { payloads }
            }
        }

        #[async_trait]
        impl IngestAdapter for $name {
            fn source_adapter(&self) -> &'static str {
                $source
            }

            async fn read_hits(&mut self) -> Result<Vec<RawCrawlerHit>, CrawlerIngestError> {
                let mut ids = ContentIds::new();
                Ok(self
                    .payloads
                    .iter()
                    .filter_map(|v| {
                        let fallback_id = ids.next_id($source, canonical_json(v).as_bytes());
                        $parser(fallback_id, v, $source)
                    })
                    .collect())
            }
        }
    };
}

json_adapter!(
    CloudflareLogpushAdapter,
    "cloudflare_logpush",
    parse_cdn_json
);
json_adapter!(
    CloudflareWorkersAdapter,
    "cloudflare_workers",
    parse_cdn_json
);
json_adapter!(FastlyAdapter, "fastly", parse_cdn_json);
json_adapter!(CloudFrontAdapter, "cloudfront", parse_cdn_json);
json_adapter!(Ga4Adapter, "ga4", parse_ga4_json);

/// The payload as text with object keys in sorted order, so the same payload
/// hashes the same however its keys were ordered on the wire.
fn canonical_json(v: &Value) -> String {
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    write(&map[key], out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn parse_cdn_json(fallback_id: String, v: &Value, source: &str) -> Option<RawCrawlerHit> {
    let ts = read_ts(v, &["ts", "timestamp", "datetime", "time"])?;
    Some(RawCrawlerHit {
        raw_event_id: read_string(v, &["id", "ray_id", "request_id"]).unwrap_or(fallback_id),
        ts,
        user_agent: read_string(v, &["user_agent", "UserAgent", "client_user_agent"])?,
        path: read_string(v, &["path", "Path", "uri", "url"])?,
        status: read_u16(v, &["status", "Status", "status_code"]).unwrap_or(0),
        source_adapter: source.to_string(),
        client_ip: read_string(v, &["ip", "client_ip", "ClientIP", "c-ip"]),
        region: read_string(v, &["region", "country", "colo"]),
    })
}

fn parse_ga4_json(fallback_id: String, v: &Value, source: &str) -> Option<RawCrawlerHit> {
    let ts = read_ts(v, &["ts", "timestamp", "event_timestamp"])?;
    Some(RawCrawlerHit {
        raw_event_id: read_string(v, &["event_id", "id"]).unwrap_or(fallback_id),
        ts,
        user_agent: read_string(v, &["user_agent", "ua"])?,
        path: read_string(v, &["page_path", "path", "page_location"])?,
        status: read_u16(v, &["status"]).unwrap_or(200),
        source_adapter: source.to_string(),
        client_ip: read_string(v, &["ip", "client_ip"]),
        region: read_string(v, &["region", "country"]),
    })
}

fn read_string(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k))
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn read_u16(v: &Value, keys: &[&str]) -> Option<u16> {
    keys.iter()
        .find_map(|k| v.get(*k))
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
}

fn read_ts(v: &Value, keys: &[&str]) -> Option<DateTime<Utc>> {
    if let Some(s) = read_string(v, keys) {
        return DateTime::parse_from_rfc3339(&s)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    keys.iter()
        .find_map(|k| v.get(*k))
        .and_then(Value::as_i64)
        .and_then(|micros| Utc.timestamp_micros(micros).single())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::identify_bot;

    #[test]
    fn parses_combined_log_ai_bot_hit() {
        let line = r#"203.0.113.9 - - [31/May/2026:09:00:00 +0000] "GET /docs HTTP/1.1" 200 42 "-" "GPTBot/1.0""#;
        let hit = AccessLogAdapter::parse_line(7, line, AccessLogFormat::Combined, None, "nginx")
            .expect("hit");
        assert_eq!(hit.raw_event_id, "nginx:7");
        assert_eq!(hit.path, "/docs");
        assert_eq!(hit.status, 200);
        assert_eq!(
            identify_bot(&hit.user_agent).as_deref(),
            Some("openai-gptbot")
        );
    }

    #[test]
    fn parses_custom_pattern() {
        let line = "evt-1 2026-05-31T09:00:00Z 203.0.113.9 /pricing 500 NL ClaudeBot";
        let hit = AccessLogAdapter::parse_line(
            0,
            line,
            AccessLogFormat::Custom,
            Some("{id} {ts} {ip} {path} {status} {region} {ua}"),
            "custom",
        )
        .expect("hit");
        assert_eq!(hit.raw_event_id, "evt-1");
        assert_eq!(hit.region.as_deref(), Some("NL"));
        assert_eq!(hit.user_agent, "ClaudeBot");
    }

    #[tokio::test]
    async fn cdn_adapters_parse_recorded_payload_shape() {
        let mut adapter = CloudflareLogpushAdapter::from_payloads(vec![serde_json::json!({
            "ray_id": "ray-1",
            "timestamp": "2026-05-31T09:00:00Z",
            "user_agent": "PerplexityBot",
            "path": "/docs",
            "status": 200,
            "client_ip": "203.0.113.9",
            "country": "NL"
        })]);
        let hits = adapter.read_hits().await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source_adapter, "cloudflare_logpush");
        assert_eq!(hits[0].region.as_deref(), Some("NL"));
    }

    const LINE_A: &str =
        r#"203.0.113.9 - - [31/May/2026:09:00:00 +0000] "GET /a HTTP/1.1" 200 42 "-" "GPTBot/1.0""#;
    const LINE_B: &str =
        r#"203.0.113.9 - - [31/May/2026:09:00:01 +0000] "GET /b HTTP/1.1" 200 42 "-" "GPTBot/1.0""#;

    /// The id without its counter.
    fn stem(id: &str) -> &str {
        id.rsplit_once(':').expect("counter").0
    }

    fn batch_ids(lines: &[&str]) -> Vec<String> {
        let mut ids = ContentIds::new();
        lines
            .iter()
            .map(|line| {
                AccessLogAdapter::parse_line_in_batch(
                    &mut ids,
                    line,
                    AccessLogFormat::Combined,
                    None,
                    "api_ingest",
                )
                .expect("hit")
                .raw_event_id
            })
            .collect()
    }

    #[test]
    fn batch_ids_come_from_the_content_not_the_position() {
        let first = batch_ids(&[LINE_A, LINE_B]);
        let second = batch_ids(&[LINE_B, LINE_A]);
        assert_eq!(first[0], second[1]);
        assert_eq!(first[1], second[0]);
        assert_ne!(first[0], first[1]);
        // Line endings and outer blanks of a pasted log do not change the id.
        let pasted = format!("  {LINE_A}\r");
        assert_eq!(batch_ids(&[pasted.as_str()])[0], first[0]);
        assert!(first[0].starts_with("api_ingest:sha256:"), "{}", first[0]);
        assert!(first[0].ends_with(":0"), "{}", first[0]);
    }

    #[test]
    fn equal_lines_in_one_batch_get_a_counter_and_a_repeat_gets_the_same_ids() {
        let ids = batch_ids(&[LINE_A, LINE_B, LINE_A, LINE_A]);
        let unique: std::collections::HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), 4, "{ids:?}");
        assert!(ids[2].ends_with(":1") && ids[3].ends_with(":2"), "{ids:?}");
        assert_eq!(stem(&ids[0]), stem(&ids[2]));
        assert_eq!(batch_ids(&[LINE_A, LINE_B, LINE_A, LINE_A]), ids);
    }

    #[test]
    fn a_custom_pattern_id_wins_over_the_content_id() {
        let mut ids = ContentIds::new();
        let hit = AccessLogAdapter::parse_line_in_batch(
            &mut ids,
            "evt-1 2026-05-31T09:00:00Z 203.0.113.9 /pricing 500 NL ClaudeBot",
            AccessLogFormat::Custom,
            Some("{id} {ts} {ip} {path} {status} {region} {ua}"),
            "custom",
        )
        .expect("hit");
        assert_eq!(hit.raw_event_id, "evt-1");
        let no_id = AccessLogAdapter::parse_line_in_batch(
            &mut ids,
            "2026-05-31T09:00:00Z /pricing ClaudeBot",
            AccessLogFormat::Custom,
            Some("{ts} {path} {ua}"),
            "custom",
        )
        .expect("hit");
        assert!(no_id.raw_event_id.starts_with("custom:sha256:"));
    }

    async fn file_ids(path: &Path, cursor: Option<&Path>) -> Vec<String> {
        let mut adapter = AccessLogAdapter::new(path, AccessLogFormat::Combined);
        if let Some(cursor) = cursor {
            adapter = adapter.with_cursor_file(cursor).await.unwrap();
        }
        let hits = adapter.read_hits().await.unwrap();
        hits.into_iter().map(|h| h.raw_event_id).collect()
    }

    #[tokio::test]
    async fn a_log_file_gives_the_same_ids_in_one_pass_or_with_a_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("access.log");
        let cursor = dir.path().join("cursor");

        tokio::fs::write(&log, format!("{LINE_A}\n{LINE_B}\n"))
            .await
            .unwrap();
        let mut stepwise = file_ids(&log, Some(&cursor)).await;
        assert_eq!(stepwise.len(), 2);

        // The file grows by a line equal to an earlier one and by a bad line.
        tokio::fs::write(
            &log,
            format!("{LINE_A}\n{LINE_B}\n{LINE_A}\nnot a log line\n"),
        )
        .await
        .unwrap();
        let later = file_ids(&log, Some(&cursor)).await;
        assert_eq!(later.len(), 1, "only the appended hit");
        stepwise.extend(later);

        let unique: std::collections::HashSet<&String> = stepwise.iter().collect();
        assert_eq!(unique.len(), 3, "{stepwise:?}");
        assert_eq!(file_ids(&log, None).await, stepwise);
        assert!(stepwise.iter().all(|id| id.starts_with("web_log:sha256:")));

        // A rotated log starts at line 0 again. Its ids follow its content.
        let rotated = dir.path().join("access.log.1");
        tokio::fs::write(&rotated, format!("{LINE_B}\n"))
            .await
            .unwrap();
        assert_eq!(file_ids(&rotated, None).await, vec![stepwise[1].clone()]);
    }

    #[tokio::test]
    async fn json_adapters_keep_source_ids_and_hash_the_rest() {
        async fn ids(payloads: Vec<Value>) -> Vec<String> {
            let hits = CloudflareLogpushAdapter::from_payloads(payloads)
                .read_hits()
                .await
                .unwrap();
            hits.into_iter().map(|h| h.raw_event_id).collect()
        }
        let with_id = serde_json::json!({
            "ray_id": "ray-1", "timestamp": "2026-05-31T09:00:00Z",
            "user_agent": "PerplexityBot", "path": "/docs",
        });
        let without_id = serde_json::json!({
            "timestamp": "2026-05-31T09:00:00Z", "user_agent": "PerplexityBot", "path": "/docs",
        });
        let reordered: Value = serde_json::from_str(
            r#"{"path":"/docs","user_agent":"PerplexityBot","timestamp":"2026-05-31T09:00:00Z"}"#,
        )
        .unwrap();
        let other = serde_json::json!({
            "timestamp": "2026-05-31T09:00:00Z", "user_agent": "PerplexityBot", "path": "/other",
        });

        let first = ids(vec![
            with_id.clone(),
            without_id.clone(),
            without_id.clone(),
            other.clone(),
        ])
        .await;
        assert_eq!(first[0], "ray-1");
        assert!(
            first[1].starts_with("cloudflare_logpush:sha256:"),
            "{first:?}"
        );
        assert!(
            first[1].ends_with(":0") && first[2].ends_with(":1"),
            "{first:?}"
        );
        assert_eq!(stem(&first[1]), stem(&first[2]));
        assert_ne!(stem(&first[1]), stem(&first[3]));
        // Position and key order do not matter; a repeat gives the same ids.
        let again = ids(vec![other, reordered, with_id, without_id]).await;
        assert_eq!(
            again,
            vec![
                first[3].clone(),
                first[1].clone(),
                "ray-1".to_string(),
                first[2].clone()
            ]
        );

        let ga4 = Ga4Adapter::from_payloads(vec![serde_json::json!({
            "timestamp": "2026-05-31T09:00:00Z", "user_agent": "GPTBot", "page_path": "/",
        })])
        .read_hits()
        .await
        .unwrap();
        assert!(ga4[0].raw_event_id.starts_with("ga4:sha256:"));
    }
}
