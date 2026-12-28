//! Story 66.1 AC5 — run the legacy-operator migration script's own tests as
//! part of `cargo test`.

use std::process::Command;

#[test]
fn migration_dry_run_script_tests_pass() {
    let tests = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/test_migrate_legacy_operators_workos.py"
    );
    let output = match Command::new("python3").args(["-I", "-B", tests]).output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("python3 not installed; skipping migration script tests");
            return;
        }
        Err(e) => panic!("run python3: {e}"),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
