//! Open-core boundary leak-guard for the OSS storage crate.
//!
//! `anseo-storage` is a shared substrate (open-source, L-2).  It must not pull
//! in any premium crate — either directly (Cargo.toml) or transitively (dependency
//! graph).  This file is the cheap, always-run counterpart to the shell guard in
//! `scripts/check-open-core-boundary.sh`.

/// All 7 Pro crate deps listed in `scripts/open-core/deny.txt` (dep: entries).
/// The storage crate must never carry any of these — all are enforced at once
/// because `anseo-storage` does not depend on any Pro crate.
const DENIED_CRATES: &[&str] = &[
    "anseo-hallucination",
    "anseo-billing",
    "anseo-authn",
    "anseo-authz",
    "async-stripe",
    "async-stripe-webhook",
    "stripe",
];

/// Run `cargo tree --package <package>` using the given cargo binary and return
/// its stdout.
///
/// Panics (never returns silently) if cargo exits non-zero or cannot be
/// spawned.  A silent return would mask a broken cargo environment and give
/// false confidence.
fn run_cargo_tree_with(cargo_bin: &str, package: &str) -> String {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");

    let output = std::process::Command::new(cargo_bin)
        .args([
            "tree",
            "--package",
            package,
            "--edges",
            "normal,build",
            "--prefix",
            "none",
        ])
        .current_dir(manifest_dir)
        .env("SQLX_OFFLINE", "true")
        .output()
        .expect("failed to spawn `cargo tree`");

    assert!(
        output.status.success(),
        "cargo tree --package {package} failed (exit {:?}):\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Convenience wrapper that uses the `CARGO` env variable set by the test runner.
fn run_cargo_tree(package: &str) -> String {
    run_cargo_tree_with(env!("CARGO"), package)
}

/// The storage Cargo.toml must not reference any premium crate, even as an
/// optional dependency.
#[test]
fn storage_manifest_has_no_premium_dependencies() {
    let manifest = std::fs::read_to_string(format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR")))
        .expect("read storage Cargo.toml");

    for denied in DENIED_CRATES {
        assert!(
            !manifest.contains(denied),
            "OSS storage Cargo.toml must not reference premium crate `{denied}`"
        );
    }
}

/// The actual dependency graph for `anseo-storage` must not contain any premium
/// crate.  This catches transitive leaks that a manifest grep cannot.
#[test]
fn storage_dependency_graph_excludes_premium_crates() {
    let tree = run_cargo_tree("anseo-storage");

    for denied in DENIED_CRATES {
        assert!(
            !tree.lines().any(|l| l.trim_start().starts_with(denied)),
            "OSS `anseo-storage` must not depend on `{denied}`:\n{tree}"
        );
    }
}

/// A failing `cargo tree` invocation must panic the test, not return silently.
/// A silent return would hide a broken cargo environment and give false confidence.
/// Uses a nonexistent cargo binary path so the failure is deterministic and
/// requires no env mutation (the binary path is passed as a parameter).
#[test]
fn tree_failure_fails_not_skips() {
    let result = std::panic::catch_unwind(|| {
        run_cargo_tree_with("/nonexistent/cargo/binary/xyzzy", "anseo-storage");
    });
    assert!(
        result.is_err(),
        "cargo tree must panic when the binary does not exist, not silently return"
    );
}
