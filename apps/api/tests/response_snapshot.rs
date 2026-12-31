//! Story 57.1 AC 3 (snapshot): response snapshot for the public anseo-api.
//!
//! This test rebuilds the response snapshot and asserts it equals the committed
//! fixture `tests/fixtures/response_snapshot.txt`. Regenerate with:
//!
//! ```text
//! ANSEO_UPDATE_RESPONSE_SNAPSHOT=1 \
//! DATABASE_URL=postgres://<user>@localhost:5432/<disposable db> \
//! ANSEO_DISABLE_KEYRING=1 \
//! cargo test -p anseo-api --test response_snapshot -- --include-ignored
//! ```

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

#[path = "support/response_snapshot.rs"]
mod response_snapshot;
#[path = "support/route_table.rs"]
mod route_table;

use std::sync::Arc;

use anseo_api::{router, AppState};

fn build_app(pool: &sqlx::PgPool, project_id: anseo_core::ProjectId) -> axum::Router {
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    router(AppState::new(
        Arc::new(restricted::app_storage(pool)),
        project_id,
        events,
        Arc::new(response_snapshot::SNAPSHOT_BRAND.to_string()),
    ))
}

/// Rebuild the response snapshot and assert it equals the committed fixture.
/// Run twice to verify normalisation is complete (both outputs must be equal).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn responses_match_committed_snapshot(pool: sqlx::PgPool) {
    anseo_core::forbid_keyring();
    std::env::set_var(
        "ANSEO_OPERATOR_API_KEY",
        response_snapshot::SNAPSHOT_OPERATOR_KEY,
    );
    std::env::remove_var("ANSEO_TEST_MODE");

    let pid = anseo_core::project_id_for_name(response_snapshot::SNAPSHOT_BRAND);
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: pid,
            name: response_snapshot::SNAPSHOT_BRAND.into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let plain = response_snapshot::SNAPSHOT_PROJECT_KEY;
    assert!(anseo_core::api_key::looks_like_key(plain));
    storage
        .api_keys()
        .insert(
            pid,
            "snapshot",
            &anseo_core::api_key::sha256_hex(plain),
            &plain[5..13],
        )
        .await
        .unwrap();

    // First run.
    let run1 = response_snapshot::snapshot(
        &build_app(&pool, pid),
        &build_app(&pool, pid),
        response_snapshot::SNAPSHOT_BRAND,
    )
    .await;

    // Second run: must be byte-for-byte identical (proves normalisation is complete).
    let run2 = response_snapshot::snapshot(
        &build_app(&pool, pid),
        &build_app(&pool, pid),
        response_snapshot::SNAPSHOT_BRAND,
    )
    .await;

    assert_eq!(
        run1, run2,
        "snapshot is not deterministic — normalisation is incomplete; \
         check for raw ULIDs/UUIDs in URL query strings or response bodies"
    );

    if std::env::var("ANSEO_UPDATE_RESPONSE_SNAPSHOT").as_deref() == Ok("1") {
        std::fs::write(response_snapshot::snapshot_fixture_path(), &run1)
            .expect("write snapshot fixture");
        println!("snapshot regenerated ({} lines)", run1.lines().count());
    } else {
        let committed = std::fs::read_to_string(response_snapshot::snapshot_fixture_path())
            .expect("read committed snapshot fixture");
        assert_eq!(
            run1, committed,
            "response snapshot drift; regenerate with ANSEO_UPDATE_RESPONSE_SNAPSHOT=1"
        );
    }
}
