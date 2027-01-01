//! `anseo mcp {serve, status, tools, install-config}` — Phase 3 Story 16.7.
//!
//! * `serve` — delegates to the `anseo-mcp` binary.
//! * `status` — TCP-connect probe; informational only (exits 0).
//! * `tools` — fetches the operator-facing `/v1/mcp/tools` catalog.
//! * `install-config` — writes the mcpServers JSON snippet into the
//!   appropriate client config file.

use std::{
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    time::Duration,
};

use anseo_core::AnseoError;
use clap::Args;
use serde::{Deserialize, Serialize};

use crate::redact::{
    is_web_address, looks_like_connection_string, refuse_connection_string, shown_argument,
    shown_path, shown_web_address, URL_WITH_PASSWORD,
};

// ---------------------------------------------------------------------------
// serve
// ---------------------------------------------------------------------------

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Transport to use: "stdio" (default) or "http+sse".
    #[arg(long, default_value = "stdio")]
    pub transport: String,

    /// Bind address for http+sse transport.
    #[arg(long, default_value = "127.0.0.1:7071")]
    pub bind: String,

    /// Require API key for public HTTP+SSE access.
    #[arg(long)]
    pub allow_public: bool,
}

pub fn run_serve(args: ServeArgs) -> Result<(), AnseoError> {
    // Resolve the anseo-mcp binary path.
    let bin = anseo_core::legacy_compat::env_with_fallback(
        "ANSEO_MCP_BIN",
        anseo_core::legacy_compat::LEGACY_MCP_BIN_ENV,
    )
    .unwrap_or_else(|| "anseo-mcp".to_string());

    // `anseo-mcp` prints a value it cannot use. Its output cannot be checked
    // here: stdio is its protocol channel.
    let mut argv: Vec<String> = Vec::new();
    refuse_connection_string("--transport", &args.transport)?;
    argv.push("--transport".into());
    argv.push(args.transport.clone());

    if args.transport == "http+sse" {
        refuse_connection_string("--bind", &args.bind)?;
        argv.push("--bind".into());
        argv.push(args.bind.clone());
    }

    if args.allow_public {
        argv.push("--allow-public".into());
    }

    let status = std::process::Command::new(&bin)
        .args(&argv)
        .status()
        .map_err(|e| {
            AnseoError::Config(format!(
                "failed to launch {}: {e}. \
                 Ensure `anseo-mcp` is on your PATH or set ANSEO_MCP_BIN.",
                shown_argument(&bin)
            ))
        })?;

    if status.success() {
        Ok(())
    } else {
        Err(AnseoError::Config("anseo-mcp exited non-zero".into()))
    }
}

// ---------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// HTTP+SSE base URL to probe (defaults to http://127.0.0.1:7071).
    #[arg(long, default_value = "http://127.0.0.1:7071")]
    pub base_url: String,
}

/// The host and the port of a base URL: `http://127.0.0.1:7071`,
/// `https://mcp.example` (the port of the scheme) or `127.0.0.1:7071` (a URL
/// without `http://`). `None` when there is no address in it, or when it is a
/// URL of another kind.
fn parse_address(base_url: &str) -> Option<(String, u16)> {
    let url = if is_web_address(base_url) {
        reqwest::Url::parse(base_url)
    } else if base_url.contains("://") || looks_like_connection_string(base_url) {
        return None;
    } else {
        reqwest::Url::parse(&format!("http://{base_url}"))
    }
    .ok()?;
    // An `@` behind the host: the password holds an unencoded `/`, `?` or
    // `#`, and what was read as the host is the user name.
    let after_host = [Some(url.path()), url.query(), url.fragment()];
    if after_host.into_iter().flatten().any(|s| s.contains('@')) {
        return None;
    }
    // An IPv6 address is in brackets in a URL, but not in a socket address.
    let host = url.host_str()?.trim_matches(['[', ']']).to_string();
    Some((host, url.port_or_known_default()?))
}

/// Connect to the first address of `host` that answers.
fn probe(host: &str, port: u16) -> std::io::Result<()> {
    let mut last_error = None;
    for address in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, Duration::from_secs(3)) {
            Ok(_) => return Ok(()),
            Err(e) => last_error = Some(e),
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::ErrorKind::AddrNotAvailable.into()))
}

pub fn run_status(args: StatusArgs) -> Result<(), AnseoError> {
    let shown = shown_base_url(&args.base_url);
    let Some((host, port)) = parse_address(&args.base_url) else {
        // What stands before an `@` can be a password in any form.
        let shown = match args.base_url.contains('@') && shown == args.base_url {
            true => URL_WITH_PASSWORD,
            false => shown.as_str(),
        };
        return Err(AnseoError::Config(format!(
            "--base-url needs an http or https address such as http://127.0.0.1:7071, \
             but it is `{shown}`"
        )));
    };
    match probe(&host, port) {
        Ok(()) => println!("MCP server reachable at {shown}"),
        Err(e) => println!("MCP server unreachable: {e}"),
    }
    Ok(())
}

/// The base URL for a message. `user:password@host` without `http://` is an
/// address here too, so it is looked at as one.
fn shown_base_url(base_url: &str) -> String {
    let as_url = format!("http://{base_url}");
    if !base_url.contains("://") && looks_like_connection_string(&as_url) {
        return shown_web_address(&as_url);
    }
    shown_web_address(base_url)
}

// ---------------------------------------------------------------------------
// tools
// ---------------------------------------------------------------------------

#[derive(Debug, Args)]
pub struct ToolsArgs {
    /// `/v1` base URL to query for the MCP tool catalog.
    #[arg(long, default_value = "http://127.0.0.1:8080")]
    pub api_url: String,

    /// Emit the raw JSON catalog instead of one tool id per line.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Deserialize)]
struct McpToolsResponse {
    tools: Vec<McpToolInfo>,
}

#[derive(Debug, Deserialize, Serialize)]
struct McpToolInfo {
    id: String,
}

pub fn run_tools(args: ToolsArgs) -> Result<(), AnseoError> {
    let client = reqwest::blocking::Client::builder()
        .build()
        .map_err(|e| AnseoError::Config(format!("failed to build HTTP client: {e}")))?;

    let url = format!("{}/v1/mcp/tools", args.api_url.trim_end_matches('/'));
    let mut request = client.get(url);
    if let Ok(api_key) = std::env::var("ANSEO_API_KEY") {
        request = request.bearer_auth(api_key);
    }

    let response = request
        .send()
        .map_err(|e| AnseoError::Config(format!("failed to fetch MCP tool catalog: {e}")))?;

    if !response.status().is_success() {
        return Err(AnseoError::Config(format!(
            "failed to fetch MCP tool catalog: upstream returned {}",
            response.status()
        )));
    }

    let catalog: McpToolsResponse = response
        .json()
        .map_err(|e| AnseoError::Config(format!("failed to decode MCP tool catalog: {e}")))?;

    if args.json {
        let value = serde_json::to_string_pretty(&catalog.tools)
            .map_err(|e| AnseoError::Config(format!("failed to encode tool catalog: {e}")))?;
        println!("{value}");
    } else {
        for tool in catalog.tools {
            println!("{}", tool.id);
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// install-config
// ---------------------------------------------------------------------------

#[derive(Debug, Args)]
pub struct InstallConfigArgs {
    /// Target client: "claude-desktop" (default), "cursor", "zed".
    #[arg(default_value = "claude-desktop")]
    pub client: String,

    /// Override the config file path (for testing).
    #[arg(long)]
    pub config_path: Option<PathBuf>,

    /// API key to embed in the config snippet.
    #[arg(long, env = "ANSEO_API_KEY")]
    pub api_key: Option<String>,
}

fn home_dir() -> Result<PathBuf, AnseoError> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(|_| AnseoError::Config("cannot determine home directory".into()))
}

fn default_config_path(client: &str) -> Result<PathBuf, AnseoError> {
    match client {
        "claude-desktop" => {
            #[cfg(target_os = "macos")]
            {
                Ok(home_dir()?
                    .join("Library/Application Support/Claude/claude_desktop_config.json"))
            }
            #[cfg(target_os = "windows")]
            {
                let appdata = std::env::var("APPDATA")
                    .map_err(|_| AnseoError::Config("%APPDATA% not set".into()))?;
                Ok(PathBuf::from(appdata)
                    .join("Claude")
                    .join("claude_desktop_config.json"))
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                Ok(home_dir()?.join(".config/Claude/claude_desktop_config.json"))
            }
        }
        "cursor" => Ok(home_dir()?.join(".cursor/mcp.json")),
        "zed" => Ok(home_dir()?.join(".config/zed/settings.json")),
        other => Err(AnseoError::Config(format!(
            "unknown client {other:?}. Supported: claude-desktop, cursor, zed"
        ))),
    }
}

pub fn run_install_config(args: InstallConfigArgs) -> Result<(), AnseoError> {
    // Validate client name regardless of whether config_path is overridden.
    let valid_clients = ["claude-desktop", "cursor", "zed"];
    if !valid_clients.contains(&args.client.as_str()) {
        return Err(AnseoError::Config(format!(
            "unknown client {:?}. Supported: claude-desktop, cursor, zed",
            args.client
        )));
    }

    let path = match args.config_path {
        Some(p) => p,
        None => default_config_path(&args.client)?,
    };

    let api_key = args
        .api_key
        .as_deref()
        .unwrap_or("YOUR_API_KEY_HERE")
        .to_string();

    let snippet = serde_json::json!({
        "mcpServers": {
            "anseo": {
                "command": "anseo-mcp",
                "env": {
                    "ANSEO_API_KEY": api_key,
                    "ANSEO_API_URL": "http://127.0.0.1:8080",
                    "ANSEO_PROJECT_ID": "default"
                }
            }
        }
    });

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            AnseoError::Config(format!(
                "failed to create config dir {}: {e}",
                shown_path(parent)
            ))
        })?;
    }

    let json = serde_json::to_string_pretty(&snippet)
        .map_err(|e| AnseoError::Config(format!("JSON serialization error: {e}")))?;

    std::fs::write(&path, json)
        .map_err(|e| AnseoError::Config(format!("failed to write {}: {e}", shown_path(&path))))?;

    let label = match args.client.as_str() {
        "claude-desktop" => "Claude Desktop",
        "cursor" => "Cursor",
        "zed" => "Zed",
        other => other,
    };

    println!("Wrote {label} MCP config to: {}", shown_path(&path));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_of_a_base_url() {
        for (base_url, address) in [
            ("http://127.0.0.1:7071", Some(("127.0.0.1", 7071))),
            ("http://127.0.0.1:7071/some/path", Some(("127.0.0.1", 7071))),
            ("HTTP://localhost:7071", Some(("localhost", 7071))),
            ("https://mcp.example", Some(("mcp.example", 443))),
            ("http://mcp.example", Some(("mcp.example", 80))),
            ("http://[::1]:7071", Some(("::1", 7071))),
            ("127.0.0.1:7071", Some(("127.0.0.1", 7071))),
            ("localhost", Some(("localhost", 80))),
            ("http://anseo:pw@127.0.0.1:7071", Some(("127.0.0.1", 7071))),
            ("anseo:pw@127.0.0.1:7071", Some(("127.0.0.1", 7071))),
            ("", None),
            ("not an address", None),
            ("http://", None),
            ("http://127.0.0.1:99999", None),
            ("http://anseo:pw/x@127.0.0.1:7071", None),
            ("http://anseo:12/3@127.0.0.1:7071", None),
            ("anseo:12/3@127.0.0.1:7071", None),
            ("ftp://127.0.0.1:7071", None),
            ("postgres://anseo:pw@127.0.0.1:5432/app", None),
            ("host=127.0.0.1 password=pw", None),
            ("password=pw", None),
        ] {
            let found = parse_address(base_url);
            assert_eq!(
                found.as_ref().map(|(host, port)| (host.as_str(), *port)),
                address,
                "{base_url}"
            );
        }
    }

    #[test]
    fn the_base_url_is_shown_without_a_password() {
        for (base_url, shown) in [
            ("http://127.0.0.1:7071", "http://127.0.0.1:7071"),
            ("127.0.0.1:7071", "127.0.0.1:7071"),
            ("not an address", "not an address"),
            (
                "http://anseo:pw@127.0.0.1:7071/x",
                "http://127.0.0.1:7071/x",
            ),
            ("anseo:pw@127.0.0.1:7071/x", "http://127.0.0.1:7071/x"),
            ("anseo:pw/x@127.0.0.1:7071", "<URL with a password>"),
            (
                "postgres://anseo:pw@127.0.0.1/app",
                "postgres://anseo:***@127.0.0.1/app",
            ),
        ] {
            assert_eq!(shown_base_url(base_url), shown);
        }
    }
}
