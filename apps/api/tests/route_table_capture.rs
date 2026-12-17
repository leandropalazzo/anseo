#[path = "support/route_table.rs"]
mod support;
use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use std::collections::BTreeSet;
use std::sync::Arc;

#[tokio::test]
async fn capture() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__route_table__")
        .unwrap();
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool)),
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    );
    let app = support::probe_router(router(state));
    let mut table = BTreeSet::new();
    for r in support::scan_source_routes() {
        let mut hit = false;
        for cand in support::mounted_candidates(&r.path) {
            let st = support::probe(&app, &r.method, &cand).await;
            if support::is_routed(st) {
                table.insert((r.method.clone(), cand));
                hit = true;
            }
        }
        assert!(hit, "unmounted: {r:?}");
    }
    std::fs::write(support::fixture_path(), support::render_route_table(&table)).unwrap();
    println!("captured {} routes", table.len());
}
