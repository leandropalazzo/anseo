//! Regression tests for provider API-key setup handlers and keyring availability.
//!
//! This test binary intentionally never calls `anseo_core::forbid_keyring()` so
//! it can verify that live setup handlers leave OS-keychain access enabled for
//! the process while removing entries from the keyring leg on revoke.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::path::Path;
use std::sync::Arc;

use anseo_core::api_key::sha256_hex;
use anseo_core::{
    ChainedStore, InMemoryStore, ProjectId, Secret, SecretStore, SecretStoreError,
    AGE_PASSPHRASE_ENV,
};
use anseo_storage::Storage;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use sqlx::PgPool;
use tower::ServiceExt as _;

use anseo_api::{router, AppState};

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvRestore {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|&k| (k, std::env::var(k).ok())).collect();
        Self { saved }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

/// Stands in for the OS keyring leg inside a `ChainedStore` so tests can verify
/// that `POST /v1/setup/api-keys/:provider/revoke` clears the keyring entry
/// without touching the developer machine's real keychain.
struct MockKeyringLeg {
    inner: Arc<InMemoryStore>,
}

impl SecretStore for MockKeyringLeg {
    fn get(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        self.inner.get(provider)
    }

    fn set(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        self.inner.set(provider, secret)
    }

    fn remove(&self, provider: &str) -> Result<(), SecretStoreError> {
        self.inner.remove(provider)
    }

    fn backend_name(&self) -> &'static str {
        "keyring"
    }

    fn is_durable(&self) -> bool {
        true
    }
}

async fn seed_project_and_key(pool: &PgPool, brand: &str, raw_key: &str) -> ProjectId {
    let pid = anseo_core::project_id_for_name(brand);
    let storage = Storage::from_pool(pool.clone());
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: pid,
            name: brand.to_string(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("seed project");
    storage
        .api_keys()
        .insert(pid, "regression", &sha256_hex(raw_key), &raw_key[6..14])
        .await
        .expect("seed project api key");
    pid
}

fn state_for(pool: PgPool, pid: ProjectId, brand: &str) -> AppState {
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    AppState::new(
        Arc::new(restricted::app_storage(&pool)),
        pid,
        events,
        Arc::new(brand.to_string()),
    )
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn setup_set_and_revoke_leave_keyring_enabled(pool: PgPool) {
    let _guard = ENV_LOCK.lock().await;
    let _restore = EnvRestore::capture(&[
        anseo_core::secret_store::DISABLE_KEYRING_ENV,
        anseo_core::legacy_compat::LEGACY_DISABLE_KEYRING_ENV[0],
        "XDG_CONFIG_HOME",
        AGE_PASSPHRASE_ENV,
    ]);

    assert!(
        !anseo_core::keyring_forbidden(),
        "keyring must start enabled in a fresh process"
    );

    // Without ANSEO_DISABLE_KEYRING, default_chain() starts with the keyring leg.
    std::env::remove_var(anseo_core::secret_store::DISABLE_KEYRING_ENV);
    std::env::remove_var(anseo_core::legacy_compat::LEGACY_DISABLE_KEYRING_ENV[0]);
    assert_eq!(
        anseo_core::default_chain().leg_names().first().copied(),
        Some("keyring"),
        "default_chain must include the keyring leg when keyring is enabled"
    );

    // Steer the live default_chain() calls inside the handlers to a temporary
    // age-file so this test does not prompt or pollute the host OS keychain.
    let tmp = std::env::temp_dir().join(format!(
        "anseo-keyring-reg-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&tmp).expect("create temp xdg dir");
    std::env::set_var(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1");
    std::env::set_var("XDG_CONFIG_HOME", &tmp);
    std::env::set_var(AGE_PASSPHRASE_ENV, "regression-test-passphrase");

    const BRAND: &str = "setup-keyring-regression-brand";
    const KEY: &str = "anseo_SetupKeyringRegKey00000000000000";
    let pid = seed_project_and_key(&pool, BRAND, KEY).await;
    let app = router(state_for(pool, pid, BRAND));

    // 1. POST /v1/setup/api-keys/openai (set)
    let set_req = Request::builder()
        .method("POST")
        .uri("/v1/setup/api-keys/openai")
        .header("x-anseo-api-key", KEY)
        .header("x-anseo-project", BRAND)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"key":"sk-regression-stored"}"#))
        .expect("build set request");
    let set_resp = app.clone().oneshot(set_req).await.expect("set response");
    assert_eq!(set_resp.status(), StatusCode::OK, "set must succeed");
    assert!(
        !anseo_core::keyring_forbidden(),
        "post_api_key_set must not forbid keyring for the rest of the process"
    );

    // 2. POST /v1/setup/api-keys/openai/revoke (revoke)
    let rev_req = Request::builder()
        .method("POST")
        .uri("/v1/setup/api-keys/openai/revoke")
        .header("x-anseo-api-key", KEY)
        .header("x-anseo-project", BRAND)
        .body(Body::empty())
        .expect("build revoke request");
    let rev_resp = app.clone().oneshot(rev_req).await.expect("revoke response");
    assert_eq!(rev_resp.status(), StatusCode::OK, "revoke must succeed");
    assert!(
        !anseo_core::keyring_forbidden(),
        "post_api_key_revoke must not forbid keyring for the rest of the process"
    );

    // Confirm default_chain() STILL includes the keyring leg once the env var is unset.
    std::env::remove_var(anseo_core::secret_store::DISABLE_KEYRING_ENV);
    assert_eq!(
        anseo_core::default_chain().leg_names().first().copied(),
        Some("keyring"),
        "default_chain must still include the keyring leg after set and revoke"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn setup_revoke_removes_entry_from_keyring_leg(pool: PgPool) {
    let keyring_inner = Arc::new(InMemoryStore::durable_for_tests());
    keyring_inner
        .set("openai", Secret::new("sk-keyring-existing"))
        .expect("seed keyring leg");
    let fallback = InMemoryStore::new();
    fallback
        .set("openai", Secret::new("sk-fallback-existing"))
        .expect("seed fallback leg");

    let chain = ChainedStore::new(vec![
        Box::new(MockKeyringLeg {
            inner: Arc::clone(&keyring_inner),
        }),
        Box::new(fallback),
    ]);
    assert_eq!(chain.leg_names(), vec!["keyring", "in-memory"]);

    const BRAND: &str = "setup-keyring-revoke-brand";
    const KEY: &str = "anseo_SetupKeyringRevKey00000000000000";
    let pid = seed_project_and_key(&pool, BRAND, KEY).await;
    let state = state_for(pool, pid, BRAND).with_secret_store(Arc::new(chain));
    let app = router(state);

    let req = Request::builder()
        .method("POST")
        .uri("/v1/setup/api-keys/openai/revoke")
        .header("x-anseo-api-key", KEY)
        .header("x-anseo-project", BRAND)
        .body(Body::empty())
        .expect("build revoke request");
    let resp = app.oneshot(req).await.expect("revoke response");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1 << 16).await.expect("body");
    let json: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(json["revoked"], true);
    assert_eq!(json["provider"], "openai");

    assert!(
        matches!(
            keyring_inner.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ),
        "revoke must remove the entry from the keyring leg"
    );
    assert!(
        !anseo_core::keyring_forbidden(),
        "revoke must leave keyring enabled"
    );
}

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(name, "target" | "tests" | "node_modules" | ".git") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn forbid_keyring_is_not_called_in_production_code() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root");
    let mut files = Vec::new();
    collect_rs_files(&repo_root.join("apps"), &mut files);
    collect_rs_files(&repo_root.join("crates"), &mut files);

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(repo_root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if matches!(
            rel.as_str(),
            "crates/core/src/secret_store.rs" | "crates/core/src/lib.rs"
        ) {
            continue;
        }
        let content = std::fs::read_to_string(&path).expect("read rs file");
        let mut in_cfg_test = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.starts_with("#[cfg(test)]") {
                in_cfg_test = true;
            }
            if !in_cfg_test && trimmed.contains("forbid_keyring(") {
                violations.push(format!("{rel}:{}", idx + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "forbid_keyring() must only be called from test code, found in: {violations:?}"
    );
}
