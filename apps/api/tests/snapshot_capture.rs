#[path = "support/response_snapshot.rs"]
mod response_snapshot;
#[path = "support/route_table.rs"]
mod route_table;
use anseo_api::{router, AppState};
use std::sync::Arc;

fn state(pool: sqlx::PgPool, project_id: anseo_core::ProjectId) -> AppState {
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(response_snapshot::SNAPSHOT_BRAND.to_string()),
    )
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn capture_snapshot(pool: sqlx::PgPool) {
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
    let a = router(state(pool.clone(), pid));
    let b = router(state(pool.clone(), pid));
    let out = response_snapshot::snapshot(&a, &b, response_snapshot::SNAPSHOT_BRAND).await;
    let target = std::env::var("SNAP_OUT").unwrap();
    std::fs::write(target, out).unwrap();
}
