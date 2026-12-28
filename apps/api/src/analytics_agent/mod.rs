//! Citation Intelligence Analytics Agent (Story 69.1): a server-side,
//! OpenAI-compatible (vLLM-ready) client that only ever selects governed
//! recipes. SQL never comes from the model.

pub mod client;
pub mod config;
pub mod orchestrator;
pub mod projection;
pub mod ssrf;

pub use config::{AnalyticsAgentConfig, LlmEndpoint};
