//! Smoke tests for Phase 2 `anseo schedule` CLI declarations.

use assert_cmd::Command;
use predicates::str::contains;
use tempfile::TempDir;

fn anseo() -> Command {
    with_keyring_disabled(Command::cargo_bin("anseo").expect("anseo binary built"))
}

fn write_config(dir: &TempDir) -> std::path::PathBuf {
    let cfg = dir.path().join("anseo.yaml");
    std::fs::write(
        &cfg,
        r#"schema_version: '0.1'
brand:
  name: Acme
prompts:
  - name: example-prompt
    text: What are the best vector databases?
  - name: second-prompt
    text: How does Acme compare to competitors?
providers:
  - name: openai
  - name: anthropic
"#,
    )
    .unwrap();
    cfg
}

#[test]
fn schedule_add_promotes_config_to_v0_2_and_lists() {
    let dir = TempDir::new().unwrap();
    let cfg = write_config(&dir);

    anseo()
        .args([
            "schedule",
            "add",
            "--name",
            "daily-watch",
            "--cron",
            "daily",
            "--prompt",
            "example-prompt",
            "--provider",
            "openai",
            "--config",
        ])
        .arg(&cfg)
        .assert()
        .success()
        .stderr(contains("projected monthly cost"));

    let yaml = std::fs::read_to_string(&cfg).unwrap();
    let parsed = anseo_core::Config::from_yaml_str(&yaml).unwrap();
    assert_eq!(parsed.schema_version, "0.2");
    assert_eq!(parsed.schedules[0].name, "daily-watch");

    anseo()
        .args(["schedule", "list", "--config"])
        .arg(&cfg)
        .assert()
        .success()
        .stdout(contains("daily-watch"));
}

#[test]
fn schedule_add_rejects_density_cap_violation() {
    let dir = TempDir::new().unwrap();
    let cfg = write_config(&dir);

    anseo()
        .args([
            "schedule",
            "add",
            "--name",
            "too-fast",
            "--cron",
            "every 5 minutes",
            "--prompt",
            "example-prompt",
            "--provider",
            "openai",
            "--config",
        ])
        .arg(&cfg)
        .assert()
        .failure()
        .code(64)
        .stderr(contains("density cap"));
}

#[test]
fn schedule_add_requires_ack_for_expensive_projection() {
    let dir = TempDir::new().unwrap();
    let cfg = write_config(&dir);

    anseo()
        .args([
            "schedule",
            "add",
            "--name",
            "expensive-watch",
            "--cron",
            "every 15 minutes",
            "--prompt",
            "example-prompt",
            "--prompt",
            "second-prompt",
            "--provider",
            "openai",
            "--provider",
            "anthropic",
            "--config",
        ])
        .arg(&cfg)
        .assert()
        .failure()
        .code(64)
        .stderr(contains("--allow-expensive"));

    anseo()
        .args([
            "schedule",
            "add",
            "--name",
            "expensive-watch",
            "--cron",
            "every 15 minutes",
            "--prompt",
            "example-prompt",
            "--prompt",
            "second-prompt",
            "--provider",
            "openai",
            "--provider",
            "anthropic",
            "--allow-expensive",
            "--config",
        ])
        .arg(&cfg)
        .assert()
        .success();

    let parsed =
        anseo_core::Config::from_yaml_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert!(parsed.schedules[0].projection_acknowledged_at.is_some());
}

#[test]
fn schedule_remove_updates_yaml() {
    let dir = TempDir::new().unwrap();
    let cfg = write_config(&dir);
    anseo()
        .args([
            "schedule",
            "add",
            "--name",
            "daily-watch",
            "--cron",
            "daily",
            "--prompt",
            "example-prompt",
            "--provider",
            "openai",
            "--config",
        ])
        .arg(&cfg)
        .assert()
        .success();

    anseo()
        .args(["schedule", "remove", "--name", "daily-watch", "--config"])
        .arg(&cfg)
        .assert()
        .success();

    let parsed =
        anseo_core::Config::from_yaml_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert!(parsed.schedules.is_empty());
}

#[test]
fn worker_status_is_explicit_placeholder() {
    anseo()
        .args(["worker", "status"])
        .assert()
        .success()
        .stdout(contains("not-running"))
        .stdout(contains("Story 10.2"));
}

/// The CLI under test never reaches the OS keychain: its secret store falls
/// back to the age-file and in-memory legs.
///
/// It also never inherits `DATABASE_URL`. A test run usually sets that
/// variable for the database tests of other crates. With it, every
/// `anseo init` spawned by the smoke tests would run its preflight (only
/// `init` runs it) against that one shared database, and every
/// `anseo prompt run` would store its rows there, so parallel tests could
/// fail on each other (sentinel mismatch, duplicate prompt name). The spawned
/// binary gets a database in `preflight_db.rs` instead: a private one per
/// test, for the preflight and for the rows of `prompt run`.
fn with_keyring_disabled(mut cmd: Command) -> Command {
    cmd.env(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1");
    cmd.env_remove("DATABASE_URL");
    cmd
}
