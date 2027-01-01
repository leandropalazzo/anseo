use assert_cmd::Command;
use predicates::str::contains;

fn anseo() -> Command {
    with_keyring_disabled(Command::cargo_bin("anseo").expect("anseo binary built"))
}

#[test]
fn suite_list_prints_known_canonical_slugs() {
    let assert = anseo().args(["suite", "list"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(lines.contains(&"geo-v1/best-vector-db"));
    assert!(lines.contains(&"geo-v1/llm-observability-tools"));
}

#[test]
fn suite_check_returns_zero_for_canonical_slug() {
    anseo()
        .args(["suite", "check", "geo-v1/best-vector-db"])
        .assert()
        .success()
        .stdout(contains("geo-v1/best-vector-db"));
}

#[test]
fn suite_check_returns_one_for_non_canonical_slug() {
    anseo()
        .args(["suite", "check", "custom/my-slug"])
        .assert()
        .code(1)
        .stderr(contains("suite check failed"));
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
