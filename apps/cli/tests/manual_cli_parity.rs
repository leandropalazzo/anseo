//! Story 58.1 — doc/code parity: `docs/manual/cli.md` ↔ compiled `anseo` binary.

use clap::CommandFactory;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap() // apps/
        .parent()
        .unwrap() // workspace root
        .to_path_buf()
}

fn read_cli_md() -> String {
    let path = repo_root().join("docs/manual/cli.md");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()))
}

/// Extract `--flag-name` occurrences from a text fragment.
fn extract_flags(text: &str) -> Vec<String> {
    let mut flags = Vec::new();
    let bytes = text.as_bytes();
    let mut pos = 0;
    while pos + 1 < bytes.len() {
        if bytes[pos] == b'-' && bytes[pos + 1] == b'-' {
            let rest = &text[pos + 2..];
            if rest.starts_with(|c: char| c.is_ascii_lowercase()) {
                let len = rest
                    .bytes()
                    .take_while(|&b| b.is_ascii_alphanumeric() || b == b'-')
                    .count();
                if len > 0 {
                    flags.push(format!("--{}", &rest[..len]));
                    pos += 2 + len;
                    continue;
                }
            }
        }
        pos += 1;
    }
    flags
}

/// Collect all long-option flag names available on a command path.
/// Includes both the target subcommand's own args AND global args declared on the root.
fn collect_flags(root: &clap::Command, path: &[&str]) -> HashSet<String> {
    let mut flags = HashSet::new();

    // Navigate to the target subcommand.
    let mut cmd = root;
    for segment in path {
        match cmd.find_subcommand(segment) {
            Some(sub) => cmd = sub,
            None => return flags, // path element not found — return empty
        }
    }

    // Args on the target command.
    for arg in cmd.get_arguments() {
        if let Some(long) = arg.get_long() {
            flags.insert(format!("--{long}"));
        }
    }

    // Global args on the root (e.g. `--project`).
    for arg in root.get_arguments() {
        if arg.is_global_set() {
            if let Some(long) = arg.get_long() {
                flags.insert(format!("--{long}"));
            }
        }
    }

    flags
}

/// Every top-level `anseo <verb>` and every listed subcommand of `recommend`,
/// `project`, `export`, `plugin`, `mcp`, and `suite` must appear as a code
/// span in `docs/manual/cli.md`.  Removing any such span causes this test to
/// fail so drift surfaces immediately.
#[test]
fn manual_documents_every_cli_verb_and_subcommand() {
    let doc = read_cli_md();
    let root = anseo_cli::Cli::command();

    // 1. All 22 top-level verbs.
    for sub in root.get_subcommands() {
        let name = sub.get_name();
        let span = format!("`anseo {name}");
        assert!(
            doc.contains(&span),
            "docs/manual/cli.md must document top-level verb: `anseo {name}`"
        );
    }

    // 2. Subcommands for the specified parents.
    for parent in &["recommend", "project", "export", "plugin", "mcp", "suite"] {
        let parent_cmd = root
            .find_subcommand(parent)
            .unwrap_or_else(|| panic!("top-level command `{parent}` not found in binary"));
        for sub in parent_cmd.get_subcommands() {
            let name = sub.get_name();
            let span = format!("`anseo {parent} {name}");
            assert!(
                doc.contains(&span),
                "docs/manual/cli.md must document subcommand: `anseo {parent} {name}`"
            );
        }
    }
}

/// Every `--flag` documented in `docs/manual/cli.md` for the audited verbs
/// must actually exist on that clap subcommand (or as a global flag on `Cli`).
#[test]
fn manual_flags_exist_on_the_binary() {
    let doc = read_cli_md();
    let root = anseo_cli::Cli::command();

    // (code-span-prefix, clap command path)
    let audited: &[(&str, &[&str])] = &[
        ("`anseo recommend generate", &["recommend", "generate"]),
        ("`anseo recommend list", &["recommend", "list"]),
        ("`anseo recommend show", &["recommend", "show"]),
        ("`anseo recommend ack", &["recommend", "ack"]),
        ("`anseo recommend dismiss", &["recommend", "dismiss"]),
        ("`anseo recommend mark-acted", &["recommend", "mark-acted"]),
        ("`anseo project list", &["project", "list"]),
        ("`anseo project create", &["project", "create"]),
        ("`anseo project use", &["project", "use"]),
        ("`anseo project shred", &["project", "shred"]),
        ("`anseo export bundle", &["export", "bundle"]),
        ("`anseo plugin keygen", &["plugin", "keygen"]),
        ("`anseo plugin sign", &["plugin", "sign"]),
        ("`anseo mcp tools", &["mcp", "tools"]),
        ("`anseo suite list", &["suite", "list"]),
        ("`anseo suite check", &["suite", "check"]),
        ("`anseo serve", &["serve"]),
    ];

    for (span, path) in audited {
        // Collect all doc lines that contain this command's code span.
        let relevant: Vec<&str> = doc.lines().filter(|l| l.contains(span)).collect();
        let flags_in_doc: Vec<String> = relevant
            .iter()
            .flat_map(|l| extract_flags(l))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        if flags_in_doc.is_empty() {
            continue; // no flags documented → nothing to verify
        }

        let available = collect_flags(&root, path);

        for flag in &flags_in_doc {
            assert!(
                available.contains(flag.as_str()),
                "flag `{flag}` is documented for `anseo {}` but does not exist on the binary",
                path.join(" ")
            );
        }
    }
}

/// `docs/manual/instrumentation.md` and `docs/manual/canonical-suite.md` must
/// both exist, start with a single H1, contain no placeholder text, and have
/// every relative markdown link resolve to an existing file in the repo.
#[test]
fn instrumentation_and_canonical_suite_sources_are_complete() {
    let root = repo_root();

    for doc_name in &["instrumentation.md", "canonical-suite.md"] {
        let doc_path = root.join("docs/manual").join(doc_name);
        let content = std::fs::read_to_string(&doc_path)
            .unwrap_or_else(|_| panic!("docs/manual/{doc_name} must exist"));

        // Must start with a single H1.
        let first_non_empty = content.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        assert!(
            first_non_empty.starts_with("# "),
            "docs/manual/{doc_name} must start with a single H1 (# ...)"
        );

        // No placeholder text.
        let lower = content.to_lowercase();
        assert!(
            !lower.contains("documented separately"),
            "docs/manual/{doc_name} must not contain 'documented separately'"
        );
        for placeholder in &["TODO", "TBD"] {
            assert!(
                !content.contains(placeholder),
                "docs/manual/{doc_name} must not contain '{placeholder}'"
            );
        }

        // Every relative markdown link must resolve.
        for link in extract_relative_links(&content) {
            let link_path = doc_path.parent().unwrap().join(&link);
            assert!(
                link_path.exists(),
                "docs/manual/{doc_name}: link `{link}` does not resolve to an existing file"
            );
        }
    }
}

/// Extract relative (non-absolute, non-anchor) markdown link targets from content.
fn extract_relative_links(content: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut pos = 0;
    while pos < content.len() {
        if let Some(rel) = content[pos..].find("](") {
            let after_paren = pos + rel + 2;
            if let Some(end) = content[after_paren..].find(')') {
                let url = &content[after_paren..after_paren + end];
                // Skip absolute URLs, anchors, and empty targets.
                if !url.starts_with("http://")
                    && !url.starts_with("https://")
                    && !url.starts_with('#')
                    && !url.is_empty()
                {
                    // Strip any fragment.
                    let url_no_frag = url.split('#').next().unwrap_or(url);
                    if !url_no_frag.is_empty() {
                        links.push(url_no_frag.to_string());
                    }
                }
                pos = after_paren + end + 1;
            } else {
                pos = after_paren;
            }
        } else {
            break;
        }
    }
    links
}
