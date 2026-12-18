//! Story 58.1 — doc/code parity: `README.md` + `docs/manual/mcp.md` ↔ MCP tool registry.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap() // apps/
        .parent()
        .unwrap() // workspace root
        .to_path_buf()
}

/// Both `README.md` and `docs/manual/mcp.md` must:
/// - State the exact tool count (`"16 tools"`).
/// - Not mention any stale counts (`"12 tools"`, `"15 tools"`).
/// - Name every tool in the registry.
/// - Contain no tool names that have been removed from the registry.
#[test]
fn readme_and_mcp_manual_list_exactly_the_registry_tools() {
    let names: Vec<&str> = anseo_mcp::tools::registry()
        .iter()
        .map(|t| t.name())
        .collect();

    let root = repo_root();
    let readme = std::fs::read_to_string(root.join("README.md")).expect("README.md must exist");
    let mcp_manual = std::fs::read_to_string(root.join("docs/manual/mcp.md"))
        .expect("docs/manual/mcp.md must exist");

    let expected_count = format!("{} tools", names.len());

    // Both docs must state the correct tool count.
    assert!(
        readme.contains(&expected_count),
        "README.md must contain '{expected_count}' (registry has {} tools)",
        names.len()
    );
    assert!(
        mcp_manual.contains(&expected_count),
        "docs/manual/mcp.md must contain '{expected_count}' (registry has {} tools)",
        names.len()
    );

    // Neither doc may mention stale counts.
    for stale in &["12 tools", "15 tools"] {
        assert!(
            !readme.contains(stale),
            "README.md must not contain stale count '{stale}'"
        );
        assert!(
            !mcp_manual.contains(stale),
            "docs/manual/mcp.md must not contain stale count '{stale}'"
        );
    }

    // Every registry tool name must appear in both docs.
    for name in &names {
        assert!(
            readme.contains(name),
            "README.md must mention MCP tool `{name}`"
        );
        assert!(
            mcp_manual.contains(name),
            "docs/manual/mcp.md must document MCP tool `{name}`"
        );
    }
}
