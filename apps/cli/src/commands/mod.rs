//! Subcommand implementations for the `anseo` CLI.
//!
//! Each command module exposes one `run(args) -> Result<(), AnseoError>`
//! entry point used by both the binary main and integration tests.

pub mod analytics;
pub mod api;
pub mod audit;
pub mod benchmark;
pub mod check;
pub mod crawlers;
pub mod dashboard;
pub mod db;
pub mod export;
pub mod init;
pub mod login;
pub mod mcp;
pub mod plugin;
pub mod plugin_install;
pub mod plugin_registry;
pub mod plugin_sign;
pub mod project;
pub mod prompt;
pub mod recommend;
pub mod report;
pub mod run;
pub mod schedule;
pub mod serve;
pub mod suite;
pub mod webhook;
pub mod worker;

/// The path of the project's config file, after the one-time rename of a
/// config file that still has its old name.
///
/// The rename is skipped when `path` looks like a connection string. Such a
/// path is a mistake, and the rename would give the file that name (or warn
/// that it could not) and print it. The command then fails to read the file
/// and reports that.
fn migrated_config_path(path: std::path::PathBuf) -> std::path::PathBuf {
    if crate::redact::looks_like_connection_string(&path.to_string_lossy()) {
        return path;
    }
    anseo_core::Config::auto_migrate_config_filename(
        &path,
        anseo_core::legacy_compat::LEGACY_CONFIG_FILENAME,
    )
}
