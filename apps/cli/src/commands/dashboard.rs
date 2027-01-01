//! `anseo dashboard open` — FR-16.
//!
//! Opens the local Dashboard in the user's default browser. Phase 1 defers the
//! "start the web server if not running" half of the AC to Story 4.5 — when
//! `apps/web` becomes a real bundled server. For now we open the URL and rely
//! on `docker compose up` (Story 1.4) being the path that brings the web
//! container online.

use std::process::ExitStatus;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::process::{Command, Stdio};

use anseo_core::AnseoError;
use clap::Args;

use crate::redact::{
    is_web_address, looks_like_connection_string, refuse_connection_string, shown_web_address,
};

#[derive(Debug, Args)]
pub struct OpenArgs {
    /// Dashboard URL. Defaults to the ANSEO_DASHBOARD_URL env var or
    /// `http://127.0.0.1:5173` (the compose default).
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,

    /// Print the URL to stdout instead of attempting to open a browser.
    /// Useful on headless hosts (CI, ssh-only servers).
    #[arg(long)]
    pub print: bool,
}

pub fn run(args: OpenArgs) -> Result<(), AnseoError> {
    let url = resolve_url(args.url);
    // A web address can hold a user name and a password, and is used as it
    // is. Anything else that looks like a connection string is a mistake.
    if !is_web_address(&url) {
        refuse_connection_string("the dashboard URL (--url or ANSEO_DASHBOARD_URL)", &url)?;
    }
    let shown = shown_web_address(&url);
    if args.print {
        println!("{shown}");
        return Ok(());
    }
    // The program that opens the browser quotes an address it cannot open.
    let holds_password = looks_like_connection_string(&url);
    let status = open_in_browser(&url, holds_password)?;
    if holds_password && !status.success() {
        eprintln!(
            "warning: the browser did not open; the details are hidden, because the address \
             holds a password"
        );
    }
    eprintln!("Opening {shown} ...");
    Ok(())
}

fn resolve_url(arg: Option<String>) -> String {
    if let Some(u) = arg {
        return u;
    }
    if let Ok(u) = std::env::var("ANSEO_DASHBOARD_URL") {
        if !u.is_empty() {
            return u;
        }
    }
    "http://127.0.0.1:5173".to_string()
}

/// Run the program that opens the browser. `quiet` discards its output.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn run_browser_command(
    mut command: Command,
    quiet: bool,
    name: &str,
) -> Result<ExitStatus, AnseoError> {
    if quiet {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    command
        .status()
        .map_err(|e| AnseoError::Internal(anyhow::anyhow!("failed to spawn `{name}`: {e}")))
}

#[cfg(target_os = "macos")]
fn open_in_browser(url: &str, quiet: bool) -> Result<ExitStatus, AnseoError> {
    let mut command = Command::new("open");
    command.arg(url);
    run_browser_command(command, quiet, "open")
}

#[cfg(target_os = "linux")]
fn open_in_browser(url: &str, quiet: bool) -> Result<ExitStatus, AnseoError> {
    let mut command = Command::new("xdg-open");
    command.arg(url);
    run_browser_command(command, quiet, "xdg-open")
}

#[cfg(target_os = "windows")]
fn open_in_browser(url: &str, quiet: bool) -> Result<ExitStatus, AnseoError> {
    let mut command = Command::new("cmd");
    command.args(["/C", "start", "", url]);
    run_browser_command(command, quiet, "start")
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn open_in_browser(_url: &str, _quiet: bool) -> Result<ExitStatus, AnseoError> {
    Err(AnseoError::Internal(anyhow::anyhow!(
        "unsupported platform for `anseo dashboard open`; use `--print` and open the URL yourself"
    )))
}
