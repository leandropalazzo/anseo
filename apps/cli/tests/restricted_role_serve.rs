//! Story 70.5 — `anseo serve` runs the API and the worker loop in one process
//! as a LOGIN NOSUPERUSER NOBYPASSRLS role.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::time::{Duration, Instant};

use restricted::{free_port, runtime_role, tenant, Binary};
use sqlx::PgPool;

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn serve_starts_the_api_and_the_worker(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    let role = runtime_role(&pool).await;
    let port = free_port();
    let mut server = Binary::spawn(
        env!("CARGO_BIN_EXE_anseo"),
        &["serve", "--bind", &format!("0.0.0.0:{port}")],
        &[("DATABASE_URL", &role.url()), ("ANSEO_ENV", "production")],
    );

    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/healthz");
    let deadline = Instant::now() + Duration::from_secs(60);
    for key in [&a.key, &b.key] {
        loop {
            let request = client.get(&url).header("X-Anseo-API-Key", key);
            if let Ok(response) = request.send().await {
                assert_eq!(response.status(), reqwest::StatusCode::OK);
                break;
            }
            assert!(server.exit().is_none(), "exited:\n{}", server.log());
            assert!(Instant::now() < deadline, "no answer:\n{}", server.log());
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    // One more poll tick after the first.
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(server.exit().is_none(), "exited:\n{}", server.log());
    let log = server.log();
    assert!(log.contains("worker.ready"), "{log}");
    for failure in ["permission denied", "row-level security", "_failed"] {
        assert!(!log.contains(failure), "{failure}:\n{log}");
    }
}
