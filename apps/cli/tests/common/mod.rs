//! Shared helpers for CLI tests that spawn the `anseo` binary.
//!
//! A test process inherits the developer's (or the CI job's) environment, and
//! the binary acts on it: with `DATABASE_URL` it connects, migrates, writes a
//! sentinel (Story 37.9) and stores prompt runs; with a provider key variable
//! it calls that provider; with a passphrase variable it reads and writes the
//! encrypted secret file. No test may do any of that by accident, so every
//! command built here starts from [`anseo_std`], which removes those variables
//! and disables the OS keychain. A test that needs one of them sets it
//! explicitly, to a value of its own (a per-test database, a key that is not
//! a key).
//!
//! `anseo init` additionally writes under the home directory, so the init
//! helpers give each process a home inside the test's temporary directory.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use std::path::Path;

use assert_cmd::Command;

/// The environment variable of every first-class provider key.
pub const PROVIDER_KEY_ENV_VARS: [&str; 7] = [
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "PERPLEXITY_API_KEY",
    "GROK_API_KEY",
    "MISTRAL_API_KEY",
    "OPENROUTER_API_KEY",
];

/// Every variable removed from the environment of a spawned `anseo`: the
/// database, the provider keys, and both names of the secret-file passphrase
/// (the deprecated one is still read by the secret store).
#[allow(deprecated)]
pub fn scrubbed_env_vars() -> Vec<&'static str> {
    let mut vars = vec![
        "DATABASE_URL",
        anseo_core::AGE_PASSPHRASE_ENV,
        anseo_core::secret_store::AGE_PASSPHRASE_ENV_LEGACY,
    ];
    vars.extend(PROVIDER_KEY_ENV_VARS);
    vars
}

/// The `anseo` binary with the OS keychain leg disabled and none of
/// [`scrubbed_env_vars`] in its environment.
pub fn anseo_std() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_anseo"));
    cmd.env(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1");
    for var in scrubbed_env_vars() {
        cmd.env_remove(var);
    }
    cmd
}

/// [`anseo_std`] as an `assert_cmd` command.
pub fn anseo() -> Command {
    Command::from_std(anseo_std())
}

/// The directory the init helpers use as home under `root`.
pub fn test_home(root: &Path) -> std::path::PathBuf {
    root.join(".anseo-test-home")
}

/// `anseo init` with `HOME`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` pointing
/// at directories under `project`, which must be inside the test's own
/// temporary directory. The sentinel file and the secret file then live and
/// die with the test.
fn init_std(project: &Path) -> std::process::Command {
    let mut cmd = anseo_std();
    let home = test_home(project);
    cmd.env("HOME", &home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"));
    cmd.arg("init");
    cmd
}

/// `anseo init --skip-benchmark`: see [`init_scaffold`].
pub fn init_scaffold_std(project: &Path) -> std::process::Command {
    let mut cmd = init_std(project);
    cmd.arg("--skip-benchmark");
    cmd
}

/// `anseo init --skip-benchmark` with an isolated home under `project`, no
/// database, no provider key and no secret-file passphrase.
///
/// For tests that use init as a scaffolder or exercise its other flags:
/// Tier 0 then finishes after the scaffold and never calls a provider.
/// Append the remaining arguments (`--dir`, `--yes`, …).
pub fn init_scaffold(project: &Path) -> Command {
    Command::from_std(init_scaffold_std(project))
}

/// `anseo init` with the first benchmark enabled: see [`init_benchmark`].
pub fn init_benchmark_std(project: &Path) -> std::process::Command {
    init_std(project)
}

/// `anseo init` with the first benchmark enabled, an isolated home under
/// `project`, no provider key, no secret-file passphrase and no database.
/// Tests add back exactly what they need.
pub fn init_benchmark(project: &Path) -> Command {
    Command::from_std(init_benchmark_std(project))
}
