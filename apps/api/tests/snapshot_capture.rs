#[path = "support/route_table.rs"]
mod route_table;
#[path = "support/response_snapshot.rs"]
mod response_snapshot;
use std::sync::Arc;
use anseo_api::{router, AppState};

fn state(pool: sqlx::PgPool, project_id: anseo_core::ProjectId) -> AppState {
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    AppState {
        storage: Arc::new(anseo_storage::Storage::from_pool(pool)),
        project_id,
        events,
        config: None,
        provider_registry: None,
        configured_project: Arc::new(response_snapshot::SNAPSHOT_BRAND.to_string()),
        setup_install_state: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
        serve_info: None,
        loaded_plugins: Arc::new(Vec::new()),
        rate_limit: anseo_api::middleware::rate_limit::RateLimitStore::new(),
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn capture_snapshot(pool: sqlx::PgPool) {
    std::env::set_var("ANSEO_OPERATOR_API_KEY", response_snapshot::SNAPSHOT_OPERATOR_KEY);
    std::env::remove_var("ANSEO_TEST_MODE");
    let pid = anseo_core::project_id_for_name(response_snapshot::SNAPSHOT_BRAND);
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage.projects().insert(&anseo_storage::models::ProjectRow { id: pid, name: response_snapshot::SNAPSHOT_BRAND.into(), organization_id: None, tenant_id: None, created_at: chrono::Utc::now() }).await.unwrap();
    let plain = response_snapshot::SNAPSHOT_PROJECT_KEY;
    assert!(anseo_core::api_key::looks_like_key(plain));
    storage.api_keys().insert(pid, "snapshot", &anseo_core::api_key::sha256_hex(plain), &plain[5..13]).await.unwrap();
    let a = router(state(pool.clone(), pid));
    let b = router(state(pool.clone(), pid));
    let out = response_snapshot::snapshot(&a, &b, response_snapshot::SNAPSHOT_BRAND).await;
    let target = std::env::var("SNAP_OUT").unwrap();
    std::fs::write(target, out).unwrap();
}
