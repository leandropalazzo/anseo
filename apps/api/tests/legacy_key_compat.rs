//! Story 71.1 — API keys and dev stacks from before the rename keep working,
//! and the two published dev bootstrap keys are never interchangeable.
//!
//! Requests are authenticated on two paths, self-host and hosted, so the key
//! and header tests cover both, for a project outside the default organization.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use anseo_api::boot::{build_api, ApiBootConfig};
use anseo_api::AuthProvider;
use anseo_core::api_key::{generate, sha256_hex, API_KEY_HEADER};
use anseo_core::legacy_compat::{
    strip_key_prefix, DEV_BOOTSTRAP_DEFAULT, LEGACY_API_KEY_HEADER, LEGACY_DEV_BOOTSTRAP_DEFAULT,
    LEGACY_KEY_PREFIX, LEGACY_PROJECT_HEADER,
};
use anseo_core::{project_id_for_name, BrandConfig, ProjectId};
use anseo_storage::Storage;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use sqlx::PgPool;
use tower::ServiceExt as _;

async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> StatusCode {
    let mut request = Request::builder().uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    app.clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

async fn status(app: &Router, header: &str, key: &str) -> StatusCode {
    get(app, "/v1/projects", &[(header, key)]).await
}

/// A project in an organization of its own.
async fn project(pool: &PgPool, name: &str) -> ProjectId {
    let org: uuid::Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("org-{}", name.to_lowercase()))
            .fetch_one(pool)
            .await
            .expect("create organization");
    let storage = Storage::from_pool(pool.clone());
    let brand = BrandConfig {
        name: name.into(),
        variants: Vec::new(),
        site_url: None,
    };
    anseo_storage::tenant::with_org(org, storage.projects().create_project(&brand))
        .await
        .expect("create project")
}

async fn insert_key(pool: &PgPool, project: ProjectId, name: &str, key: &str) {
    let prefix: String = strip_key_prefix(key).unwrap().chars().take(8).collect();
    Storage::from_pool(pool.clone())
        .api_keys()
        .insert(project, name, &sha256_hex(key), &prefix)
        .await
        .expect("insert key");
}

/// The API in self-host mode and in hosted mode.
fn apps(pool: &PgPool, project: ProjectId, name: &str) -> [(AuthProvider, Router); 2] {
    anseo_core::forbid_keyring();
    [AuthProvider::Legacy, AuthProvider::Workos].map(|provider| {
        let (events, _rx) = anseo_scheduler::worker::event_channel();
        let state = anseo_api::AppState::new(
            std::sync::Arc::new(restricted::app_storage(pool)),
            project,
            events,
            std::sync::Arc::new(name.to_string()),
        );
        let app = anseo_api::router(state.with_auth_provider(provider));
        (provider, app)
    })
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn legacy_and_new_keys_authenticate_until_revoked(pool: PgPool) {
    let acme = project(&pool, "Acme").await;
    let legacy = format!("{LEGACY_KEY_PREFIX}{}", "L".repeat(32));
    let new = generate().plaintext;
    assert!(new.starts_with("anseo_"));
    insert_key(&pool, acme, "legacy", &legacy).await;
    insert_key(&pool, acme, "new", &new).await;
    let apps = apps(&pool, acme, "Acme");

    // Same random part under the other prefix is not the same key.
    let renamed = format!("anseo_{}", "L".repeat(32));
    for (mode, app) in &apps {
        for header in [API_KEY_HEADER, LEGACY_API_KEY_HEADER] {
            for (key, expected) in [
                (&legacy, StatusCode::OK),
                (&new, StatusCode::OK),
                (&renamed, StatusCode::UNAUTHORIZED),
            ] {
                assert_eq!(
                    status(app, header, key).await,
                    expected,
                    "{mode:?} {header} {key}"
                );
            }
        }
    }

    assert!(Storage::from_pool(pool.clone())
        .api_keys()
        .revoke(acme, "legacy", None)
        .await
        .unwrap());
    for (mode, app) in &apps {
        for header in [API_KEY_HEADER, LEGACY_API_KEY_HEADER] {
            for (key, expected) in [(&legacy, StatusCode::UNAUTHORIZED), (&new, StatusCode::OK)] {
                assert_eq!(
                    status(app, header, key).await,
                    expected,
                    "{mode:?} {header} {key}"
                );
            }
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn legacy_project_header_selects_the_project(pool: PgPool) {
    let acme = project(&pool, "Acme").await;
    let key = generate().plaintext;
    insert_key(&pool, acme, "key", &key).await;

    for (mode, app) in &apps(&pool, acme, "Acme") {
        for (headers, expected) in [
            (vec![(LEGACY_PROJECT_HEADER, "Acme")], StatusCode::OK),
            (
                vec![(LEGACY_PROJECT_HEADER, "Nobody")],
                StatusCode::NOT_FOUND,
            ),
            // The canonical header wins when both are sent.
            (
                vec![
                    ("X-Anseo-Project", "Acme"),
                    (LEGACY_PROJECT_HEADER, "Nobody"),
                ],
                StatusCode::OK,
            ),
        ] {
            let mut all = vec![(API_KEY_HEADER, key.as_str())];
            all.extend(&headers);
            assert_eq!(
                get(app, "/v1/runs", &all).await,
                expected,
                "{mode:?} {headers:?}"
            );
        }
    }
}

/// Boot the real server wiring with `bootstrap` in the environment.
async fn boot(pool: &PgPool, config: &std::path::Path, bootstrap: &str) -> Router {
    std::env::set_var("ANSEO_BOOTSTRAP_API_KEY", bootstrap);
    let booted = build_api(ApiBootConfig {
        database_url: restricted::app_url(&restricted::database_url(pool)),
        bind_addr: "127.0.0.1:0".into(),
        config_path: config.to_str().unwrap().into(),
        serve_info: None,
    })
    .await
    .expect("boot");
    std::env::remove_var("ANSEO_BOOTSTRAP_API_KEY");
    booted.app
}

async fn reset_keys(pool: &PgPool) {
    sqlx::query("DELETE FROM api_keys")
        .execute(pool)
        .await
        .unwrap();
}

/// One test, because the bootstrap key comes from the process environment.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn bootstrap_seeds_either_prefix_without_equivalence(pool: PgPool) {
    anseo_core::forbid_keyring();
    let dir = std::env::temp_dir().join(format!("anseo-boot-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("anseo.yaml");
    std::fs::write(
        &config,
        "schema_version: '0.1'\nbrand:\n  name: Acme\n  variants: []\ncompetitors: []\nprompts: []\nproviders: []\n",
    )
    .unwrap();
    let ok = StatusCode::OK;
    let refused = StatusCode::UNAUTHORIZED;

    // Fresh stack: the shipped default is seeded; the previous one is unknown.
    let api = boot(&pool, &config, DEV_BOOTSTRAP_DEFAULT).await;
    assert_eq!(
        status(&api, API_KEY_HEADER, DEV_BOOTSTRAP_DEFAULT).await,
        ok
    );
    assert_eq!(
        status(&api, API_KEY_HEADER, LEGACY_DEV_BOOTSTRAP_DEFAULT).await,
        refused
    );

    // Existing stack that keeps its own key in `.env`: a legacy-prefixed
    // bootstrap key seeds and authenticates.
    reset_keys(&pool).await;
    let api = boot(&pool, &config, LEGACY_DEV_BOOTSTRAP_DEFAULT).await;
    assert_eq!(
        status(&api, API_KEY_HEADER, LEGACY_DEV_BOOTSTRAP_DEFAULT).await,
        ok
    );

    // Upgraded without keeping it: nothing is re-seeded, the new default does
    // not get in, and the stored key is untouched.
    let api = boot(&pool, &config, DEV_BOOTSTRAP_DEFAULT).await;
    assert_eq!(
        status(&api, API_KEY_HEADER, DEV_BOOTSTRAP_DEFAULT).await,
        refused
    );
    assert_eq!(
        status(&api, API_KEY_HEADER, LEGACY_DEV_BOOTSTRAP_DEFAULT).await,
        ok
    );

    // After a reset the new default is seeded.
    reset_keys(&pool).await;
    let api = boot(&pool, &config, DEV_BOOTSTRAP_DEFAULT).await;
    assert_eq!(
        status(&api, API_KEY_HEADER, DEV_BOOTSTRAP_DEFAULT).await,
        ok
    );
    assert_eq!(
        project_id_for_name("Acme"),
        Storage::from_pool(pool.clone())
            .projects()
            .get_single_brand()
            .await
            .unwrap()
            .unwrap()
            .id
    );
    std::fs::remove_dir_all(&dir).ok();
}
