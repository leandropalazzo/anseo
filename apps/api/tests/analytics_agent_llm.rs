//! Story 69.1 — the OpenAI-compatible client and bounded tool loop against a
//! mock `/v1/chat/completions`. No database: every path here is decided before
//! a recipe query could run.

use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anseo_analytics::semantic::RunContext;
use anseo_api::analytics_agent::client::{LlmClient, UpstreamError};
use anseo_api::analytics_agent::orchestrator::{Agent, AgentError, Answer, NO_MATCH_ANSWER};
use anseo_api::analytics_agent::projection::{OUTPUT_BUDGET, SCHEMA_BUDGET};
use anseo_api::analytics_agent::{AnalyticsAgentConfig, LlmEndpoint};
use anseo_core::Secret;
use anseo_storage::Storage;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-canary-operator-7f3a91";

fn endpoint(server: &MockServer, model: &str) -> LlmEndpoint {
    LlmEndpoint::operator(&format!("{}/v1/", server.uri()), KEY, model).expect("valid endpoint")
}

#[derive(Clone)]
struct SharedLogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

static GLOBAL_LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();

struct Logs {
    buf: Arc<Mutex<Vec<u8>>>,
    start: usize,
}

impl Logs {
    fn capture() -> Self {
        let buf = GLOBAL_LOGS
            .get_or_init(|| {
                let buf = Arc::new(Mutex::new(Vec::new()));
                let writer = SharedLogWriter(buf.clone());
                let _ = tracing::subscriber::set_global_default(
                    tracing_subscriber::fmt()
                        .with_max_level(tracing::Level::TRACE)
                        .with_ansi(false)
                        .with_writer(move || writer.clone())
                        .finish(),
                );
                buf
            })
            .clone();
        let start = buf.lock().unwrap().len();
        Self { buf, start }
    }

    fn text(&self) -> String {
        let guard = self.buf.lock().unwrap();
        String::from_utf8_lossy(&guard[self.start..]).into_owned()
    }
}

/// A pool that never connects: these tests must not need a database.
fn storage() -> Storage {
    Storage::from_pool(
        PgPoolOptions::new()
            .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__analytics_agent__")
            .expect("connect_lazy performs no IO"),
    )
}

async fn ask(
    server: &MockServer,
    model: &str,
    question: &str,
    timeout: Duration,
) -> Result<Answer, AgentError> {
    let storage = storage();
    let mut config = AnalyticsAgentConfig::default();
    config.timeout = timeout;
    let visible =
        |_: Uuid| -> Pin<Box<dyn Future<Output = bool> + Send>> { Box::pin(async { true }) };
    let agent = Agent {
        storage: &storage,
        config: &config,
        client: LlmClient::new(endpoint(server, model), false, None).expect("client"),
        context: RunContext {
            org_id: Uuid::new_v4(),
            default_brand: Uuid::new_v4(),
        },
        brand_visible: &visible,
        key_bound: false,
        granted: vec![],
        secrets: vec![Secret::new(KEY)],
    };
    agent.answer(question).await
}

fn text_reply(text: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"role": "assistant", "content": text}}],
        "usage": {"prompt_tokens": 100, "completion_tokens": 10}
    }))
}

fn tool_reply(calls: &[(&str, Value)]) -> ResponseTemplate {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(i, (name, args))| {
            json!({"id": format!("call_{i}"), "type": "function",
                   "function": {"name": name, "arguments": args.to_string()}})
        })
        .collect();
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"role": "assistant", "content": null, "tool_calls": calls}}]
    }))
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .expect("request recording is on")
        .iter()
        .map(|r| serde_json::from_slice(&r.body).expect("JSON body"))
        .collect()
}

/// Serverless and vLLM differ only in endpoint values: path, Bearer header,
/// model, strict tools, a tool call then a final answer, and bounded data.
#[tokio::test]
async fn serverless_and_vllm_use_the_same_wire_contract() {
    for model in ["qwen3.7-flash", "Qwen/Qwen3.6-35B-A3B"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(tool_reply(&[(
                "search_recipes",
                json!({"query": "citation drop", "topic": null, "limit": 2}),
            )]))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(text_reply("Nothing to run."))
            .mount(&server)
            .await;

        let answer = ask(&server, model, "why did we drop?", Duration::from_secs(10))
            .await
            .expect("answer");
        // No recipe ran, so the model's text is replaced by the fixed reply.
        assert_eq!(answer.answer, NO_MATCH_ANSWER);
        assert!(answer.widget.is_none());
        assert!(!answer.suggested_recipes.is_empty());

        let sent = bodies(&server).await;
        assert_eq!(sent.len(), 2);
        let first = &sent[0];
        assert_eq!(first["model"], model);
        assert_eq!(first["max_tokens"], 1024);
        let tools = first["tools"].as_array().expect("tools");
        assert_eq!(tools.len(), 4);
        for tool in tools {
            assert_eq!(tool["function"]["strict"], true);
            assert_eq!(
                tool["function"]["parameters"]["additionalProperties"],
                false
            );
        }

        let messages = sent[1]["messages"].as_array().expect("messages");
        let schema_bytes = messages[1]["content"].as_str().expect("catalog").len()
            + first["tools"].to_string().len();
        let tool_bytes: usize = messages
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].as_str().unwrap_or_default().len())
            .sum();
        assert!(schema_bytes <= SCHEMA_BUDGET);
        assert!(tool_bytes > 0 && schema_bytes + tool_bytes <= SCHEMA_BUDGET + OUTPUT_BUDGET);
        for body in &sent {
            assert!(!body.to_string().contains(KEY), "key in a request body");
        }
    }
}

#[tokio::test]
async fn rejected_tool_calls_run_nothing_and_are_not_replayed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(tool_reply(&[
            ("run_sql", json!({"sql": "SELECT * FROM organizations"})),
            (
                "run_recipe",
                json!({"recipe_id": "provider_sov_comparison", "sql": "DROP TABLE citations"}),
            ),
        ]))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(text_reply("done"))
        .mount(&server)
        .await;

    // The database is unreachable, so any query would surface as an error.
    let answer = ask(&server, "m", "drop it", Duration::from_secs(10))
        .await
        .expect("no query was attempted");
    assert_eq!(answer.answer, NO_MATCH_ANSWER);
    let replay = bodies(&server).await[1].to_string();
    assert!(!replay.contains("DROP TABLE"), "{replay}");
    assert!(!replay.contains("FROM organizations"), "{replay}");
}

#[tokio::test]
async fn a_model_that_never_stops_calling_tools_is_cut_off_at_four_calls() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(tool_reply(&[("list_metrics", json!({"query": null}))]))
        .mount(&server)
        .await;
    let answer = ask(&server, "m", "loop", Duration::from_secs(10))
        .await
        .expect("answer");
    assert_eq!(answer.answer, NO_MATCH_ANSWER);
    assert_eq!(bodies(&server).await.len(), 4);
}

#[tokio::test]
async fn upstream_failures_are_classified_without_leaking_bodies() {
    let leak = format!("upstream secret echo {KEY}");
    let logs = Logs::capture();
    for (template, expected, attempts) in [
        (
            ResponseTemplate::new(500).set_body_string(leak.clone()),
            UpstreamError::Status(500),
            2,
        ),
        (
            ResponseTemplate::new(401).set_body_string(leak.clone()),
            UpstreamError::Status(401),
            1,
        ),
        (
            ResponseTemplate::new(429).insert_header("retry-after", "17"),
            UpstreamError::RateLimited {
                retry_after_seconds: Some(17),
            },
            1,
        ),
        (
            ResponseTemplate::new(200).set_body_string(leak.clone()),
            UpstreamError::Malformed,
            1,
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(template)
            .mount(&server)
            .await;
        let error = ask(&server, "m", "q", Duration::from_secs(10))
            .await
            .err()
            .expect("error");
        assert_eq!(error, AgentError::Upstream(expected));
        assert!(!format!("{error:?}").contains(KEY));
        assert_eq!(bodies(&server).await.len(), attempts, "{expected:?}");
    }
    let captured = logs.text();
    assert!(!captured.is_empty(), "log capture is active");
    assert!(!captured.contains(KEY), "key in logs");
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let target = MockServer::start().await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("location", format!("{}/v1/chat/completions", target.uri())),
        )
        .mount(&server)
        .await;
    let error = ask(&server, "m", "q", Duration::from_secs(10))
        .await
        .err()
        .expect("error");
    assert_eq!(error, AgentError::Upstream(UpstreamError::Status(307)));
    assert!(bodies(&target).await.is_empty());
}

#[tokio::test]
async fn the_overall_deadline_applies() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(text_reply("late").set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let error = ask(&server, "m", "q", Duration::from_millis(200))
        .await
        .err()
        .expect("error");
    assert_eq!(error, AgentError::Upstream(UpstreamError::Timeout));
}

#[test]
fn configuration_debug_output_never_contains_the_key() {
    let config = AnalyticsAgentConfig::from_lookup(|name| match name {
        "ANSEO_ANALYTICS_LLM_BASE_URL" => Some("https://llm.example.test/v1".into()),
        "ANSEO_ANALYTICS_LLM_API_KEY" => Some(KEY.into()),
        "ANSEO_ANALYTICS_LLM_MODEL" => Some("m".into()),
        _ => None,
    });
    assert!(config.default_endpoint.is_some());
    assert!(!format!("{config:?}").contains(KEY));
    assert!(!format!("{:?}", Arc::new(config)).contains(KEY));
}

#[tokio::test]
async fn a_recipe_beyond_the_callers_capabilities_is_never_executed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(tool_reply(&[(
            "run_recipe",
            json!({"recipe_id": "credit_burn_and_margin_forecast", "parameters": {}}),
        )]))
        .mount(&server)
        .await;

    // The database is unreachable, so any query would surface differently.
    let outcome = ask(&server, "m", "credit burn?", Duration::from_secs(10)).await;
    assert!(matches!(outcome, Err(AgentError::RecipeForbidden)));
    assert_eq!(
        bodies(&server).await.len(),
        1,
        "no result reaches the model"
    );
}
