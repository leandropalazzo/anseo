use assert_cmd::Command;

fn anseo() -> Command {
    with_keyring_disabled(Command::cargo_bin("anseo").expect("anseo binary built"))
}

#[test]
fn mcp_help_lists_tools_verb() {
    let assert = anseo().args(["mcp", "--help"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("tools"), "mcp help should mention `tools`");
}

#[test]
fn mcp_tools_help_documents_flags() {
    let assert = anseo().args(["mcp", "tools", "--help"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    for flag in ["--api-url", "--json"] {
        assert!(stdout.contains(flag), "mcp tools --help documents {flag}");
    }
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
