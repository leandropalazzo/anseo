//! `anseo init` — scaffold a new Anseo project (FR-10) with tier selection (37.6)
//! and bring-up core (37.8).
//!
//! ## Flow
//!
//! **Fresh init:**
//! 1. Detect recommended deployment tier (T2 if Docker Compose available, T1 otherwise).
//! 2. Interactive TTY: prompt user to confirm or change tier.
//!    Non-interactive (`--yes` or non-TTY): tier 0 (solo CLI, CI-safe).
//! 3. Scaffold `anseo.yaml`, `.gitignore`, `README.md`.
//!    Tier 0 without a terminal (or with `--yes`), unless `--skip-benchmark`
//!    is given: stop here with exit 64 when `anseo.yaml` has no brand or no
//!    prompt of the user's own (37.13). The scaffolded files stay; no key is
//!    read and the database is not opened.
//! 4. Bring up the tier backend (no-op for T0, spawn serve for T1, compose-up for T2).
//! 5. Call `run_preflight()` (stub in 37.8, real identity probe in 37.9).
//! 6. Tier 1/2: wait for health and hand off to the web onboarding (37.10).
//!    Tier 0: run the first benchmark and show its verdict (37.13, see
//!    [`crate::t0_benchmark`]), unless `--skip-benchmark` is given.
//!
//! **Output streams:** everything a person reads while init works goes to
//! stderr: progress, the questions (tier, overwrite, brand, first question,
//! provider, providers list; the hidden key prompt is written to the terminal itself by
//! `rpassword`) and the output of the child processes init starts. Stdout
//! carries only the Tier 0 verdict, or, with `--json`, exactly one JSON object
//! whatever init's outcome (verdict, skip or error). An invalid command line
//! is rejected by the argument parser before init runs: then stdout is empty
//! and the exit code is 2.
//!
//! **Dirty-init recovery** (prior crash after scaffold but before bring-up):
//! If `anseo.yaml` already exists and `--force` is NOT set, read the tier from
//! the existing config and skip re-scaffolding. Jump straight to bring-up.
//! This is also how a second `anseo init` in a project repeats the Tier 0
//! benchmark.
//!
//! **Overwrite flags:** `--force` re-scaffolds unconditionally. `--no-overwrite`
//! matters only when `anseo.yaml` does not exist yet: init then refuses, exits
//! non-zero and writes nothing if `.gitignore` or `README.md` exists. When
//! `anseo.yaml` exists, init resumes from it with or without `--no-overwrite`
//! and writes no scaffold file. Declining the interactive overwrite prompt
//! exits non-zero without partial writes.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, IsTerminal, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anseo_core::OpenGeoError;
use clap::Args;

use crate::preflight::{run_preflight, PreflightOpts};
use crate::scaffold::{anseo_yaml, GITIGNORE, README};
use crate::t0_benchmark::{self, BenchmarkOptions, Failure, SkipReason};

/// Default port `anseo serve` binds on (mirrors `DEFAULT_PORT` in serve.rs).
const SERVE_PORT: u16 = 8080;

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Target directory. Defaults to the current working directory.
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,

    /// Overwrite existing files without prompting.
    #[arg(long, conflicts_with = "no_overwrite")]
    pub force: bool,

    /// Refuse to overwrite any existing file; exit non-zero if any would have
    /// been overwritten. Useful for CI scripts that need a clean scaffold.
    /// No effect when anseo.yaml already exists: init then resumes from it
    /// and writes no scaffold file.
    #[arg(long, conflicts_with = "force")]
    pub no_overwrite: bool,

    /// Non-interactive mode: ask nothing. Skips the tier prompt and defaults
    /// to Tier 0 (solo CLI); on Tier 0 no brand, prompt, key or provider
    /// question is asked and anseo.yaml is not edited. Unless --skip-benchmark
    /// is given, anseo.yaml must therefore already hold your own brand and a
    /// prompt of your own (a new project does not: exit 64), and a provider
    /// key must be configured. Implies --force for existing files unless
    /// --no-overwrite is also set.
    #[arg(long)]
    pub yes: bool,

    /// Adopt the database's sentinel UUID as this instance's identity.
    /// Resolves a mismatch between the DB sentinel and the local sentinel file
    /// by overwriting the local file with the DB value.
    #[arg(long)]
    pub adopt_instance: bool,

    /// Clear the sentinel from the database and the local file, then create a
    /// fresh UUID on this run. Use with caution: this severs the identity link.
    #[arg(long)]
    pub reinit: bool,

    /// Skip the automatic browser-open after bring-up. The setup URL and
    /// first-run code are still printed to the terminal.
    #[arg(long)]
    pub no_open: bool,

    /// Seconds to wait for the backend to become healthy before giving up.
    #[arg(long, default_value_t = 30)]
    pub timeout_secs: u64,

    /// Print exactly one JSON object on stdout and no human text: the Tier 0
    /// benchmark verdict, or a `skipped` / `error` object. Progress,
    /// questions and warnings stay on stderr.
    #[arg(long)]
    pub json: bool,

    /// Tier 0: finish after the scaffold without asking for a brand name, a
    /// first question or a provider key and without calling a provider. No effect on Tier 1
    /// and 2, which have no inline benchmark.
    #[arg(long)]
    pub skip_benchmark: bool,
}

/// Each scaffolded file as a `(path, contents)` pair.
fn scaffold_files(tier: u8) -> Vec<(&'static str, Cow<'static, str>)> {
    vec![
        ("anseo.yaml", Cow::Owned(anseo_yaml(tier))),
        (".gitignore", Cow::Borrowed(GITIGNORE)),
        ("README.md", Cow::Borrowed(README)),
    ]
}

/// Probe for Docker Compose availability.
///
/// Returns `true` when `docker compose version` exits 0 (daemon reachable +
/// compose plugin present). Abstracted as a function for unit-test injection.
fn docker_compose_available() -> bool {
    Command::new("docker")
        .args(["compose", "version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Detect the recommended deployment tier based on the current environment.
///
/// - Tier 2 (Docker Compose): `docker compose version` exits 0.
/// - Tier 1 (single binary `anseo serve`): Docker not available.
pub fn detect_recommended_tier() -> u8 {
    if docker_compose_available() {
        2
    } else {
        1
    }
}

pub fn tier_description(tier: u8) -> &'static str {
    match tier {
        0 => "solo CLI (no server)",
        1 => "single binary (anseo serve)",
        2 => "Docker Compose",
        _ => "unknown",
    }
}

/// Interactive tier-confirmation prompt (recommendation-with-Enter, not a menu).
///
/// Shows the detected recommendation and waits for the user to press Enter
/// (accept) or type 0/1/2 (change). Re-prompts on invalid input.
///
/// The question is written to `prompt`, which in production is stderr: a
/// person still sees it when stdout is redirected, and `--json` keeps stdout
/// for its one object. A closed input accepts the recommendation.
fn prompt_tier(
    recommended: u8,
    input: &mut dyn BufRead,
    prompt: &mut dyn Write,
) -> Result<u8, OpenGeoError> {
    let desc = tier_description(recommended);
    loop {
        write!(
            prompt,
            "Detected: Tier {recommended} — {desc}.\n  \
             0 = {}: the first benchmark runs right here\n  \
             1 = {}\n  \
             2 = {}\n\
             Press Enter to confirm, or type 0 / 1 / 2 to change: ",
            tier_description(0),
            tier_description(1),
            tier_description(2),
        )
        .and_then(|()| prompt.flush())
        .map_err(|e| OpenGeoError::Config(format!("failed to write the tier prompt: {e}")))?;

        let mut line = String::new();
        input
            .read_line(&mut line)
            .map_err(|e| OpenGeoError::Config(format!("failed to read tier input: {e}")))?;

        match line.trim() {
            "" => return Ok(recommended),
            "0" => return Ok(0),
            "1" => return Ok(1),
            "2" => return Ok(2),
            _ => {
                writeln!(
                    prompt,
                    "Please type 0, 1, or 2 (or press Enter to accept Tier {recommended})."
                )
                .map_err(|e| {
                    OpenGeoError::Config(format!("failed to write the tier prompt: {e}"))
                })?;
            }
        }
    }
}

/// What `anseo init` takes from the machine it runs on. Production reads it
/// from the process ([`Host::from_process`]); tests pass their own, so no
/// test depends on port 8080, on Docker, on a terminal or on `DATABASE_URL`.
struct Host {
    /// Port the Tier 1/2 backend answers on.
    serve_port: u16,
    /// The Docker executable.
    docker: OsString,
    /// `DATABASE_URL`, when set.
    database_url: Option<String>,
    /// Whether stdin is a terminal, i.e. whether a person can be asked.
    stdin_is_terminal: bool,
}

impl Host {
    fn from_process() -> Self {
        Self {
            serve_port: SERVE_PORT,
            docker: OsString::from("docker"),
            database_url: std::env::var("DATABASE_URL").ok(),
            stdin_is_terminal: std::io::stdin().is_terminal(),
        }
    }
}

// ─── Bring-up helpers ─────────────────────────────────────────────────────────

/// Returns `true` if something is already accepting TCP connections on
/// `127.0.0.1:{port}`. Used to detect a running `anseo serve` before spawning
/// a second instance.
pub fn is_port_listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(200),
    )
    .is_ok()
}

/// Spawn `anseo serve --projects-dir <dir>` as a fully detached background
/// process. Dropping the returned `Child` does NOT kill the child — the process
/// is independent from its parent's lifetime.
fn spawn_serve(dir: &Path) -> Result<(), OpenGeoError> {
    Command::new("anseo")
        .args(["serve", "--projects-dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| OpenGeoError::Config(format!("failed to spawn `anseo serve`: {e}")))?;
    Ok(())
}

/// Resolve the Docker Compose file to use for Tier 2, in priority order:
///
/// 1. `<dir>/infra/docker/compose.yml` — source checkout
/// 2. `<dir>/compose.yml` — standalone already downloaded
/// 3. Download `https://anseo.ai/compose.yml` to `<dir>/compose.yml`
pub fn resolve_compose_path(dir: &Path) -> Result<PathBuf, OpenGeoError> {
    let infra = dir.join("infra/docker/compose.yml");
    if infra.exists() {
        return Ok(infra);
    }
    let standalone = dir.join("compose.yml");
    if standalone.exists() {
        return Ok(standalone);
    }
    download_compose(dir)?;
    Ok(dir.join("compose.yml"))
}

/// Download `compose.yml` (and `.env.example` → `.env` if absent) from anseo.ai.
fn download_compose(dir: &Path) -> Result<(), OpenGeoError> {
    eprintln!("Downloading compose.yml from anseo.ai...");
    let bytes = reqwest::blocking::get("https://anseo.ai/compose.yml")
        .map_err(|e| OpenGeoError::Config(format!("failed to fetch compose.yml: {e}")))?
        .bytes()
        .map_err(|e| OpenGeoError::Config(format!("failed to read compose.yml response: {e}")))?;
    std::fs::write(dir.join("compose.yml"), &bytes)
        .map_err(|e| OpenGeoError::Config(format!("failed to write compose.yml: {e}")))?;

    if !dir.join(".env").exists() {
        eprintln!("Downloading .env.example from anseo.ai...");
        if let Ok(resp) = reqwest::blocking::get("https://anseo.ai/.env.example") {
            if let Ok(b) = resp.bytes() {
                let _ = std::fs::write(dir.join(".env"), &b);
            }
        }
    }
    Ok(())
}

/// Where the output of a child process that reports progress goes: our own
/// stderr. Stdout belongs to the verdict or to the single `--json` object, so
/// no child may inherit it.
fn child_output_to_stderr() -> Stdio {
    Stdio::from(std::io::stderr())
}

/// Run `<docker> compose -f <compose_path> up -d`, with the child's stdout
/// sent to `child_stdout`. Propagates the exit code as an error if compose
/// exits non-zero.
fn run_compose_up(
    docker: &OsStr,
    compose_path: &Path,
    child_stdout: Stdio,
) -> Result<(), OpenGeoError> {
    let status = Command::new(docker)
        .args(["compose", "-f"])
        .arg(compose_path)
        .args(["up", "-d"])
        .stdin(Stdio::null())
        .stdout(child_stdout)
        .status()
        .map_err(|e| OpenGeoError::Config(format!("failed to run `docker compose up -d`: {e}")))?;
    if !status.success() {
        return Err(OpenGeoError::Config(format!(
            "`docker compose up -d` failed (exit {:?})",
            status.code()
        )));
    }
    Ok(())
}

/// Bring up the tier backend after scaffold. Tier-specific logic:
///
/// - **Tier 0**: No server needed. Print DATABASE_URL hint if env var absent.
/// - **Tier 1**: TCP-probe port 8080. If clear, spawn `anseo serve` detached.
///   If already listening, print "already running" and skip.
/// - **Tier 2**: Resolve compose file and run `docker compose up -d`.
pub fn bring_up_tier(tier: u8, dir: &Path) -> Result<(), OpenGeoError> {
    bring_up_tier_with(tier, dir, &Host::from_process())
}

/// [`bring_up_tier`] with the facts it depends on passed in.
///
/// Tests call this instead of setting or removing `DATABASE_URL`: the
/// environment is shared by every test thread in the binary, and
/// `#[sqlx::test]` reads `DATABASE_URL` before a test body runs, so a test
/// that mutates it makes unrelated database tests fail at random.
fn bring_up_tier_with(tier: u8, dir: &Path, host: &Host) -> Result<(), OpenGeoError> {
    match tier {
        0 => {
            if host.database_url.is_none() {
                eprintln!(
                    "  Tip: set DATABASE_URL=postgres://user:pass@localhost/dbname before \
                     running anseo commands."
                );
            }
        }
        1 => {
            let port = host.serve_port;
            if is_port_listening(port) {
                eprintln!("  anseo serve already running on port {port} — skipping launch.");
            } else {
                spawn_serve(dir)?;
                eprintln!("  anseo serve launched in the background.");
                eprintln!("  API:    http://127.0.0.1:{port}");
                eprintln!("  Health: http://127.0.0.1:{port}/healthz");
            }
        }
        2 => {
            let compose_path = resolve_compose_path(dir)?;
            run_compose_up(&host.docker, &compose_path, child_output_to_stderr())?;
            eprintln!("  Docker Compose stack starting.");
            eprintln!("  Run `docker compose ps` to watch service health.");
        }
        _ => {
            return Err(OpenGeoError::Config(format!(
                "unknown tier {tier}; expected 0, 1, or 2"
            )));
        }
    }
    Ok(())
}

// ─── Main command ─────────────────────────────────────────────────────────────

pub fn run(args: InitArgs) -> Result<(), OpenGeoError> {
    let json = args.json;
    match run_inner(args, &Host::from_process()) {
        Ok(doc) => {
            if json {
                println!("{doc}");
            }
            Ok(())
        }
        Err(failure) => {
            // The human message is printed on stderr by `main` from the error.
            if json {
                println!("{}", failure.json);
            }
            Err(failure.error)
        }
    }
}

/// `anseo init`, returning the JSON object `--json` prints: on success the
/// Tier 0 verdict or a `skipped` object, on failure the object carried by
/// [`Failure`].
///
/// Nothing in here, or in anything it calls, writes to stdout, with one
/// exception: the human verdict of the Tier 0 benchmark when `--json` is not
/// given ([`t0_benchmark::run_blocking`]).
fn run_inner(args: InitArgs, host: &Host) -> Result<serde_json::Value, Failure> {
    let dir = args
        .dir
        .clone()
        .unwrap_or_else(|| std::env::current_dir().expect("CWD must be readable"));

    if !dir.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| {
            OpenGeoError::Config(format!(
                "failed to create target directory `{}`: {e}",
                dir.display()
            ))
        })?;
    }

    // ── Dirty-init recovery ──────────────────────────────────────────────────
    // If anseo.yaml already exists and --force is NOT set, read the tier from
    // the existing config and skip re-scaffolding. This handles the case where
    // a prior `anseo init` crashed after scaffold but before bring-up completed.
    let existing_yaml = dir.join("anseo.yaml");
    let tier = if existing_yaml.exists() && !args.force {
        let contents = std::fs::read_to_string(&existing_yaml).map_err(|e| {
            OpenGeoError::Config(format!("failed to read existing anseo.yaml: {e}"))
        })?;
        let cfg = anseo_core::Config::from_yaml_str(&contents)
            .map_err(|e| OpenGeoError::Config(format!("existing anseo.yaml is invalid: {e}")))?;
        let t = cfg.tier;
        eprintln!(
            "Found existing anseo.yaml (Tier {} — {}). Resuming bring-up.",
            t,
            tier_description(t)
        );
        t
    } else {
        // ── Fresh init (or --force re-scaffold) ─────────────────────────────
        // Determine the deployment tier.
        // Non-interactive (--yes or non-TTY): always Tier 0 (solo CLI, CI-safe).
        // Interactive TTY: detect + confirm with user.
        let t = if args.yes || !host.stdin_is_terminal {
            0u8
        } else {
            let recommended = detect_recommended_tier();
            prompt_tier(
                recommended,
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )?
        };

        let files = scaffold_files(t);
        let preexisting: Vec<&str> = files
            .iter()
            .filter(|(name, _)| dir.join(name).exists())
            .map(|(name, _)| *name)
            .collect();

        if !preexisting.is_empty() && args.no_overwrite {
            return Err(OpenGeoError::Config(format!(
                "refusing to overwrite existing file(s): {}",
                preexisting.join(", ")
            ))
            .into());
        }

        // Decide per file whether to write.
        let mut planned_writes: Vec<(&str, &str)> = Vec::new();
        for (name, contents) in &files {
            let path = dir.join(name);
            if !path.exists() || args.force || args.yes {
                planned_writes.push((name, contents.as_ref()));
                continue;
            }
            // Interactive prompt path.
            let confirmed = confirm_overwrite(name, host.stdin_is_terminal)?;
            if confirmed {
                planned_writes.push((name, contents.as_ref()));
            } else {
                // FR-10: "on decline, exits non-zero without partial overwrite".
                return Err(OpenGeoError::Config(format!(
                    "init declined: existing `{name}` would have been overwritten"
                ))
                .into());
            }
        }

        // Write everything only after every prompt resolved — keeps the dir
        // consistent if the user aborts mid-flow.
        for (name, contents) in planned_writes {
            let path = dir.join(name);
            write_file(&path, contents)?;
        }

        eprintln!(
            "Scaffolded Anseo project (Tier {t} — {}) at {}.",
            tier_description(t),
            dir.display()
        );
        t
    };

    // ── Tier 0: is there anything real to measure? ───────────────────────────
    // `None` when this init runs no benchmark. Without a terminal nobody can
    // replace the scaffold's text, so refuse here: before the preflight writes
    // to the database and before any key is read.
    let config_path = dir.join("anseo.yaml");
    let interactive = questions_allowed(args.yes, host.stdin_is_terminal);
    let benchmark_config = if tier == 0 && !args.skip_benchmark {
        let config = anseo_core::Config::from_path(&config_path).map_err(OpenGeoError::from)?;
        if !interactive {
            t0_benchmark::refuse_placeholder_text(&config)?;
        }
        Some(config)
    } else {
        None
    };

    // ── Bring-up phase ───────────────────────────────────────────────────────
    bring_up_tier_with(tier, &dir, host)?;

    // ── Preflight: DB connectivity + sentinel identity check (Story 37.9) ───
    run_preflight(PreflightOpts {
        database_url: host.database_url.clone(),
        adopt_instance: args.adopt_instance,
        reinit: args.reinit,
    })?;

    // ── Handoff (T1/T2) or first benchmark (T0) ─────────────────────────────
    if tier >= 1 {
        let port = host.serve_port;
        // Health-wait must precede the register call (the API must be up).
        crate::handoff::wait_for_health(port, Duration::from_secs(args.timeout_secs))?;
        let code = crate::handoff::generate_first_run_code(port, tier);
        let setup_url = format!("http://127.0.0.1:{port}/setup?code={code}");
        if !args.no_open {
            crate::handoff::open_browser(&setup_url);
        }
        crate::handoff::print_handoff(&setup_url, &code);
        // Tier 1 and 2 reach their first result through the web onboarding.
        return Ok(t0_benchmark::skipped_json(
            tier,
            SkipReason::TierHasWebOnboarding,
        ));
    }

    // The DATABASE_URL hint for Tier 0 was printed by the bring-up above.
    eprintln!("✓ Tier 0 (solo CLI): no server to start.");

    let Some(config) = benchmark_config else {
        eprintln!(
            "Benchmark skipped (--skip-benchmark). Next: set your brand, prompts and a provider \
             in anseo.yaml; after that (a stored key belongs to the brand name) store the \
             provider's key with `anseo login <provider>`; then run `anseo prompt run`. Or run `anseo init` again without --skip-benchmark to do the \
             first benchmark here."
        );
        return Ok(t0_benchmark::skipped_json(0, SkipReason::SkipBenchmark));
    };

    t0_benchmark::run_blocking(
        &config,
        BenchmarkOptions {
            json: args.json,
            interactive,
            database_url: host.database_url.as_deref(),
            config_path: &config_path,
        },
    )
}

/// Whether Tier 0 may ask for the brand name, a first question, a provider
/// key or a change to `anseo.yaml`: only when a person is at the terminal and did not pass
/// `--yes`. Otherwise nothing is asked, and placeholder text or a missing key
/// is an error.
fn questions_allowed(yes: bool, stdin_is_terminal: bool) -> bool {
    stdin_is_terminal && !yes
}

fn write_file(path: &Path, contents: &str) -> Result<(), OpenGeoError> {
    std::fs::write(path, contents)
        .map_err(|e| OpenGeoError::Config(format!("failed to write `{}`: {e}", path.display())))?;
    Ok(())
}

/// Prompt the user. Returns `Ok(true)` on confirm, `Ok(false)` on decline.
/// In a non-TTY environment we never prompt — overwriting an existing file
/// in a script context requires `--force` to be explicit.
///
/// `dialoguer` draws its prompt on stderr, so stdout stays clean here too.
fn confirm_overwrite(name: &str, stdin_is_terminal: bool) -> Result<bool, OpenGeoError> {
    if !stdin_is_terminal {
        return Err(OpenGeoError::Config(format!(
            "`{name}` already exists; refusing to overwrite without --force in non-interactive mode"
        )));
    }
    let prompt = format!("`{name}` already exists. Overwrite?");
    dialoguer::Confirm::new()
        .with_prompt(prompt)
        .default(false)
        .interact()
        .map_err(|e| OpenGeoError::Config(format!("interactive prompt failed: {e}")))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    /// A host with no database, no terminal, the real Docker name and the
    /// real port: what the Tier 0 tests need.
    fn host(database_url: Option<&str>) -> Host {
        Host {
            serve_port: SERVE_PORT,
            docker: OsString::from("docker"),
            database_url: database_url.map(str::to_string),
            stdin_is_terminal: false,
        }
    }

    // ── 37.6 unit tests (unchanged) ───────────────────────────────────────────

    #[test]
    fn tier_description_covers_all_valid_values() {
        assert_eq!(tier_description(0), "solo CLI (no server)");
        assert_eq!(tier_description(1), "single binary (anseo serve)");
        assert_eq!(tier_description(2), "Docker Compose");
    }

    #[test]
    fn detect_recommended_tier_returns_1_or_2() {
        let tier = detect_recommended_tier();
        assert!(tier == 1 || tier == 2, "tier must be 1 or 2, got {tier}");
    }

    #[test]
    fn scaffold_files_tier_0_has_no_tier_line() {
        let files = scaffold_files(0);
        let (_, yaml) = files.iter().find(|(n, _)| *n == "anseo.yaml").unwrap();
        assert!(!yaml.contains("tier:"), "tier=0 must not appear in YAML");
    }

    #[test]
    fn scaffold_files_tier_1_has_tier_line() {
        let files = scaffold_files(1);
        let (_, yaml) = files.iter().find(|(n, _)| *n == "anseo.yaml").unwrap();
        assert!(yaml.contains("tier: 1"), "tier: 1 must appear in YAML");
    }

    #[test]
    fn scaffold_files_tier_2_has_tier_line() {
        let files = scaffold_files(2);
        let (_, yaml) = files.iter().find(|(n, _)| *n == "anseo.yaml").unwrap();
        assert!(yaml.contains("tier: 2"), "tier: 2 must appear in YAML");
    }

    // ── 37.8 unit tests ───────────────────────────────────────────────────────

    #[test]
    fn is_port_listening_returns_false_for_closed_port() {
        // Ephemeral ports are a machine-wide shared resource: under parallel
        // test execution, a port we just freed can occasionally be re-claimed
        // by another concurrently-running test (e.g. handoff::tests also
        // binds 127.0.0.1:0) before this check runs. Retry against a fresh
        // port a few times before treating it as a real failure.
        for attempt in 0..5 {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            if !is_port_listening(port) {
                return;
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        panic!("dropped port must not report as listening (persisted across retries)");
    }

    #[test]
    fn is_port_listening_returns_true_while_listening() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Listener still alive.
        assert!(
            is_port_listening(port),
            "bound port must report as listening"
        );
    }

    #[test]
    fn resolve_compose_path_prefers_infra_docker() {
        let dir = tempfile::TempDir::new().unwrap();
        let infra = dir.path().join("infra/docker");
        std::fs::create_dir_all(&infra).unwrap();
        let expected = infra.join("compose.yml");
        std::fs::write(&expected, "# compose").unwrap();
        // Also put a compose.yml in the root — infra/ must win.
        std::fs::write(dir.path().join("compose.yml"), "# standalone").unwrap();

        let resolved = resolve_compose_path(dir.path()).unwrap();
        assert_eq!(resolved, expected);
    }

    #[test]
    fn resolve_compose_path_falls_back_to_project_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        let standalone = dir.path().join("compose.yml");
        std::fs::write(&standalone, "# standalone").unwrap();
        // No infra/docker/compose.yml.
        let resolved = resolve_compose_path(dir.path()).unwrap();
        assert_eq!(resolved, standalone);
    }

    #[test]
    fn tier_0_bring_up_prints_hint_when_no_database_url() {
        let dir = tempfile::TempDir::new().unwrap();
        // The "no DATABASE_URL" case is passed in rather than produced by
        // removing the variable: see `bring_up_tier_with`.
        // Should not error; DATABASE_URL hint is printed to stderr (not testable
        // directly here, but the function must return Ok).
        bring_up_tier_with(0, dir.path(), &host(None)).unwrap();
    }

    #[test]
    fn tier_0_bring_up_no_error_when_database_url_set() {
        let dir = tempfile::TempDir::new().unwrap();
        bring_up_tier_with(0, dir.path(), &host(Some("postgres://unused"))).unwrap();
    }

    /// The public entry point reads the real environment (whatever it holds)
    /// and must agree with the injected form for Tier 0: always `Ok`.
    #[test]
    fn tier_0_bring_up_reads_environment_without_mutating_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let before = std::env::var("DATABASE_URL").ok();
        bring_up_tier(0, dir.path()).unwrap();
        assert_eq!(std::env::var("DATABASE_URL").ok(), before);
    }

    // ── 37.13 unit tests ──────────────────────────────────────────────────────

    #[test]
    fn questions_need_a_terminal_and_no_yes_flag() {
        assert!(questions_allowed(false, true));
        assert!(!questions_allowed(true, true), "--yes never prompts");
        assert!(!questions_allowed(false, false), "no terminal, no prompt");
        assert!(!questions_allowed(true, false));
    }

    #[test]
    fn tier_1_bring_up_skips_spawn_when_port_already_listening() {
        // A listener on an ephemeral port stands in for a running
        // `anseo serve`: the bring-up sees the port taken and returns Ok
        // without spawning anything (a spawn of `anseo` would fail here, or
        // start a second server).
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(is_port_listening(port));
        let dir = tempfile::TempDir::new().unwrap();
        let host = Host {
            serve_port: port,
            ..host(None)
        };
        bring_up_tier_with(1, dir.path(), &host).unwrap();
        drop(listener);
    }

    // ── 37.13: nothing but the result on stdout (audit round 1, D2) ──────────

    /// The tier question, the list of tiers and the complaint about a bad
    /// answer all go to the writer the caller passes (stderr in production),
    /// and the answer is read from the given input.
    #[test]
    fn tier_prompt_writes_only_to_the_given_writer() {
        let mut input = std::io::Cursor::new("seven\n0\n");
        let mut shown = Vec::new();
        let tier = prompt_tier(2, &mut input, &mut shown).unwrap();
        assert_eq!(tier, 0);

        let shown = String::from_utf8(shown).unwrap();
        assert_eq!(
            shown.matches("Detected: Tier 2 — Docker Compose.").count(),
            2
        );
        assert!(
            shown.contains("0 = solo CLI (no server): the first benchmark runs right here"),
            "{shown}"
        );
        assert!(
            shown.contains("Press Enter to confirm, or type 0 / 1 / 2 to change: "),
            "{shown}"
        );
        assert!(
            shown.contains("Please type 0, 1, or 2 (or press Enter to accept Tier 2)."),
            "{shown}"
        );
    }

    #[test]
    fn tier_prompt_accepts_enter_each_digit_and_a_closed_input() {
        let ask = |answer: &str, recommended: u8| {
            prompt_tier(
                recommended,
                &mut std::io::Cursor::new(answer.to_string()),
                &mut Vec::new(),
            )
            .unwrap()
        };
        assert_eq!(ask("\n", 2), 2, "Enter accepts the recommendation");
        assert_eq!(ask("", 1), 1, "closed input accepts the recommendation");
        assert_eq!(ask(" 1 \n", 2), 1);
        assert_eq!(ask("2\n", 1), 2);
        assert_eq!(ask("0\n", 2), 0);
    }

    /// `docker compose up -d` must not inherit our stdout. `/bin/echo` stands
    /// in for Docker: it writes its arguments to its stdout, which lands in
    /// the file the caller chose, and shows the command line that was built.
    #[cfg(unix)]
    #[test]
    fn compose_child_stdout_goes_where_the_caller_sends_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let sink_path = dir.path().join("child-stdout");
        let sink = std::fs::File::create(&sink_path).unwrap();
        let compose = dir.path().join("compose.yml");

        run_compose_up(OsStr::new("/bin/echo"), &compose, Stdio::from(sink)).unwrap();

        assert_eq!(
            std::fs::read_to_string(&sink_path).unwrap(),
            format!("compose -f {} up -d\n", compose.display())
        );
    }

    #[cfg(unix)]
    #[test]
    fn compose_failure_is_a_config_error() {
        let error = run_compose_up(
            OsStr::new("/usr/bin/false"),
            Path::new("compose.yml"),
            Stdio::null(),
        )
        .unwrap_err();
        assert_eq!(error.exit_code().as_i32(), 64);
        assert!(
            error
                .to_string()
                .contains("`docker compose up -d` failed (exit Some(1))"),
            "{error}"
        );
    }

    /// A loopback server that answers every request with `200 ok`: healthy
    /// for the health wait, and not a first-run code for the register call,
    /// which then falls back.
    fn healthy_backend() -> u16 {
        use std::io::{Read as _, Write as _};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        port
    }

    fn init_args(dir: &Path) -> InitArgs {
        InitArgs {
            dir: Some(dir.to_path_buf()),
            force: false,
            no_overwrite: false,
            yes: false,
            adopt_instance: false,
            reinit: false,
            no_open: true,
            timeout_secs: 5,
            json: true,
            skip_benchmark: false,
        }
    }

    /// An existing project of the given tier, so init resumes its bring-up.
    fn tier_project(tier: u8) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("anseo.yaml"), anseo_yaml(tier)).unwrap();
        dir
    }

    /// Tier 2 with `--json`, without Docker: the whole path (compose up,
    /// health wait, first-run code, handoff) ends in the one `skipped`
    /// object `run` prints. `/bin/echo` stands in for Docker and does write
    /// to its stdout; `compose_child_stdout_goes_where_the_caller_sends_it`
    /// and the process test `json_on_tier_2_keeps_the_compose_output_off_stdout`
    /// show where that goes.
    #[cfg(unix)]
    #[test]
    fn tier_2_json_ends_in_one_skipped_object() {
        let dir = tier_project(2);
        std::fs::write(dir.path().join("compose.yml"), "services: {}\n").unwrap();
        let host = Host {
            serve_port: healthy_backend(),
            docker: OsString::from("/bin/echo"),
            database_url: None,
            stdin_is_terminal: false,
        };

        let doc = run_inner(init_args(dir.path()), &host).unwrap();
        assert_eq!(
            doc,
            serde_json::json!({
                "status": "skipped",
                "tier": 2,
                "reason": "tier_has_web_onboarding",
                "next_steps": [
                    "finish the setup in the web onboarding (URL and code are on stderr)",
                ],
            })
        );
    }

    /// Tier 1 with `--json`: a backend is already answering, so nothing is
    /// spawned, and the result is the same single `skipped` object.
    #[test]
    fn tier_1_json_ends_in_one_skipped_object() {
        let dir = tier_project(1);
        let host = Host {
            serve_port: healthy_backend(),
            docker: OsString::from("docker-must-not-be-run"),
            database_url: None,
            stdin_is_terminal: false,
        };

        let doc = run_inner(init_args(dir.path()), &host).unwrap();
        assert_eq!(doc["status"], "skipped");
        assert_eq!(doc["tier"], 1);
        assert_eq!(doc["reason"], "tier_has_web_onboarding");
    }

    /// Tier 2 with `--json` when Docker fails: one `error` object.
    #[cfg(unix)]
    #[test]
    fn tier_2_json_compose_failure_is_one_error_object() {
        let dir = tier_project(2);
        std::fs::write(dir.path().join("compose.yml"), "services: {}\n").unwrap();
        let host = Host {
            serve_port: 1,
            docker: OsString::from("/usr/bin/false"),
            database_url: None,
            stdin_is_terminal: false,
        };

        let failure = run_inner(init_args(dir.path()), &host).unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 64);
        assert_eq!(failure.json["status"], "error");
        assert_eq!(failure.json["error"]["kind"], "config");
        assert_eq!(failure.json["error"]["exit_code"], 64);
    }
}
