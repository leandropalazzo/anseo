//! Story 66.1 AC6 — `ResendTransport` against a local mock. Never calls Resend.

use std::time::Duration;

use anseo_comms::resend::{idempotency_key, ResendTransport};
use anseo_comms::template::{Message, TransactionalTemplate};
use anseo_comms::transport::Transport;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "re_test_SECRET_key";

fn transport(server: &MockServer) -> ResendTransport {
    ResendTransport::new(
        KEY,
        "Anseo <hello@anseo.ai>",
        "support@anseo.ai",
        server.uri(),
    )
    .unwrap()
    .with_base_backoff(Duration::from_millis(1))
}

fn message() -> Message {
    TransactionalTemplate::DomainVerification {
        verify_url: "https://x.test/verify/<abc>".into(),
    }
    .build("verify@mail.x.test", "owner@acme.test")
    .unwrap()
    .with_event_id("event_01ABC")
}

async fn keys(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.headers["idempotency-key"].to_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn sends_the_expected_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/emails"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .and(body_partial_json(serde_json::json!({
            "from": "Anseo <hello@anseo.ai>",
            "to": ["owner@acme.test"],
            "reply_to": "support@anseo.ai",
            "subject": "Verify your domain",
            "tags": [
                {"name": "template", "value": "domain_verification"},
                {"name": "stream", "value": "transactional"},
            ],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "1"})))
        .expect(1)
        .mount(&server)
        .await;

    transport(&server).send(&message()).await.expect("sent");

    let requests = server.received_requests().await.unwrap();
    let body: serde_json::Value = requests[0].body_json().unwrap();
    assert!(body["text"].as_str().unwrap().contains("/verify/<abc>"));
    let html = body["html"].as_str().unwrap();
    assert!(html.contains("&lt;abc&gt;") && !html.contains("<abc>"));
    assert_eq!(keys(&server).await, vec![idempotency_key(&message())]);
}

#[tokio::test]
async fn retries_429_and_5xx_with_the_same_key() {
    let server = MockServer::start().await;
    for status in [429, 503] {
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status))
            .up_to_n_times(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    transport(&server)
        .send(&message())
        .await
        .expect("third try");
    let sent = keys(&server).await;
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|k| k == &sent[0]));
}

#[tokio::test]
async fn retries_are_bounded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let err = transport(&server).send(&message()).await.unwrap_err();
    assert!(err.to_string().contains("HTTP 500"));
    assert_eq!(keys(&server).await.len(), 4);
}

#[tokio::test]
async fn permanent_4xx_fails_at_once_without_leaking() {
    for status in [400, 401, 403, 409, 422] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(serde_json::json!({
                    "name": "validation_error",
                    "message": format!("bad {KEY} for owner@acme.test"),
                })),
            )
            .mount(&server)
            .await;
        let err = transport(&server).send(&message()).await.unwrap_err();
        let shown = format!("{err} {err:?}");
        assert!(shown.contains("validation_error"));
        assert!(!shown.contains("SECRET") && !shown.contains("owner@acme.test"));
        assert_eq!(keys(&server).await.len(), 1, "{status}");
    }
}

#[test]
fn idempotency_key_follows_event_template_and_recipient() {
    let base = message();
    let mut reworded = base.clone();
    reworded.body.push_str("changed");
    assert_eq!(idempotency_key(&base), idempotency_key(&reworded));
    let other_event = base.clone().with_event_id("event_02");
    assert_ne!(idempotency_key(&base), idempotency_key(&other_event));
    let mut other_recipient = base.clone();
    other_recipient.to = "billing@acme.test".into();
    assert_ne!(idempotency_key(&base), idempotency_key(&other_recipient));
}
