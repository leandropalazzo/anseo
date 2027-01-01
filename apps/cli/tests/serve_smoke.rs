//! Smoke tests for `anseo serve` (Story 37.1).
//!
//! These exercise argument parsing via the real binary. The managed-child
//! Postgres path is intentionally covered by the dedicated
//! `managed_pg_migrations` gate so this default smoke suite stays hermetic.

use assert_cmd::Command;

fn anseo() -> Command {
    with_keyring_disabled(Command::cargo_bin("anseo").expect("anseo binary built"))
}

#[test]
fn serve_appears_in_top_level_help() {
    let assert = anseo().arg("--help").assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("serve"), "top-level help lists `serve`");
}

#[test]
fn serve_help_documents_flags() {
    let assert = anseo().args(["serve", "--help"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    for flag in ["--projects-dir", "--bind", "--port"] {
        assert!(stdout.contains(flag), "serve --help documents {flag}");
    }
}

#[test]
fn serve_help_documents_ephemeral_port_for_smoke_tests() {
    let assert = anseo().args(["serve", "--help"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("--port"),
        "serve --help documents the port flag used by bounded smoke tests"
    );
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
