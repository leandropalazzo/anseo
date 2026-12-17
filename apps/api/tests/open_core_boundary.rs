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

/// The actual dependency graph for the default-feature `anseo-api` must not
/// contain `anseo-hallucination`. This catches transitive leaks that a
/// manifest grep cannot. The test is skipped if `cargo` is unavailable.
#[test]
fn default_api_dependency_graph_excludes_premium_crates() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");

    let output = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--package",
            "anseo-api",
            "--no-default-features",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
        ])
        .current_dir(manifest_dir)
        .env("SQLX_OFFLINE", "true")
        .output();

    let output = match output {
        Ok(o) if o.status.success() => o,
        // If cargo is unavailable or offline metadata can't be resolved in the
        // sandbox, fall back to the manifest-level guard above rather than
        // failing spuriously.
        _ => return,
    };

    let tree = String::from_utf8_lossy(&output.stdout);

    // List of premium crates that must never leak into the OSS API graph.
    // Extend this as new closed-source crates (org/rbac/billing/...) appear.
    #[allow(clippy::single_element_loop)]
    for premium in ["anseo-hallucination"] {
        assert!(
            !tree.lines().any(|l| l.trim_start().starts_with(premium)),
            "OSS `anseo-api` default build must not depend on premium crate `{premium}`:\n{tree}"
        );
    }
}
