//! Story 70.3 — the server binary refuses to start on a bad auth setup, and
//! starts on a complete one.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run the real binary with only `env` set; it must exit with an error.
fn boot_failure(env: &[(&str, &str)]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_anseo-api"))
        .env_clear()
        // Never reached: the auth setup is checked first.
        .env(
            "DATABASE_URL",
            "postgres://anseo:anseo@127.0.0.1:1/__boot__",
        )
        .env("ANSEO_API_BIND", "127.0.0.1:0")
        .env("ANSEO_DISABLE_KEYRING", "1")
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn anseo-api");
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().expect("wait").is_none() {
        if Instant::now() > deadline {
            child.kill().ok();
            panic!("the server kept running with {env:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output().expect("output");
    assert!(!output.status.success(), "booted with {env:?}");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    text
}

/// Stops the server however the test ends.
#[cfg(feature = "workos")]
struct Running(std::process::Child);

#[cfg(feature = "workos")]
impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// With the issuer and key set URL configured nothing is fetched at boot, so a
/// complete setup needs no network. The server answers and demands a
/// credential.
#[cfg(feature = "workos")]
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_complete_workos_configuration_boots(pool: sqlx::PgPool) {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let mut database = reqwest::Url::parse(&base).expect("database url");
    let options = pool.connect_options();
    let name = options.get_database().expect("database name");
    database.set_path(&format!("/{name}"));
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port();

    let mut server = Running(
        Command::new(env!("CARGO_BIN_EXE_anseo-api"))
            .env_clear()
            .env("DATABASE_URL", database.as_str())
            .env("ANSEO_API_BIND", format!("127.0.0.1:{port}"))
            .env("ANSEO_DISABLE_KEYRING", "1")
            .env("ANSEO_AUTH_PROVIDER", "workos")
            .env("WORKOS_CLIENT_ID", "client_test")
            .env("WORKOS_ISSUER", "https://auth.example.test")
            .env("WORKOS_JWKS_URL", "https://auth.example.test/jwks")
            .env("RESEND_API_KEY", "re_test")
            .env("ANSEO_MAIL_FROM", "from@example.test")
            .env("ANSEO_MAIL_REPLY_TO", "reply@example.test")
            .spawn()
            .expect("spawn anseo-api"),
    );
    let url = format!("http://127.0.0.1:{port}/v1/prompts");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(response) = reqwest::get(&url).await {
            assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
            return;
        }
        let exited = server.0.try_wait().expect("wait");
        assert!(exited.is_none(), "the server exited: {exited:?}");
        assert!(Instant::now() < deadline, "the server did not answer");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[test]
fn unknown_auth_provider_stops_the_boot() {
    for value in ["bogus", "work-os", "WorkOS2"] {
        let text = boot_failure(&[("ANSEO_AUTH_PROVIDER", value)]);
        assert!(text.contains("ANSEO_AUTH_PROVIDER"), "{value}: {text}");
    }
}

#[test]
fn missing_workos_configuration_stops_the_boot() {
    let text = boot_failure(&[("ANSEO_AUTH_PROVIDER", "workos")]);
    assert!(text.to_ascii_lowercase().contains("workos"), "{text}");
}

#[test]
fn incomplete_workos_configuration_stops_the_boot() {
    // A client id alone is not a complete hosted setup. Discovery goes to a
    // closed local port, never to the real service.
    let text = boot_failure(&[
        ("ANSEO_AUTH_PROVIDER", "workos"),
        ("WORKOS_CLIENT_ID", "client_test"),
        ("WORKOS_API_BASE_URL", "http://127.0.0.1:1"),
    ]);
    assert!(!text.contains("__boot__"), "{text}");

    // Complete WorkOS settings without the hosted mail settings.
    let text = boot_failure(&[
        ("ANSEO_AUTH_PROVIDER", "workos"),
        ("WORKOS_CLIENT_ID", "client_test"),
        ("WORKOS_ISSUER", "https://auth.example.test"),
        ("WORKOS_JWKS_URL", "https://auth.example.test/jwks"),
    ]);
    assert!(!text.contains("__boot__"), "{text}");
    let expected = if cfg!(feature = "workos") {
        "MissingApiKey"
    } else {
        "no WorkOS support"
    };
    assert!(text.contains(expected), "{text}");
}

/// Story 66.6 — an unknown self-serve switch value stops the boot in every
/// deployment, before the database is touched.
#[test]
fn an_unknown_self_serve_switch_value_refuses_to_boot() {
    for provider in ["legacy", ""] {
        let text = boot_failure(&[
            ("ANSEO_AUTH_PROVIDER", provider),
            ("ANSEO_SELF_SERVE_PROVISIONING", "enabled"),
        ]);
        assert!(text.contains("ANSEO_SELF_SERVE_PROVISIONING"), "{text}");
        assert!(!text.contains("__boot__"), "{text}");
    }
}

/// Story 66.6 — turning provisioning on needs the WorkOS and Turnstile secrets.
#[cfg(feature = "workos")]
#[test]
fn self_serve_on_without_its_secrets_refuses_to_boot() {
    let base = [
        ("ANSEO_AUTH_PROVIDER", "workos"),
        ("ANSEO_SELF_SERVE_PROVISIONING", "on"),
        ("WORKOS_CLIENT_ID", "client_test"),
        ("WORKOS_ISSUER", "https://auth.example.test"),
        ("WORKOS_JWKS_URL", "https://auth.example.test/jwks"),
        ("RESEND_API_KEY", "re_test"),
        ("ANSEO_MAIL_FROM", "from@example.test"),
        ("ANSEO_MAIL_REPLY_TO", "reply@example.test"),
    ];
    let text = boot_failure(&base);
    assert!(text.contains("WORKOS_API_KEY"), "{text}");

    let mut with_key = base.to_vec();
    with_key.push(("WORKOS_API_KEY", "sk_test"));
    let text = boot_failure(&with_key);
    assert!(text.contains("TURNSTILE_SECRET_KEY"), "{text}");
}
