#[path = "support/route_table.rs"]
mod support;
use std::collections::BTreeSet;
use std::sync::Arc;
use anseo_api::{router, AppState};
use anseo_core::ProjectId;

#[tokio::test]
async fn capture() {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(std::time::Duration::from_millis(250)).connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__route_table__").unwrap();
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    let state = AppState {
        storage: Arc::new(anseo_storage::Storage::from_pool(pool)),
        project_id: ProjectId::new(),
        events,
        config: None,
        provider_registry: None,
        configured_project: Arc::new("default".to_string()),
        setup_install_state: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
        serve_info: None,
        loaded_plugins: Arc::new(Vec::new()),
        rate_limit: anseo_api::middleware::rate_limit::RateLimitStore::new(),
    };
    let app = support::probe_router(router(state));
    let mut table = BTreeSet::new();
    for r in support::scan_source_routes() {
        let mut hit = false;
        for cand in support::mounted_candidates(&r.path) {
            let st = support::probe(&app, &r.method, &cand).await;
            if support::is_routed(st) { table.insert((r.method.clone(), cand)); hit = true; }
        }
        assert!(hit, "unmounted: {r:?}");
    }
    std::fs::write(support::fixture_path(), support::render_route_table(&table)).unwrap();
    println!("captured {} routes", table.len());
}
