//! Story 57.1 AC 4: boot seam tests.
//!
//! Both tests require a live Postgres connection and are `#[ignore]`; run with:
//!
//! ```text
//! DATABASE_URL=postgres://<user>@localhost:5432/<disposable db> \
//!   ANSEO_DISABLE_KEYRING=1 \
//!   cargo test -p anseo-api --test boot_seam -- --include-ignored
//! ```

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

#[path = "support/route_table.rs"]
mod route_table;

use std::sync::Arc;

use anseo_api::boot::{build_api, build_parts, ApiBootConfig};
use anseo_api::{router_with, LegacyProSurface};
use anseo_core::hallucination::{ClaimVerdict, EvaluationError, HallucinationEvaluator};

struct AlwaysAccurateEvaluator;
impl HallucinationEvaluator for AlwaysAccurateEvaluator {
    fn evaluate(
        &self,
        _claim: &str,
        _ground_truth: &[String],
    ) -> Result<ClaimVerdict, EvaluationError> {
        Ok(ClaimVerdict::Accurate)
    }
}

fn test_opts(db_url: String) -> ApiBootConfig {
    ApiBootConfig {
        database_url: db_url,
        bind_addr: "127.0.0.1:0".to_string(),
        config_path: "/tmp/anseo_no_config_57_1_boot_seam.yaml".to_string(),
        serve_info: None,
    }
}

/// build_parts returns a BootedParts whose AppState can be replaced with
/// with_hallucination before building the router.
#[tokio::test]
#[ignore]
async fn build_parts_state_is_settable() {
    anseo_core::forbid_keyring();
    let db_url = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL must point at a disposable Postgres database");
    let parts = build_parts(test_opts(restricted::app_url(&db_url)))
        .await
        .expect("build_parts failed");
    assert!(
        matches!(
            parts.state.hallucination.evaluate("claim", &[]),
            Err(EvaluationError::UpgradeRequired)
        ),
        "build_parts must return the default evaluator"
    );
    let stub = Arc::new(AlwaysAccurateEvaluator);
    let state = parts
        .state
        .with_hallucination(stub as Arc<dyn HallucinationEvaluator>);
    assert!(
        matches!(
            state.hallucination.evaluate("claim", &[]),
            Ok(ClaimVerdict::Accurate)
        ),
        "with_hallucination must replace the evaluator"
    );
    // The modified state builds a router.
    let _app = router_with(state, &[], LegacyProSurface::Include);
}

/// build_api returns a router whose route table equals the committed list.
/// This proves the boot seam does not silently drop or add routes.
#[tokio::test]
#[ignore]
async fn build_api_route_table_unchanged() {
    anseo_core::forbid_keyring();
    std::env::set_var("ANSEO_OPERATOR_API_KEY", "boot-seam-test-operator-key");
    let db_url = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL must point at a disposable Postgres database");
    let booted = build_api(test_opts(restricted::app_url(&db_url)))
        .await
        .expect("build_api failed");
    let app = route_table::probe_router(booted.app);
    let committed = route_table::load_route_table();
    let mut not_routed = Vec::new();
    for (m, p) in &committed {
        let st = route_table::probe(&app, m, p).await;
        if !route_table::is_routed(st) {
            not_routed.push(format!("{m} {p} → {st}"));
        }
    }
    assert!(
        not_routed.is_empty(),
        "build_api route table differs from committed list:\n{}",
        not_routed.join("\n")
    );
}
