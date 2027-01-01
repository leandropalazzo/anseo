//! Shared route-table helpers: the committed (METHOD, path) table of the
//! public anseo-api router.
//!
//! axum 0.7 cannot enumerate a built `Router`, so the committed route table
//! (`tests/fixtures/route_table.txt`) is proven in BOTH directions:
//!
//! * **list -> router**: every `METHOD /path` line is probed against the
//!   router wrapped with an unmatched-request fallback that answers `418`. A
//!   matched route never reaches that fallback, and a matched path with an
//!   unregistered method answers axum's own `405`. "Routed" therefore means
//!   "neither 418 nor 405".
//! * **source -> list**: every `.route("<path>", <method router>)`
//!   registration in `apps/api/src/**` is scanned (the path literal plus the
//!   `get(`/`post(`/... constructors in its method-router expression) and must
//!   appear in the list, mounted either at the root or under the `/v1` nest.
//!
//! Proven in both directions by `tests/org_admin_surface_guard.rs` and
//! `tests/extension_seam.rs`; regenerate
//! the list (only when a story intentionally changes the route
//! surface, and say so in the PR) with:
//!
//! ```text
//! ANSEO_UPDATE_ROUTE_TABLE=1 cargo test -p anseo-api --test org_admin_surface_guard \
//!     route_table_matches_router_and_source
//! ```
//!
//! The generator resolves each scanned registration to its mounted path by
//! probing the router (root first, then `/v1`), so the list is what the
//! router really serves, never a guess.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

/// Files whose routes are deliberately not part of the production table.
/// `routes/test_seed.rs` is mounted only when `ANSEO_TEST_MODE=1` (never in
/// production); `route_table_excludes_env_gated_test_seed` asserts it is not
/// routed by default.
/// `routes/workspaces.rs` is mounted only in a WorkOS deployment built with
/// `--features workos`, so it is not part of the self-host table;
/// `tests/workos_provisioning.rs` pins where it is and is not routed.
pub const SCAN_EXCLUDED_FILES: &[&str] = &["routes/test_seed.rs", "routes/workspaces.rs"];

/// Status the probe fallback answers for an unmatched request.
pub const UNMATCHED: StatusCode = StatusCode::IM_A_TEAPOT;

/// Value substituted for every `:param` / `*wildcard` path segment.
pub const PARAM_VALUE: &str = "00000000-0000-0000-0000-000000000000";

pub fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/route_table.txt")
}

pub fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Parse the committed table: one `METHOD /path` per line, `#` comments.
pub fn load_route_table() -> BTreeSet<(String, String)> {
    let text = std::fs::read_to_string(fixture_path()).expect("read route_table.txt");
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (m, p) = l.split_once(' ').expect("route line is 'METHOD /path'");
            (m.trim().to_string(), p.trim().to_string())
        })
        .collect()
}

pub fn render_route_table(routes: &BTreeSet<(String, String)>) -> String {
    let mut out = String::from(
        "# Committed (METHOD, path) table of the public anseo-api router.\n\
         # Proven in both directions by tests/org_admin_surface_guard.rs and\n\
         # tests/extension_seam.rs; regenerate with ANSEO_UPDATE_ROUTE_TABLE=1\n\
         # (see tests/support/route_table.rs).\n",
    );
    for (m, p) in routes {
        out.push_str(&format!("{m} {p}\n"));
    }
    out
}

/// Wrap a production router with the probe fallback.
pub fn probe_router(app: Router) -> Router {
    app.fallback(|| async { UNMATCHED })
}

/// Substitute every `:param` / `*wildcard` segment with [`PARAM_VALUE`].
pub fn concrete_path(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            if seg.starts_with(':') || seg.starts_with('*') {
                PARAM_VALUE
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Send one credential-less request with an empty body; return the status.
pub async fn probe(app: &Router, method: &str, path: &str) -> StatusCode {
    let req = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).expect("method"))
        .uri(concrete_path(path))
        .body(Body::empty())
        .expect("request");
    app.clone().oneshot(req).await.expect("infallible").status()
}

pub fn is_routed(status: StatusCode) -> bool {
    status != UNMATCHED && status != StatusCode::METHOD_NOT_ALLOWED
}

/// One `.route("path", ...)` registration found in the source tree.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceRoute {
    pub file: String,
    pub method: String,
    pub path: String,
}

const METHODS: &[(&str, &str)] = &[
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("patch", "PATCH"),
    ("delete", "DELETE"),
    ("head", "HEAD"),
    ("options", "OPTIONS"),
];

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read src dir") {
        let p = entry.expect("dir entry").path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// Strip `//` line comments (outside string literals) so commented-out
/// registrations and doc examples are not scanned.
pub fn strip_line_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let mut in_str = false;
        let mut prev = '\0';
        let mut cut = line.len();
        let chars: Vec<(usize, char)> = line.char_indices().collect();
        for (i, &(idx, c)) in chars.iter().enumerate() {
            if c == '"' && prev != '\\' {
                in_str = !in_str;
            }
            if !in_str && c == '/' && chars.get(i + 1).map(|x| x.1) == Some('/') {
                cut = idx;
                break;
            }
            prev = c;
        }
        out.push_str(&line[..cut]);
        out.push('\n');
    }
    out
}

/// Scan every `.route("<path>", <expr>)` in `src/**`.
pub fn scan_source_routes() -> Vec<SourceRoute> {
    let root = src_dir();
    let mut files = Vec::new();
    rs_files(&root, &mut files);
    files.sort();
    let mut found = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .expect("under src")
            .to_string_lossy()
            .replace('\\', "/");
        if SCAN_EXCLUDED_FILES.contains(&rel.as_str()) {
            continue;
        }
        let src = strip_line_comments(&std::fs::read_to_string(&file).expect("read rs"));
        let bytes = src.as_bytes();
        let mut from = 0;
        while let Some(off) = src[from..].find(".route(") {
            let start = from + off + ".route(".len();
            from = start;
            let rest = &src[start..];
            let trimmed = rest.trim_start();
            assert!(
                trimmed.starts_with('"'),
                "{rel}: .route( with a non-literal path; the route-table scan only \
                 supports string-literal paths. Use a literal or extend the scan."
            );
            let lit_start = start + (rest.len() - trimmed.len()) + 1;
            let lit_end = lit_start + src[lit_start..].find('"').expect("closing quote");
            let path = src[lit_start..lit_end].to_string();
            // Method-router expression: up to the paren closing `.route(`.
            let mut depth = 1i32;
            let mut i = lit_end + 1;
            let mut in_str = false;
            while i < bytes.len() && depth > 0 {
                let c = bytes[i] as char;
                if c == '"' && bytes[i - 1] as char != '\\' {
                    in_str = !in_str;
                } else if !in_str {
                    if c == '(' {
                        depth += 1;
                    } else if c == ')' {
                        depth -= 1;
                    }
                }
                i += 1;
            }
            let expr = &src[lit_end + 1..i.saturating_sub(1)];
            let mut methods = BTreeSet::new();
            for (tok, m) in METHODS {
                let needle = format!("{tok}(");
                let mut s = 0;
                while let Some(o) = expr[s..].find(&needle) {
                    let at = s + o;
                    let before = expr[..at].chars().last();
                    if !before.is_some_and(|b| b.is_alphanumeric() || b == '_') {
                        methods.insert(*m);
                    }
                    s = at + needle.len();
                }
            }
            assert!(
                !methods.is_empty(),
                "{rel}: .route(\"{path}\", ...) has no recognisable method router"
            );
            for m in methods {
                found.push(SourceRoute {
                    file: rel.clone(),
                    method: m.to_string(),
                    path: path.clone(),
                });
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Mounted candidates for a source-relative path, in probe order.
pub fn mounted_candidates(path: &str) -> [String; 2] {
    [path.to_string(), format!("/v1{path}")]
}
