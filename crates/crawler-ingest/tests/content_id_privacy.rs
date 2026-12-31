//! The event id of a record without an id of its own is a hash of values that
//! are stored in the same row. So the id tells a reader of the database
//! nothing that the row does not already tell, and above all nothing about
//! the client address that privacy mode hides.
//!
//! Every test goes through `IngestAdapter::ingest`, the path that stores
//! events, with the privacy mode and the salt passed as values.

use std::collections::HashSet;
use std::sync::Mutex;

use anseo_core::ProjectId;
use anseo_crawler_ingest::{
    AccessLogAdapter, AccessLogFormat, BotRangeVerifier, CloudFrontAdapter,
    CloudflareLogpushAdapter, CloudflareWorkersAdapter, CrawlerIngestError, FastlyAdapter,
    Ga4Adapter, IngestAdapter, IngestSink, NormalizedCrawlerEvent, PrivacyMode, StoredClientIp,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Keeps what an adapter would store.
#[derive(Default)]
struct Capture(Mutex<Vec<NormalizedCrawlerEvent>>);

#[async_trait::async_trait]
impl IngestSink for Capture {
    async fn insert_events(
        &self,
        events: &[NormalizedCrawlerEvent],
    ) -> Result<u64, CrawlerIngestError> {
        self.0.lock().unwrap().extend_from_slice(events);
        Ok(events.len() as u64)
    }
}

async fn stored<A: IngestAdapter + Send>(
    mut adapter: A,
    mode: PrivacyMode,
    salt: &str,
) -> Vec<NormalizedCrawlerEvent> {
    let sink = Capture::default();
    adapter
        .ingest(
            &sink,
            ProjectId::new(),
            &BotRangeVerifier::default(),
            mode,
            salt,
        )
        .await
        .unwrap();
    sink.0.into_inner().unwrap()
}

/// What the log file adapter stores for these lines.
async fn log_events(
    lines: &[String],
    mode: PrivacyMode,
    salt: &str,
) -> Vec<NormalizedCrawlerEvent> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("access.log");
    tokio::fs::write(&path, lines.join("\n")).await.unwrap();
    stored(
        AccessLogAdapter::new(&path, AccessLogFormat::Combined),
        mode,
        salt,
    )
    .await
}

async fn log_ids(lines: &[String], mode: PrivacyMode, salt: &str) -> Vec<String> {
    let events = log_events(lines, mode, salt).await;
    events.into_iter().map(|e| e.raw_event_id).collect()
}

async fn log_id(line: &str, mode: PrivacyMode, salt: &str) -> String {
    let ids = log_ids(&[line.to_string()], mode, salt).await;
    assert_eq!(ids.len(), 1, "{line}");
    ids.into_iter().next().unwrap()
}

/// A combined-format line of a GPTBot hit at 09:00 plus `second`.
fn line(ip: &str, path: &str, second: u8, size: u32) -> String {
    format!(
        "{ip} - - [31/May/2026:09:00:{second:02} +0000] \"GET {path} HTTP/1.1\" 200 {size} \"-\" \"GPTBot/1.0\""
    )
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The id without its counter.
fn stem(id: &str) -> &str {
    id.rsplit_once(':').expect("counter").0
}

/// The documented id form, written out again here on purpose: the stored
/// columns in a fixed order, each as `{length in bytes}:{value},`, hashed with
/// SHA-256. `time_known` is false for a record whose time could not be read
/// (the row then holds the time of ingest, and the id holds no time).
fn id_from_stored_columns(event: &NormalizedCrawlerEvent, time_known: bool, n: u64) -> String {
    let time = if time_known {
        event.ts.timestamp_micros().to_string()
    } else {
        String::new()
    };
    let (kind, address) = match &event.client_ip {
        StoredClientIp::Raw(v) => ("raw", v.as_str()),
        StoredClientIp::Truncated(v) => ("truncated", v.as_str()),
        StoredClientIp::Hashed(v) => ("hashed", v.as_str()),
        StoredClientIp::Missing => ("none", ""),
    };
    let status = event.status.to_string();
    let fields = [
        time.as_str(),
        event.bot_id.as_str(),
        event.path.as_str(),
        status.as_str(),
        event.region.as_deref().unwrap_or(""),
        kind,
        address,
    ];
    let mut input = String::new();
    for field in fields {
        input.push_str(&format!("{}:{field},", field.len()));
    }
    format!("{}:c1:{}:{n}", event.source_adapter, sha256_hex(&input))
}

const MODES: [PrivacyMode; 3] = [
    PrivacyMode::Raw,
    PrivacyMode::Truncated,
    PrivacyMode::Hashed,
];

#[tokio::test]
async fn the_id_is_not_a_hash_of_the_raw_line() {
    let raw = line("203.0.113.99", "/docs", 0, 512);
    for mode in [PrivacyMode::Truncated, PrivacyMode::Hashed] {
        let id = log_id(&raw, mode, "a-secret-salt").await;
        assert!(
            !id.contains(&sha256_hex(&raw)),
            "{mode:?}: the id holds the SHA-256 of the raw line: {id}"
        );
    }
}

#[tokio::test]
async fn in_truncated_mode_the_hidden_part_of_the_address_does_not_change_the_id() {
    for (one, two) in [
        ("203.0.113.99", "203.0.113.7"),
        (
            "2001:db8:1:2:aaaa:bbbb:cccc:dddd",
            "2001:db8:1:2:1111:2222:3333:4444",
        ),
    ] {
        let first = log_id(&line(one, "/docs", 0, 512), PrivacyMode::Truncated, "").await;
        let second = log_id(&line(two, "/docs", 0, 512), PrivacyMode::Truncated, "").await;
        assert_eq!(
            first, second,
            "{one} and {two} are stored as the same row content"
        );
    }
    // The part that is stored still counts.
    let near = log_id(
        &line("203.0.113.99", "/docs", 0, 512),
        PrivacyMode::Truncated,
        "",
    )
    .await;
    let far = log_id(
        &line("203.0.114.99", "/docs", 0, 512),
        PrivacyMode::Truncated,
        "",
    )
    .await;
    assert_ne!(near, far);
    // Raw mode stores the whole address, so there it still counts in full.
    let first = log_id(&line("203.0.113.99", "/docs", 0, 512), PrivacyMode::Raw, "").await;
    let second = log_id(&line("203.0.113.7", "/docs", 0, 512), PrivacyMode::Raw, "").await;
    assert_ne!(first, second);
}

/// The audit's scenario. The attacker has the stored row and the whole
/// original line except the last number of the address, and tries all 256.
#[tokio::test]
async fn no_candidate_address_can_be_confirmed_from_a_truncated_row() {
    let events = log_events(
        &[line("203.0.113.99", "/docs", 0, 512)],
        PrivacyMode::Truncated,
        "",
    )
    .await;
    let row = &events[0];
    assert_eq!(
        row.client_ip,
        StoredClientIp::Truncated("203.0.113.0".into())
    );

    let mut ids_of_candidates = HashSet::new();
    let mut confirmed_by_raw_hash = Vec::new();
    for last in 0..=255u8 {
        let candidate = line(&format!("203.0.113.{last}"), "/docs", 0, 512);
        if row.raw_event_id.contains(&sha256_hex(&candidate)) {
            confirmed_by_raw_hash.push(last);
        }
        ids_of_candidates.insert(log_id(&candidate, PrivacyMode::Truncated, "").await);
    }
    assert!(
        confirmed_by_raw_hash.is_empty(),
        "the stored id confirms the last number {confirmed_by_raw_hash:?}"
    );
    // Every candidate gives the stored id, so the id singles out none of them.
    assert_eq!(
        ids_of_candidates,
        HashSet::from([row.raw_event_id.clone()]),
        "the id must be the same for all 256 candidates"
    );
    // And the id can be computed from the stored row alone.
    assert_eq!(row.raw_event_id, id_from_stored_columns(row, true, 0));
}

#[tokio::test]
async fn in_hashed_mode_the_id_follows_the_salt() {
    let raw = line("203.0.113.99", "/docs", 0, 512);
    let one = log_events(std::slice::from_ref(&raw), PrivacyMode::Hashed, "salt-one").await;
    let two = log_events(std::slice::from_ref(&raw), PrivacyMode::Hashed, "salt-two").await;
    let again = log_events(std::slice::from_ref(&raw), PrivacyMode::Hashed, "salt-one").await;
    assert_ne!(one[0].raw_event_id, two[0].raw_event_id);
    assert_eq!(one[0].raw_event_id, again[0].raw_event_id);
    // The address enters the id only as the salted hash the row stores. Without
    // the salt, a guessed address gives neither the stored hash nor the id.
    for event in [&one[0], &two[0]] {
        assert!(matches!(event.client_ip, StoredClientIp::Hashed(_)));
        assert_eq!(event.raw_event_id, id_from_stored_columns(event, true, 0));
        assert!(!event.raw_event_id.contains(&sha256_hex(&raw)));
    }
}

/// A fixed value, so a change of the id form cannot pass unseen: stored ids
/// must stay the same across requests, deployments and versions.
#[tokio::test]
async fn the_id_form_is_pinned() {
    let id = log_id(
        &line("203.0.113.99", "/docs", 0, 512),
        PrivacyMode::Truncated,
        "",
    )
    .await;
    // SHA-256 of "16:1780218000000000,13:openai-gptbot,5:/docs,3:200,0:,9:truncated,11:203.0.113.0,"
    assert_eq!(
        id,
        "web_log:c1:52633cc25adb57aefb72760fbb108293b4c3f860593dab21e2807095b58b6abe:0"
    );
}

/// A JSON record with the client address in more than one field.
fn payload(ip: &str) -> Value {
    json!({
        "timestamp": "2026-05-31T09:00:00Z",
        "user_agent": format!("Mozilla/5.0 (compatible; GPTBot/1.0; client {ip})"),
        "path": "/docs",
        "page_path": "/docs",
        "status": 200,
        "country": "NL",
        "client_ip": ip,
        "ClientIP": ip,
        "x_forwarded_for": format!("{ip}, 10.0.0.1"),
        "true_client_ip": ip,
        "referer": format!("https://example.com/?from={ip}"),
        "query": format!("ip={ip}"),
    })
}

async fn json_events(adapter: &str, ip: &str, mode: PrivacyMode) -> Vec<NormalizedCrawlerEvent> {
    let payloads = vec![payload(ip)];
    match adapter {
        "cloudflare_logpush" => {
            stored(CloudflareLogpushAdapter::from_payloads(payloads), mode, "s").await
        }
        "cloudflare_workers" => {
            stored(CloudflareWorkersAdapter::from_payloads(payloads), mode, "s").await
        }
        "fastly" => stored(FastlyAdapter::from_payloads(payloads), mode, "s").await,
        "cloudfront" => stored(CloudFrontAdapter::from_payloads(payloads), mode, "s").await,
        "ga4" => stored(Ga4Adapter::from_payloads(payloads), mode, "s").await,
        other => panic!("unknown adapter {other}"),
    }
}

const JSON_ADAPTERS: [&str; 5] = [
    "cloudflare_logpush",
    "cloudflare_workers",
    "fastly",
    "cloudfront",
    "ga4",
];

#[tokio::test]
async fn an_address_in_other_fields_of_a_json_record_does_not_reach_the_id() {
    for adapter in JSON_ADAPTERS {
        let one = json_events(adapter, "203.0.113.99", PrivacyMode::Truncated).await;
        let two = json_events(adapter, "203.0.113.7", PrivacyMode::Truncated).await;
        assert_eq!(one.len(), 1, "{adapter}");
        assert_eq!(
            one[0].raw_event_id, two[0].raw_event_id,
            "{adapter}: the id depends on the hidden part of the address"
        );
        for mode in MODES {
            let events = json_events(adapter, "203.0.113.99", mode).await;
            assert_eq!(
                events[0].raw_event_id,
                id_from_stored_columns(&events[0], true, 0),
                "{adapter} {mode:?}: the id is not made of the stored columns only"
            );
        }
    }
}

#[tokio::test]
async fn an_address_in_another_field_of_a_log_line_does_not_reach_the_id() {
    async fn id(ip: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("access.log");
        let text = format!("2026-05-31T09:00:00Z {ip} {ip},10.0.0.1 /docs?x=1 200 GPTBot/1.0");
        tokio::fs::write(&path, text).await.unwrap();
        let adapter = AccessLogAdapter::new(&path, AccessLogFormat::Custom)
            .with_custom_pattern("{ts} {ip} {forwarded_for} {path} {status} {ua}");
        let events = stored(adapter, PrivacyMode::Truncated, "").await;
        assert_eq!(
            events[0].raw_event_id,
            id_from_stored_columns(&events[0], true, 0)
        );
        events.into_iter().next().unwrap().raw_event_id
    }
    assert_eq!(id("203.0.113.99").await, id("203.0.113.7").await);

    // The combined format with a forwarded-for field added at the end.
    let with_forwarded = |ip: &str| format!("{} \"{ip}, 10.0.0.1\"", line(ip, "/docs", 0, 512));
    let one = log_id(&with_forwarded("203.0.113.99"), PrivacyMode::Truncated, "").await;
    let two = log_id(&with_forwarded("203.0.113.7"), PrivacyMode::Truncated, "").await;
    assert_eq!(one, two);
}

#[tokio::test]
async fn records_that_differ_in_what_is_stored_get_different_ids() {
    for mode in MODES {
        let lines = vec![
            line("203.0.113.99", "/docs", 0, 512),
            line("203.0.113.99", "/other", 0, 512),
            line("203.0.113.99", "/docs", 1, 512),
            line("203.0.114.99", "/docs", 0, 512),
            line("203.0.113.99", "/docs", 0, 512).replace("\" 200 ", "\" 404 "),
            line("203.0.113.99", "/docs", 0, 512).replace("GPTBot/1.0", "ClaudeBot/1.0"),
        ];
        let events = log_events(&lines, mode, "s").await;
        assert_eq!(events.len(), lines.len(), "{mode:?}");
        let stems: HashSet<&str> = events.iter().map(|e| stem(&e.raw_event_id)).collect();
        assert_eq!(stems.len(), lines.len(), "{mode:?}: {stems:?}");
        for event in &events {
            assert_eq!(
                event.raw_event_id,
                id_from_stored_columns(event, true, 0),
                "{mode:?}"
            );
        }
    }
}

/// Equal records in one batch are still all stored, and a repeat of the batch
/// gets the same ids. Records that differ only in something the row does not
/// store (here the response size) are equal records.
#[tokio::test]
async fn equal_stored_content_in_one_batch_keeps_a_counter() {
    for mode in MODES {
        let lines = vec![
            line("203.0.113.99", "/docs", 0, 512),
            line("203.0.113.99", "/docs", 0, 512),
            line("203.0.113.99", "/other", 0, 512),
            line("203.0.113.99", "/docs", 0, 9999),
        ];
        let ids = log_ids(&lines, mode, "s").await;
        let unique: HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), 4, "{mode:?}: {ids:?}");
        assert!(ids[0].ends_with(":0") && ids[1].ends_with(":1"), "{ids:?}");
        assert!(ids[2].ends_with(":0") && ids[3].ends_with(":2"), "{ids:?}");
        assert_eq!(stem(&ids[0]), stem(&ids[1]));
        assert_eq!(stem(&ids[0]), stem(&ids[3]));
        assert_eq!(log_ids(&lines, mode, "s").await, ids, "{mode:?}");
    }
    // Truncated mode: two addresses with the same stored form in one batch.
    let lines = vec![
        line("203.0.113.99", "/docs", 0, 512),
        line("203.0.113.7", "/docs", 0, 512),
    ];
    let ids = log_ids(&lines, PrivacyMode::Truncated, "").await;
    assert_eq!(stem(&ids[0]), stem(&ids[1]));
    assert!(ids[0].ends_with(":0") && ids[1].ends_with(":1"), "{ids:?}");
}

/// The same line under another privacy mode is another stored content, so it
/// gets another id. A record without an address is the same in every mode.
#[tokio::test]
async fn another_privacy_mode_gives_another_id_when_there_is_an_address() {
    let raw = line("203.0.113.99", "/docs", 0, 512);
    let mut ids = HashSet::new();
    for mode in MODES {
        ids.insert(log_id(&raw, mode, "s").await);
    }
    assert_eq!(ids.len(), 3, "{ids:?}");

    let no_address = json!({
        "timestamp": "2026-05-31T09:00:00Z", "user_agent": "GPTBot", "path": "/docs",
    });
    let mut ids = HashSet::new();
    for (mode, salt) in [
        (PrivacyMode::Raw, "s"),
        (PrivacyMode::Truncated, "s"),
        (PrivacyMode::Hashed, "s"),
        (PrivacyMode::Hashed, "another-salt"),
    ] {
        let events = stored(
            FastlyAdapter::from_payloads(vec![no_address.clone()]),
            mode,
            salt,
        )
        .await;
        assert_eq!(events[0].client_ip, StoredClientIp::Missing);
        assert_eq!(
            events[0].raw_event_id,
            id_from_stored_columns(&events[0], true, 0)
        );
        ids.insert(events[0].raw_event_id.clone());
    }
    assert_eq!(ids.len(), 1, "{ids:?}");
}

/// A line whose time cannot be read is stored with the time of ingest. That
/// time changes with every post, so it is not part of the id: the same line
/// posted again must get the same id.
#[tokio::test]
async fn a_line_without_a_readable_time_keeps_its_id() {
    let raw =
        line("203.0.113.99", "/docs", 0, 512).replace("31/May/2026:09:00:00 +0000", "no time");
    let first = log_events(std::slice::from_ref(&raw), PrivacyMode::Truncated, "").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let second = log_events(std::slice::from_ref(&raw), PrivacyMode::Truncated, "").await;
    assert_ne!(first[0].ts, second[0].ts);
    assert_eq!(first[0].raw_event_id, second[0].raw_event_id);
    assert_eq!(
        first[0].raw_event_id,
        id_from_stored_columns(&first[0], false, 0)
    );
    assert!(!first[0].raw_event_id.contains(&sha256_hex(&raw)));
    // The bracket text is not hashed either: an address written there stays out.
    let bracket = |ip: &str| raw.replace("no time", ip);
    let one = log_id(&bracket("2001:db8::99"), PrivacyMode::Truncated, "").await;
    assert_eq!(one, first[0].raw_event_id);
}

/// An id from the source system is kept as it is, in every mode.
#[tokio::test]
async fn an_id_from_the_source_system_is_kept() {
    for mode in MODES {
        let mut record = payload("203.0.113.99");
        record["ray_id"] = json!("ray-1");
        let events = stored(
            CloudflareLogpushAdapter::from_payloads(vec![record]),
            mode,
            "s",
        )
        .await;
        assert_eq!(events[0].raw_event_id, "ray-1");
    }
}
