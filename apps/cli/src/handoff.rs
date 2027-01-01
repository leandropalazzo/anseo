//! T1/T2 handoff: health-wait, browser-open, print URL + first-run code (Story 37.10).
//!
//! Story 37.11 replaces `generate_first_run_code()` with a real API-minted token.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anseo_core::OpenGeoError;

/// Poll `http://127.0.0.1:{port}/healthz` every 500 ms until it returns 200
/// or `timeout` elapses.
pub fn wait_for_health(port: u16, timeout: Duration) -> Result<(), OpenGeoError> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(400))
        .build()
        .map_err(|e| OpenGeoError::Config(format!("handoff: failed to build HTTP client: {e}")))?;
    let url = format!("http://127.0.0.1:{port}/healthz");
    let deadline = Instant::now() + timeout;
    eprintln!("  Waiting for service health at {url}...");
    loop {
        if let Ok(resp) = client.get(&url).send() {
            if resp.status().is_success() {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(OpenGeoError::Config(format!(
                "timed out waiting for anseo serve to become healthy \
                 (checked {url} for {} s)",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Attempt to open `url` in the default browser using the platform-appropriate
/// command. Errors are silently ignored — terminal output is the fallback.
pub fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = spawn_opener("open", &[], url);
    #[cfg(target_os = "linux")]
    let _ = spawn_opener("xdg-open", &[], url);
    #[cfg(target_os = "windows")]
    let _ = spawn_opener("cmd", &["/C", "start", ""], url);
    // Unsupported platforms: silently skip.
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let _ = url;
}

/// Start `<program> <args…> <url>` without waiting for it.
///
/// The child gets no stdin and no stdout of ours. An opener, or the browser
/// it starts, may write to its stdout and may outlive `anseo init`: with an
/// inherited stdout that text would land in front of the `--json` object,
/// and a caller reading our stdout through a pipe would wait for the browser
/// to exit.
fn spawn_opener(program: &str, args: &[&str], url: &str) -> std::io::Result<Child> {
    Command::new(program)
        .args(args)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
}

/// Print the handoff URL and first-run code unconditionally to stderr.
/// Called even when auto-open succeeds, so the terminal always has a receipt.
pub fn print_handoff(url: &str, code: &str) {
    eprintln!("  URL:  {url}");
    eprintln!("  Code: {code}");
}

/// Call `POST http://127.0.0.1:{port}/v1/setup/first-run/register` and return
/// the one-time UUID code. Falls back to `"SETUP"` on any error so the CLI
/// degrades gracefully when the local API is not reachable.
pub fn generate_first_run_code(port: u16, tier: u8) -> String {
    let url = format!("http://127.0.0.1:{port}/v1/setup/first-run/register");
    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(_) => return first_run_fallback(),
    };
    let resp = client
        .post(&url)
        .header("Host", format!("127.0.0.1:{port}"))
        // AC1: body carries both tier and project_id.  No natural project
        // identifier is available at the CLI call site without new plumbing,
        // so project_id is sent as null; the server accepts Option<String>.
        .json(&serde_json::json!({ "tier": tier as i64, "project_id": null }))
        .send();
    match resp {
        Ok(r) if r.status().is_success() => match r.json::<serde_json::Value>() {
            Ok(v) => match v["code"].as_str() {
                Some(c) if !c.is_empty() => {
                    // AC2: validate the server returned a proper UUID before
                    // embedding it in the setup URL; fall back otherwise.
                    if uuid::Uuid::parse_str(c).is_ok() {
                        c.to_string()
                    } else {
                        first_run_fallback()
                    }
                }
                _ => first_run_fallback(),
            },
            Err(_) => first_run_fallback(),
        },
        _ => first_run_fallback(),
    }
}

fn first_run_fallback() -> String {
    eprintln!("  Warning: could not mint first-run code; using fallback");
    "SETUP".to_string()
}

// ── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_health_times_out_when_nothing_listening() {
        // Port 1 is almost always closed (requires root); 1 s timeout keeps test fast.
        let result = wait_for_health(1, Duration::from_secs(1));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("timed out"), "error message: {msg}");
    }

    #[test]
    fn wait_for_health_succeeds_when_server_responds() {
        let port = spawn_mock_health_server();
        // Give the thread a moment to bind and start accepting.
        std::thread::sleep(Duration::from_millis(5));
        let result = wait_for_health(port, Duration::from_secs(3));
        assert!(result.is_ok(), "health check should succeed: {result:?}");
    }

    #[test]
    fn generate_first_run_code_returns_nonempty_string() {
        // No local API server — falls back to "SETUP", still non-empty.
        let code = generate_first_run_code(1, 0);
        assert!(!code.is_empty());
    }

    // T10 — fallback when server is unreachable (closed port).
    #[test]
    fn generate_first_run_code_returns_fallback_when_no_server() {
        // Port 1 requires root to bind, so it is reliably closed on any
        // non-root CI or dev machine.
        let code = generate_first_run_code(1, 1);
        assert_eq!(code, "SETUP", "must return fallback when no server");
    }

    // T10 (mock server) — verifies method, path, body, and UUID return value.
    #[test]
    fn generate_first_run_code_calls_correct_path_and_returns_uuid() {
        use std::io::{Read as _, Write as _};

        let uuid_str = "550e8400-e29b-41d4-a716-446655440000";
        let response_body = format!("{{\"code\":\"{uuid_str}\"}}");
        let content_length = response_body.len();
        let response = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n\
             Content-Length: {content_length}\r\nConnection: close\r\n\r\n{response_body}"
        );

        // Bind before spawning: the OS queues the client TCP connection in its
        // SYN backlog even before accept() is called, so no sleep is needed.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let resp_clone = response.clone();
        let handle: std::thread::JoinHandle<String> = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Read headers byte-by-byte until \r\n\r\n.
            let mut header_buf: Vec<u8> = Vec::with_capacity(1024);
            let mut byte = [0u8; 1];
            loop {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                header_buf.push(byte[0]);
                if header_buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            // Read body by Content-Length.
            let header_str = String::from_utf8_lossy(&header_buf);
            let body_len: usize = header_str
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|l| l.split_once(':').map(|x| x.1))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut body_buf = vec![0u8; body_len];
            if body_len > 0 {
                let _ = stream.read_exact(&mut body_buf);
            }
            // Write the response so reqwest can complete.
            let _ = stream.write_all(resp_clone.as_bytes());
            // Return raw request (headers + body) for assertions.
            let mut raw = header_buf;
            raw.extend_from_slice(&body_buf);
            String::from_utf8_lossy(&raw).into_owned()
        });

        let code = generate_first_run_code(port, 1);
        // Thread has already processed the request by the time we return above.
        let raw = handle.join().expect("server thread must not panic");

        // Assert HTTP method and path (first request line).
        let first_line = raw.lines().next().unwrap_or("");
        assert!(
            first_line.starts_with("POST "),
            "method must be POST, got: {first_line}"
        );
        assert!(
            first_line.contains("/v1/setup/first-run/register"),
            "path must be /v1/setup/first-run/register, got: {first_line}"
        );

        // Assert JSON body contains tier and project_id keys.
        let body_start = raw.find("\r\n\r\n").expect("CRLF-CRLF in request") + 4;
        let body_str = &raw[body_start..];
        let body_json: serde_json::Value =
            serde_json::from_str(body_str).expect("valid JSON request body");
        assert_eq!(body_json["tier"].as_i64(), Some(1), "tier must be 1");
        assert!(
            body_json.get("project_id").is_some(),
            "project_id key must be present in request body"
        );

        assert_eq!(code, uuid_str, "must return the UUID from the API response");
    }

    #[test]
    fn open_browser_does_not_panic_on_invalid_url() {
        // Should silently ignore errors, not panic.
        open_browser("not-a-real-url");
    }

    /// The opener must not inherit our stdout (Story 37.13: `anseo init
    /// --json` prints one object there and nothing else). `/bin/sh` stands in
    /// for the opener and records whether its stdout is `/dev/null`; the
    /// "URL" it is given is the file to record that in.
    #[cfg(unix)]
    #[test]
    fn opener_does_not_inherit_stdout() {
        let dir = tempfile::TempDir::new().unwrap();
        let verdict = dir.path().join("stdout-is");
        let script = "if [ /dev/stdout -ef /dev/null ]; then echo null > \"$1\"; \
                      else echo inherited > \"$1\"; fi";
        let mut child = spawn_opener(
            "/bin/sh",
            &["-c", script, "opener"],
            verdict.to_str().unwrap(),
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(&verdict).unwrap(), "null\n");
    }

    // Spin up a minimal HTTP/1.1 server that returns 200 OK for any request.
    fn spawn_mock_health_server() -> u16 {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut s in listener.incoming().take(10).flatten() {
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        port
    }
}
