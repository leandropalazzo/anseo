//! Story 67.1 — cold start: a real `anseo-mcp` process over stdio with no
//! `/v1` API, no database, and no API key or project.
//!
//! * `audit` runs in-process and matches `anseo audit` for the same input.
//! * API-backed tools say to run `anseo serve`, and the server stays alive.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use anseo_audit::{crawl_and_audit, evaluate_gate, AuditOptions, FailOn};
use serde_json::{json, Value};

const SERVE_HINT: &str = "Start a local Anseo API with `anseo serve` to use this tool";

const HOME_PAGE: &str = r#"<!doctype html><html><head><title>Acme Widgets</title></head>
<body><h1>Acme Widgets</h1><p>We make widgets.</p><a href="/about">About</a></body></html>"#;

const ABOUT_PAGE: &str = r#"<!doctype html><html><head><title>About Acme</title></head>
<body><h1>What is Acme?</h1><p>Acme builds widgets for teams.</p></body></html>"#;

// ---------------------------------------------------------------------------
// Local HTTP server
// ---------------------------------------------------------------------------

struct TestServer {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl TestServer {
    /// Serves a two-page site, plus `POST /v1/audit` when `api_report` is set.
    /// Every request line is recorded.
    fn start(api_report: Option<Value>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let seen = seen.clone();
                let report = api_report.clone();
                std::thread::spawn(move || serve_one(stream, &seen, report));
            }
        });
        Self { base, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn serve_one(stream: TcpStream, seen: &Mutex<Vec<String>>, api_report: Option<Value>) {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut content_length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; content_length];
    let _ = reader.read_exact(&mut body);

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    seen.lock().unwrap().push(format!("{method} {path}"));

    let (status, content_type, response) = match (path, api_report) {
        ("/", _) => ("200 OK", "text/html", HOME_PAGE.to_string()),
        ("/about", _) => ("200 OK", "text/html", ABOUT_PAGE.to_string()),
        ("/v1/audit", Some(report)) => ("200 OK", "application/json", report.to_string()),
        _ => ("404 Not Found", "text/plain", String::new()),
    };
    let _ = write!(
        reader.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    );
}

/// A loopback URL with nothing listening on it.
fn closed_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

// ---------------------------------------------------------------------------
// MCP process
// ---------------------------------------------------------------------------

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next_id: u64,
}

impl Mcp {
    /// Spawn `anseo-mcp` with a scrubbed environment and complete `initialize`.
    fn start(api_url: &str) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_anseo-mcp"));
        command
            .env_clear()
            .env("ANSEO_API_URL", api_url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn anseo-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut mcp = Self {
            child,
            stdin,
            lines,
            next_id: 0,
        };
        let init = mcp.request("initialize", json!({}));
        assert_eq!(init["result"]["serverInfo"]["name"], "anseo-mcp", "{init}");
        mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        mcp
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write to anseo-mcp");
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|e| panic!("no reply to {method}: {e}"));
        let reply: Value = serde_json::from_str(&line).expect("reply is JSON");
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )
    }

    fn assert_lists_audit(&mut self) {
        let list = self.request("tools/list", json!({}));
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert!(tools.iter().any(|t| t["name"] == "audit"), "{list}");
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------
// Expected results
// ---------------------------------------------------------------------------

/// Reduce an `AuditReport` (as JSON) to the fields `AuditOutput` carries.
fn project_report(report: &Value) -> Value {
    let pages = report["pages"].as_array().expect("pages");
    let findings: Vec<Value> = pages
        .iter()
        .flat_map(|page| {
            page["findings"]
                .as_array()
                .expect("findings")
                .iter()
                .filter(|f| f["status"] != "pass")
                .map(|f| {
                    json!({
                        "page_url": page["url"],
                        "rule_id": f["rule_id"],
                        "category": f["category"],
                        "severity": f["severity"],
                        "status": f["status"],
                        "message": f["message"],
                    })
                })
        })
        .collect();
    json!({
        "target": report["target"],
        "overall_score": report["overall_score"],
        "pages_crawled": pages.len(),
        "findings": findings,
        "gate_passed": report["gate"]["passed"],
    })
}

/// Drop the per-call `trace_id` so two outputs can be compared whole.
fn without_trace_id(reply: &Value) -> Value {
    let mut result = reply["result"].clone();
    let trace = result
        .as_object_mut()
        .unwrap_or_else(|| panic!("expected a result: {reply}"))
        .remove("trace_id");
    assert!(trace.is_some(), "{reply}");
    result
}

fn library_report(target: &str) -> Value {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let report = rt
        .block_on(crawl_and_audit(target, AuditOptions::default()))
        .expect("library audit");
    let gate = evaluate_gate(&report, &[FailOn::parse("high")]);
    serde_json::to_value(report.with_gate(gate)).unwrap()
}

/// Build the `anseo` CLI into the same target directory as `anseo-mcp`.
fn build_cli() -> PathBuf {
    let mcp = PathBuf::from(env!("CARGO_BIN_EXE_anseo-mcp"));
    let profile_dir = mcp.parent().unwrap();
    let mut command = Command::new(env!("CARGO"));
    command
        .args(["build", "--locked", "-p", "anseo-cli", "--bin", "anseo"])
        .arg("--target-dir")
        .arg(profile_dir.parent().unwrap())
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if profile_dir.ends_with("release") {
        command.arg("--release");
    }
    assert!(command.status().expect("run cargo").success());
    profile_dir.join(format!("anseo{}", std::env::consts::EXE_SUFFIX))
}

fn cli_report(target: &str) -> Value {
    let output = Command::new(build_cli())
        .env_clear()
        .args(["audit", target, "--format", "json", "--fail-on", "high"])
        .output()
        .expect("run anseo audit");
    // A failed gate exits non-zero but still prints the report.
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "anseo audit did not print JSON ({e}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn audit_works_cold_and_matches_the_library_and_cli() {
    let site = TestServer::start(None);
    let target = format!("{}/", site.base);

    let mut mcp = Mcp::start(&closed_url());
    mcp.assert_lists_audit();
    let reply = mcp.call("audit", json!({ "target": target, "fail_on": ["high"] }));
    let actual = without_trace_id(&reply);

    assert_eq!(actual["pages_crawled"], 2, "{actual}");
    assert!(!actual["findings"].as_array().unwrap().is_empty());
    assert!(actual["gate_passed"].is_boolean(), "{actual}");
    assert_eq!(actual, project_report(&library_report(&target)));
    assert_eq!(actual, project_report(&cli_report(&target)));
}

#[test]
fn audit_makes_no_v1_request_even_when_an_api_is_listening() {
    let site = TestServer::start(None);
    let api = TestServer::start(None);

    let mut mcp = Mcp::start(&api.base);
    let reply = mcp.call("audit", json!({ "target": format!("{}/", site.base) }));

    assert!(reply["result"]["overall_score"].is_u64(), "{reply}");
    assert!(reply["result"]
        .get("gate_passed")
        .is_none_or(Value::is_null));
    assert_eq!(api.requests(), Vec::<String>::new());
    assert!(!site.requests().iter().any(|r| r.contains("/v1")));
}

#[test]
fn persisted_audit_goes_through_the_api() {
    let report = json!({
        "target": "https://example.com/",
        "overall_score": 42,
        "pages": [{
            "url": "https://example.com/",
            "title": null,
            "score": 42,
            "findings": [{
                "rule_id": "r1",
                "category": "identity",
                "severity": "high",
                "status": "fail",
                "score": 0,
                "message": "missing",
                "recommendation_kind": "k",
                "evidence": []
            }]
        }]
    });
    let api = TestServer::start(Some(report.clone()));

    let mut mcp = Mcp::start(&api.base);
    let reply = mcp.call(
        "audit",
        json!({ "target": "https://example.com/", "persist": true }),
    );

    let mut expected = project_report(&report);
    expected.as_object_mut().unwrap().remove("gate_passed");
    let mut actual = without_trace_id(&reply);
    actual.as_object_mut().unwrap().remove("gate_passed");
    assert_eq!(actual, expected);
    assert_eq!(api.requests(), vec!["POST /v1/audit".to_string()]);
}

#[test]
fn api_backed_tools_say_how_to_start_the_api_and_the_server_survives() {
    let site = TestServer::start(None);
    let api_url = closed_url();
    let mut mcp = Mcp::start(&api_url);

    let project = json!({ "project": "default" });
    let recommendation = json!({ "project": "default", "recommendation_id": "abc" });
    let calls = [
        ("get_visibility", project.clone()),
        ("compare_brands", project.clone()),
        (
            "run_prompt",
            json!({ "project": "default", "prompt": "best-widgets" }),
        ),
        ("get_citations", project.clone()),
        (
            "list_trends",
            json!({ "project": "default", "window": "7d" }),
        ),
        ("recommend.list", project.clone()),
        ("recommend.show", recommendation.clone()),
        ("recommend.ack", recommendation.clone()),
        ("recommend.dismiss", recommendation.clone()),
        ("recommend.mark_acted", recommendation),
        ("ingest_run", json!({})),
        ("list_plugins", json!({})),
        ("install_plugin", json!({ "id": "ns/name" })),
        ("list_suite_prompts", json!({})),
        (
            "audit",
            json!({ "target": "https://example.com/", "persist": true }),
        ),
    ];
    for (tool, arguments) in calls {
        let reply = mcp.call(tool, arguments);
        let message = reply["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(SERVE_HINT), "{tool}: {reply}");
        assert!(message.contains(&api_url), "{tool}: {reply}");
    }

    mcp.assert_lists_audit();
    let reply = mcp.call("audit", json!({ "target": format!("{}/", site.base) }));
    assert_eq!(reply["result"]["pages_crawled"], 2, "{reply}");
}
