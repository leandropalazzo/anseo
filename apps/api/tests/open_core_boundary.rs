//! Open-core boundary leak-guard for the OSS API binary.
//!
//! The OSS build of `anseo-api` must NOT pull in any premium crate. There is
//! no premium cargo feature: a composing binary injects its evaluator at
//! runtime through `AppState::with_hallucination` (Story 57.1), so the premium
//! brand-accuracy evaluator must be entirely absent from this crate's
//! dependency graph.
//!
//! This mirrors `crates/storage/tests/open_core_boundary.rs`: a cheap,
//! committed guard that fails CI the moment the coupling is reintroduced.

/// All 7 Pro crate deps listed in `scripts/open-core/deny.txt` (dep: entries).
///
/// Two tiers:
///   DENIED_NOW  — currently absent from the default `anseo-api` dep graph;
///                 enforced by the graph check below.
///   PENDING_REMOVAL — present today as unconditional deps; covered by the
///                 shell guard's pending-removal ledger until stories 57.13
///                 and 57.14 land.  Move here when those stories drop their deps.
const DENIED_NOW: &[&str] = &[
    "anseo-hallucination", // optional dep, never in the default graph
    "anseo-authn",         // workspace member, not imported by anseo-api
    "stripe",              // bare `stripe` crate (distinct from `async-stripe`)
];

/// These are still present in the dep graph (stories 57.13 / 57.14 pending).
/// Listed here so all 7 deny-list entries are visible in both boundary tests.
#[allow(dead_code)]
const PENDING_REMOVAL: &[&str] = &[
    "anseo-billing",        // story 57.14 removes it from api/worker Cargo.toml
    "anseo-authz",          // story 57.14 removes it from api Cargo.toml
    "async-stripe",         // story 57.14 removes it (indirect via billing)
    "async-stripe-webhook", // story 57.14 removes it (indirect via billing)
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
            "--no-default-features",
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

/// The default-feature manifest must declare `anseo-hallucination` as an
/// OPTIONAL dependency gated behind a feature — never an unconditional one.
#[test]
fn api_manifest_keeps_hallucination_optional_and_feature_gated() {
    let manifest = std::fs::read_to_string(format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR")))
        .expect("read api Cargo.toml");

    // If the premium crate is referenced at all, it must be optional.
    if manifest.contains("anseo-hallucination") {
        assert!(
            manifest.contains(
                "anseo-hallucination = { path = \"../../crates/hallucination\", optional = true }"
            ),
            "anseo-hallucination must be an OPTIONAL dependency of the OSS API"
        );
        // And only reachable through a feature (there is none today).
        assert!(
            manifest.contains("pro = [\"dep:anseo-hallucination\"]"),
            "the hallucination crate must be gated behind the `pro` feature"
        );
    }
}

/// The actual dependency graph for the default `anseo-api` build must not
/// contain any crate listed in `DENIED_NOW`.  This catches transitive leaks
/// that a manifest grep cannot.
#[test]
fn default_api_dependency_graph_excludes_premium_crates() {
    let tree = run_cargo_tree("anseo-api");

    for denied in DENIED_NOW {
        assert!(
            !tree.lines().any(|l| l.trim_start().starts_with(denied)),
            "OSS `anseo-api` default build must not depend on `{denied}`:\n{tree}"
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
        run_cargo_tree_with("/nonexistent/cargo/binary/xyzzy", "anseo-api");
    });
    assert!(
        result.is_err(),
        "cargo tree must panic when the binary does not exist, not silently return"
    );
}
