//! AI-crawler observability ingestion and metrics.
//!
//! Crawler hits are high-volume append data with source-adapter idempotency,
//! privacy-mode handling, and bot identity verification, so they live outside
//! the generic analytics crate.
//!
//! An event is stored once per `(project_id, source_adapter, raw_event_id)`.
//! The event id is the source system's own id when the record has one, and
//! otherwise a hash of the event's stored content plus a counter for equal
//! records in the same batch (see [`ContentIds`]). It is never the record's
//! position, and it is never a hash of the raw record: the client address is
//! in it only in the form privacy mode stores.

pub mod adapters;
pub mod bot_identity;
pub mod metrics;
pub mod model;
pub mod sink;

pub use adapters::{
    AccessLogAdapter, AccessLogFormat, AdapterCursor, CloudFrontAdapter, CloudflareLogpushAdapter,
    CloudflareWorkersAdapter, FastlyAdapter, Ga4Adapter, IngestAdapter,
};
pub use bot_identity::{BotRangeVerifier, CidrRange};
pub use metrics::{CrawlerMetrics, MetricsParams, MetricsStore};
pub use model::{
    ContentIds, CrawlerIngestError, NormalizedCrawlerEvent, PrivacyMode, RawCrawlerHit,
    StoredClientIp,
};
pub use sink::{IngestSink, PostgresCrawlerSink};

#[cfg(feature = "clickhouse")]
pub use sink::ClickHouseCrawlerSink;
