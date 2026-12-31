//! Story 71.1 — the CLI speaks only of Anseo, ships one binary, and the
//! installer neither creates nor removes the previous alias.

use std::path::{Path, PathBuf};
use std::process::Output;

use anseo_core::legacy_compat::{LEGACY_CONFIG_FILENAME, LEGACY_DIR_NAME, LEGACY_KEY_PREFIX};
use assert_cmd::Command;
use clap::CommandFactory as _;
use tempfile::TempDir;

fn old_cli_name() -> &'static str {
    LEGACY_KEY_PREFIX.trim_end_matches('_')
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn anseo(dir: &Path, args: &[&str]) -> Output {
    Command::cargo_bin("anseo")
        .unwrap()
        .current_dir(dir)
        .env("HOME", dir)
        .env("ANSEO_DISABLE_KEYRING", "1")
        .env_remove("DATABASE_URL")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .args(args)
        .output()
        .unwrap()
}

fn assert_clean(what: &str, output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let lower = text.to_lowercase();
    for old in [old_cli_name(), LEGACY_DIR_NAME] {
        assert!(!lower.contains(old), "`{what}` prints `{old}`:\n{text}");
    }
    text
}

fn walk(command: &clap::Command, path: &mut Vec<String>, seen: &mut usize) {
    let mut command = command.clone();
    let mut text = command.render_long_help().to_string();
    text.push_str(&command.render_help().to_string());
    let lower = text.to_lowercase();
    for old in [old_cli_name(), LEGACY_DIR_NAME] {
        assert!(!lower.contains(old), "`{}` --help: {old}", path.join(" "));
    }
    *seen += 1;
    for sub in command.get_subcommands() {
        path.push(sub.get_name().to_string());
        walk(sub, path, seen);
        path.pop();
    }
}

#[test]
fn every_help_page_is_free_of_the_old_names() {
    let command = anseo_cli::Cli::command();
    assert_eq!(command.get_name(), "anseo");
    let mut seen = 0;
    walk(&command, &mut vec!["anseo".into()], &mut seen);
    assert!(seen > 30, "only {seen} commands visited");
}

#[test]
fn help_version_and_errors_name_only_anseo() {
    let dir = TempDir::new().unwrap();
    let help = anseo(dir.path(), &["--help"]);
    assert!(help.status.success());
    assert!(assert_clean("--help", &help).contains("Usage: anseo"));
    let version = anseo(dir.path(), &["--version"]);
    assert!(assert_clean("--version", &version).starts_with("anseo "));

    for args in [
        &["no-such-command"][..],
        &["prompt", "add"],
        &["prompt", "run"],
        &["project", "list"],
        &["project", "use", "x"],
        &["api", "key", "list"],
        &["webhook", "list"],
        &["crawlers"],
        &["schedule", "add", "daily", "--cron", "0 9 * * *"],
    ] {
        let output = anseo(dir.path(), args);
        assert!(!output.status.success(), "{args:?} should fail here");
        assert_clean(&args.join(" "), &output);
    }
}

#[test]
fn report_and_audit_titles_name_anseo() {
    let dir = TempDir::new().unwrap();
    let page = dir.path().join("page.html");
    std::fs::write(&page, "<html><body><p>thin page</p></body></html>").unwrap();
    let report = anseo(dir.path(), &["report", "generate"]);
    assert!(assert_clean("report generate", &report).contains("Anseo report"));
    let audit = anseo(dir.path(), &["audit", page.to_str().unwrap()]);
    assert!(assert_clean("audit", &audit).contains("Anseo audit report"));
}

#[test]
fn only_the_previous_config_file_is_picked_up() {
    let dir = TempDir::new().unwrap();
    assert!(anseo(dir.path(), &["init"]).status.success());
    let new = dir.path().join("anseo.yaml");
    std::fs::rename(&new, dir.path().join(LEGACY_CONFIG_FILENAME)).unwrap();
    let output = anseo(dir.path(), &["prompt", "list"]);
    assert!(output.status.success(), "{output:?}");
    assert!(new.exists());
}

#[test]
fn package_builds_one_binary() {
    let manifest: toml::Value =
        toml::from_str(include_str!("../Cargo.toml")).expect("Cargo.toml parses");
    let names: Vec<_> = manifest["bin"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bin| bin["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["anseo"]);
    let dockerfile = std::fs::read_to_string(repo_root().join("apps/api/Dockerfile")).unwrap();
    assert!(!dockerfile.to_lowercase().contains(old_cli_name()));
}

/// Runs the real installer with a stub `curl` that serves a local tarball.
#[cfg(unix)]
#[test]
fn installer_creates_no_alias_and_keeps_an_existing_one() {
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    let tmp = TempDir::new().unwrap();
    let stub_dir = tmp.path().join("stub");
    std::fs::create_dir(&stub_dir).unwrap();
    std::fs::write(stub_dir.join("anseo"), "#!/bin/sh\n").unwrap();
    let tar = std::process::Command::new("tar")
        .args(["-czf", "release.tar.gz", "anseo"])
        .current_dir(&stub_dir)
        .status()
        .unwrap();
    assert!(tar.success());
    let curl = stub_dir.join("curl");
    std::fs::write(
        &curl,
        format!(
            "#!/bin/sh\nwhile [ \"$1\" != -o ]; do shift; done\ncp '{}' \"$2\"\n",
            stub_dir.join("release.tar.gz").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();

    let install = |dir: &Path| {
        let output = std::process::Command::new("sh")
            .arg(repo_root().join("scripts/install.sh"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", stub_dir.display()),
            )
            .env("ANSEO_VERSION", "v9.9.9")
            .env("ANSEO_INSTALL_DIR", dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_clean("install.sh", &output);
    };

    let fresh = tmp.path().join("fresh");
    install(&fresh);
    let names: Vec<_> = std::fs::read_dir(&fresh)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["anseo"]);

    let upgraded = tmp.path().join("upgraded");
    std::fs::create_dir(&upgraded).unwrap();
    let alias = upgraded.join(old_cli_name());
    symlink(upgraded.join("anseo"), &alias).unwrap();
    install(&upgraded);
    assert_eq!(
        std::fs::read_link(&alias).unwrap(),
        upgraded.join("anseo"),
        "an alias from an earlier install must be left alone"
    );
    assert!(alias.exists(), "the leftover alias still resolves");
}
