//! Story 66.1 AC6 — a Resend send, successful or not, lands in the comms audit
//! log without the API key.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use anseo_comms::dispatch::{DispatchResult, Dispatcher};
use anseo_comms::recipient_hash;
use anseo_comms::resend::ResendTransport;
use anseo_comms::template::TransactionalTemplate;
use sqlx::PgPool;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn outcome_is_audited(pool: PgPool) {
    let runtime = restricted::app_pool(&pool);
    for (status, outcome) in [(200, "sent"), (422, "failed")] {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::method("POST"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let transport =
            ResendTransport::new("re_SECRET", "a@x.test", "s@x.test", server.uri()).unwrap();
        let email = format!("{outcome}@acme.test");
        let message = TransactionalTemplate::VerificationRevoked {
            domain: "acme.test".into(),
        }
        .build("from@x.test", &email)
        .unwrap();
        let recipient = recipient_hash(&email);

        let result = Dispatcher::new(&runtime, &transport)
            .send_transactional(&recipient, "verification_revoked", None, &message)
            .await
            .unwrap();
        assert_eq!(result == DispatchResult::Sent, status == 200);

        let (logged, error): (String, Option<String>) =
            sqlx::query_as("SELECT outcome, error FROM comms_send_log WHERE recipient_hash = $1")
                .bind(&recipient)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(logged, outcome);
        assert!(!error.unwrap_or_default().contains("SECRET"));
    }
}
