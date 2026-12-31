//! Shared helpers for CLI tests that spawn `anseo init`.
//!
//! `anseo init` writes a sentinel file under the data home (Story 37.9) and,
//! on Tier 0, looks for provider keys and runs a first benchmark
//! (Story 37.13). A test must therefore never let it see the developer's home
//! directory, secret files or keychain, and tests that only need a scaffold
//! must not depend on whether a provider key happens to be exported.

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

/// The `anseo` binary with the OS keychain leg disabled.
pub fn anseo() -> Command {
    let mut cmd = Command::cargo_bin("anseo").expect("anseo binary built");
    cmd.env(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1");
    cmd
}

/// Point `HOME`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` of `cmd` at
/// directories under `root`, which must be inside the test's own temporary
/// directory. The sentinel file and the secret file then live and die with
/// the test.
pub fn isolate_home(cmd: &mut Command, root: &Path) {
    let home = root.join(".anseo-test-home");
    cmd.env("HOME", &home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"));
}

/// `anseo init --skip-benchmark` with an isolated home under `project`.
///
/// For tests that use init as a scaffolder or exercise its other flags:
/// Tier 0 then finishes after the scaffold whether or not the environment
/// holds a provider key, and never calls a provider. Append the remaining
/// arguments (`--dir`, `--yes`, …).
pub fn init_scaffold(project: &Path) -> Command {
    let mut cmd = anseo();
    isolate_home(&mut cmd, project);
    cmd.args(["init", "--skip-benchmark"]);
    cmd
}

/// `anseo init` with the first benchmark enabled, an isolated home under
/// `project`, no provider key, no secret-file passphrase and no database.
/// Tests add back exactly what they need.
// The deprecated passphrase variable is still read by the secret store, so
// it has to be cleared too.
#[allow(deprecated)]
pub fn init_benchmark(project: &Path) -> Command {
    let mut cmd = anseo();
    isolate_home(&mut cmd, project);
    for var in PROVIDER_KEY_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.env_remove("DATABASE_URL")
        .env_remove(anseo_core::AGE_PASSPHRASE_ENV)
        .env_remove(anseo_core::secret_store::AGE_PASSPHRASE_ENV_LEGACY);
    cmd.arg("init");
    cmd
}
