//! `ogeo mcp {serve, status, tools, install-config}` — Phase 3 Story 16.7.
//!
//! * `serve` — delegates to the `anseo-mcp` binary.
//! * `status` — TCP-connect probe; informational only (exits 0).
//! * `tools` — fetches the operator-facing `/v1/mcp/tools` catalog.
//! * `install-config` — writes the mcpServers JSON snippet into the
//!   appropriate client config file.

use std::{
    ffi::OsStr,
    net::TcpStream,
    path::{Path, PathBuf},
    time::Duration,
};

use anseo_core::OpenGeoError;
use clap::Args;
use serde::{Deserialize, Serialize};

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

const MCP_BIN_NAME: &str = "anseo-mcp";

/// Locate the `anseo-mcp` binary: explicit override, then the copy installed
/// next to this executable, then `PATH`.
fn find_mcp_bin(
    env_override: Option<&OsStr>,
    current_exe: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Result<PathBuf, String> {
    // An explicit override is used as given, so a wrong value fails loudly at
    // launch instead of silently running a different binary.
    if let Some(bin) = env_override.filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(bin));
    }

    let file_name = format!("{MCP_BIN_NAME}{}", std::env::consts::EXE_SUFFIX);

    if let Some(exe) = current_exe {
        // Also look beside the symlink target, for installs that link
        // `anseo` into a bin directory.
        let resolved = exe.canonicalize().ok();
        for dir in [Some(exe), resolved.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(Path::parent)
        {
            let candidate = dir.join(&file_name);
            if is_executable(&candidate) {
                return Ok(candidate);
            }
        }
    }

    if let Some(found) = path_var.and_then(|paths| {
        std::env::split_paths(paths)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| dir.join(&file_name))
            .find(|candidate| is_executable(candidate))
    }) {
        return Ok(found);
    }

    Err(format!(
        "could not find `{MCP_BIN_NAME}` next to this executable or on your PATH. \
         Download the `anseo-mcp` archive for your platform from \
         https://github.com/leandropalazzo/anseo/releases and put the binary next to `anseo`, \
         build it with `cargo build --release -p anseo-mcp`, \
         or set ANSEO_MCP_BIN to its full path."
    ))
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

pub fn run_serve(args: ServeArgs) -> Result<(), OpenGeoError> {
    let env_override =
        std::env::var_os("ANSEO_MCP_BIN").or_else(|| std::env::var_os("OPENGEO_MCP_BIN")); // deprecated alias
    let bin = find_mcp_bin(
        env_override.as_deref(),
        std::env::current_exe().ok().as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
    .map_err(OpenGeoError::Config)?;

    let mut argv: Vec<String> = Vec::new();
    argv.push("--transport".into());
    argv.push(args.transport.clone());

    if args.transport == "http+sse" {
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
            OpenGeoError::Config(format!(
                "failed to launch {}: {e}. \
                 Ensure `anseo-mcp` is on your PATH or set ANSEO_MCP_BIN.",
                bin.display()
            ))
        })?;

    if status.success() {
        Ok(())
    } else {
        Err(OpenGeoError::Config("anseo-mcp exited non-zero".into()))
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

/// Parse `host:port` from a bare URL like `http://127.0.0.1:7071`.
fn parse_addr(base_url: &str) -> Option<String> {
    // Strip scheme
    let without_scheme = base_url
        .strip_prefix("http://")
        .or_else(|| base_url.strip_prefix("https://"))
        .unwrap_or(base_url);

    // Drop any path component
    let host_port = without_scheme.split('/').next()?;
    Some(host_port.to_string())
}

pub fn run_status(args: StatusArgs) -> Result<(), OpenGeoError> {
    let addr = match parse_addr(&args.base_url) {
        Some(a) => a,
        None => {
            println!(
                "MCP server unreachable: could not parse address from {}",
                args.base_url
            );
            return Ok(());
        }
    };

    match TcpStream::connect_timeout(
        &addr
            .parse()
            .unwrap_or_else(|_| "127.0.0.1:7071".parse().unwrap()),
        Duration::from_secs(3),
    ) {
        Ok(_) => println!("MCP server reachable at {}", args.base_url),
        Err(e) => println!("MCP server unreachable: {e}"),
    }

    Ok(())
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

pub fn run_tools(args: ToolsArgs) -> Result<(), OpenGeoError> {
    let client = reqwest::blocking::Client::builder()
        .build()
        .map_err(|e| OpenGeoError::Config(format!("failed to build HTTP client: {e}")))?;

    let url = format!("{}/v1/mcp/tools", args.api_url.trim_end_matches('/'));
    let mut request = client.get(url);
    if let Ok(api_key) = std::env::var("ANSEO_API_KEY") {
        request = request.bearer_auth(api_key);
    }

    let response = request
        .send()
        .map_err(|e| OpenGeoError::Config(format!("failed to fetch MCP tool catalog: {e}")))?;

    if !response.status().is_success() {
        return Err(OpenGeoError::Config(format!(
            "failed to fetch MCP tool catalog: upstream returned {}",
            response.status()
        )));
    }

    let catalog: McpToolsResponse = response
        .json()
        .map_err(|e| OpenGeoError::Config(format!("failed to decode MCP tool catalog: {e}")))?;

    if args.json {
        let value = serde_json::to_string_pretty(&catalog.tools)
            .map_err(|e| OpenGeoError::Config(format!("failed to encode tool catalog: {e}")))?;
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

fn home_dir() -> Result<PathBuf, OpenGeoError> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(|_| OpenGeoError::Config("cannot determine home directory".into()))
}

fn default_config_path(client: &str) -> Result<PathBuf, OpenGeoError> {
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
                    .map_err(|_| OpenGeoError::Config("%APPDATA% not set".into()))?;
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
        other => Err(OpenGeoError::Config(format!(
            "unknown client {other:?}. Supported: claude-desktop, cursor, zed"
        ))),
    }
}

pub fn run_install_config(args: InstallConfigArgs) -> Result<(), OpenGeoError> {
    // Validate client name regardless of whether config_path is overridden.
    let valid_clients = ["claude-desktop", "cursor", "zed"];
    if !valid_clients.contains(&args.client.as_str()) {
        return Err(OpenGeoError::Config(format!(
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
            OpenGeoError::Config(format!(
                "failed to create config dir {}: {e}",
                parent.display()
            ))
        })?;
    }

    let json = serde_json::to_string_pretty(&snippet)
        .map_err(|e| OpenGeoError::Config(format!("JSON serialization error: {e}")))?;

    std::fs::write(&path, json)
        .map_err(|e| OpenGeoError::Config(format!("failed to write {}: {e}", path.display())))?;

    let label = match args.client.as_str() {
        "claude-desktop" => "Claude Desktop",
        "cursor" => "Cursor",
        "zed" => "Zed",
        other => other,
    };

    println!("Wrote {label} MCP config to: {}", path.display());
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn put_bin(dir: &Path, name: &str, mode: u32) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn env_override_wins_over_sibling_and_path() {
        let dir = tempfile::tempdir().unwrap();
        put_bin(dir.path(), "anseo-mcp", 0o755);
        let exe = dir.path().join("anseo");

        let found = find_mcp_bin(
            Some(OsStr::new("/custom/mcp")),
            Some(&exe),
            Some(dir.path().as_os_str()),
        );
        assert_eq!(found.unwrap(), PathBuf::from("/custom/mcp"));
    }

    #[test]
    fn empty_env_override_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let sibling = put_bin(dir.path(), "anseo-mcp", 0o755);
        let exe = dir.path().join("anseo");

        let found = find_mcp_bin(Some(OsStr::new("")), Some(&exe), None);
        assert_eq!(found.unwrap(), sibling);
    }

    #[test]
    fn sibling_wins_over_path() {
        let install = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let sibling = put_bin(install.path(), "anseo-mcp", 0o755);
        put_bin(other.path(), "anseo-mcp", 0o755);
        let exe = install.path().join("anseo");

        let found = find_mcp_bin(None, Some(&exe), Some(other.path().as_os_str()));
        assert_eq!(found.unwrap(), sibling);
    }

    #[test]
    fn sibling_of_symlink_target_is_found() {
        let install = tempfile::tempdir().unwrap();
        let links = tempfile::tempdir().unwrap();
        put_bin(install.path(), "anseo-mcp", 0o755);
        let exe = put_bin(install.path(), "anseo", 0o755);
        let link = links.path().join("anseo");
        symlink(&exe, &link).unwrap();

        let found = find_mcp_bin(None, Some(&link), None).unwrap();
        assert_eq!(
            found.canonicalize().unwrap(),
            install.path().join("anseo-mcp").canonicalize().unwrap()
        );
    }

    #[test]
    fn falls_back_to_path_and_skips_non_executables() {
        let install = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        put_bin(first.path(), "anseo-mcp", 0o644);
        let expected = put_bin(second.path(), "anseo-mcp", 0o755);
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();
        let exe = install.path().join("anseo");

        let found = find_mcp_bin(None, Some(&exe), Some(&path));
        assert_eq!(found.unwrap(), expected);
    }

    #[test]
    fn missing_binary_gives_actionable_error() {
        let empty = tempfile::tempdir().unwrap();
        let exe = empty.path().join("anseo");

        let err = find_mcp_bin(None, Some(&exe), Some(empty.path().as_os_str())).unwrap_err();
        assert!(err.contains("ANSEO_MCP_BIN"), "{err}");
        assert!(err.contains("releases"), "{err}");
    }
}
