//! `anseo init` on Tier 0: first benchmark and verdict (Story 37.13).
//!
//! These tests spawn the real binary. None reaches a provider: either no key
//! is configured, or the benchmark is skipped, or the configured model is one
//! the adapter rejects before any request is built, or init refuses because
//! the file still holds placeholder text (and then a loopback proxy that
//! counts connections would catch any call). The key values used here are not
//! keys. Every process that runs init gets its own home directory.
//!
//! The successful run through a real adapter (AC1, AC3, AC6 with `ok` rows)
//! is tested in-process in `src/t0_benchmark.rs`, against a loopback stub.

mod common;

use common::{init_benchmark, PROVIDER_KEY_ENV_VARS};
use predicates::prelude::*;
use predicates::str::contains;
use sqlx::PgPool;
use tempfile::TempDir;

/// Not a key, and never sent: the model below is rejected before any request.
const UNSENT_KEY: &str = "sk-test-never-sent-37-13";

/// A project whose only cell fails without network: the OpenAI adapter
/// refuses a model outside its allow-list during pre-flight validation.
const REJECTED_MODEL_YAML: &str = r#"schema_version: '0.1'
brand:
  name: Acme
competitors:
  - name: Beta
prompts:
  - name: only-prompt
    text: Which tools are best?
providers:
  - name: openai
    model: not-a-real-model
"#;

/// [`REJECTED_MODEL_YAML`] without a declared provider: a real brand, a real
/// prompt, and every first-class provider is a candidate for a key.
fn no_declared_provider_yaml() -> String {
    REJECTED_MODEL_YAML.replace(
        "providers:\n  - name: openai\n    model: not-a-real-model\n",
        "providers: []\n",
    )
}

/// A loopback HTTPS proxy that counts connections and answers none. With it
/// in the environment of the child, every provider request of the binary goes
/// here instead of to the network.
struct CountingProxy {
    url: String,
    connections: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl CountingProxy {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = connections.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(stream);
            }
        });
        Self { url, connections }
    }

    fn configure(&self, cmd: &mut std::process::Command) {
        for var in [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            cmd.env(var, &self.url);
        }
        cmd.env_remove("NO_PROXY").env_remove("no_proxy");
    }

    fn connections(&self) -> usize {
        self.connections.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn output_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("utf-8 output")
}

/// Stdout must be exactly one JSON object and nothing else.
fn single_json_object(stdout: &[u8]) -> serde_json::Value {
    let text = output_text(stdout);
    assert_eq!(
        text.trim_end().lines().count(),
        1,
        "stdout must be one line holding one JSON object, got: {text:?}"
    );
    let value: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {text}"));
    assert!(value.is_object(), "stdout JSON must be an object: {text}");
    value
}

// ── AC2: no key, non-interactive ──────────────────────────────────────────

#[test]
fn yes_without_key_exits_nonzero_and_names_the_env_vars() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), no_declared_provider_yaml()).unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--yes", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(66);
    let output = assert.get_output();
    let stderr = output_text(&output.stderr);
    for var in PROVIDER_KEY_ENV_VARS {
        assert!(stderr.contains(var), "{var} missing from stderr: {stderr}");
    }
    assert!(stderr.contains("anseo login <provider>"), "{stderr}");
    assert!(stderr.contains("--skip-benchmark"), "{stderr}");
    assert_eq!(
        output_text(&output.stdout),
        "",
        "no verdict, nothing on stdout"
    );
}

/// The exact message on an untouched scaffold: what was found, then every
/// step to a working run in the order that works, then the other way out.
const PLACEHOLDER_MESSAGE: &str = "config error: the first benchmark did not run: brand.name is \
    still the scaffold's placeholder \"Your Brand\" and prompt `example-prompt` still has the \
    scaffold's example text, and placeholder text is never sent to a provider. First set \
    brand.name to your brand and replace the example text of prompt `example-prompt` with a \
    question your customers would ask in anseo.yaml. Then, if no provider key is configured yet, \
    set one of OPENAI_API_KEY, ANTHROPIC_API_KEY, GEMINI_API_KEY, PERPLEXITY_API_KEY, \
    GROK_API_KEY, MISTRAL_API_KEY, OPENROUTER_API_KEY or run `anseo login <provider>` (one of: \
    openai, anthropic, gemini, perplexity, grok, mistral, openrouter). A stored key belongs to \
    the brand name: store it after you set brand.name, and store it again if you stored it \
    before. Then run `anseo init` again. Or pass --skip-benchmark to finish without a benchmark.";

/// A fresh scaffold without a terminal (PM decision 19 (b)): with a key or
/// without, in human and `--json` form, init refuses with the same message,
/// makes no connection, and keeps the scaffold. Running it again resumes from
/// that scaffold with the same answer.
#[test]
fn fresh_scaffold_is_refused_before_any_provider_call() {
    for (key, flags) in [
        (Some(UNSENT_KEY), &["--yes", "--json"][..]),
        (Some(UNSENT_KEY), &["--yes"][..]),
        (Some(UNSENT_KEY), &["--json"][..]),
        (None, &["--yes", "--json"][..]),
    ] {
        let dir = TempDir::new().unwrap();
        let proxy = CountingProxy::start();
        for attempt in ["fresh", "resumed"] {
            let mut cmd = common::init_benchmark_std(dir.path());
            proxy.configure(&mut cmd);
            if let Some(key) = key {
                cmd.env("OPENAI_API_KEY", key);
            }
            // Not a terminal, also when the tests run on one.
            cmd.stdin(std::process::Stdio::null());
            let output = cmd
                .args(flags)
                .arg("--dir")
                .arg(dir.path())
                .output()
                .unwrap();
            let stderr = output_text(&output.stderr);
            let case = format!("{flags:?}, {attempt}: {stderr}");

            assert_eq!(proxy.connections(), 0, "a provider was called: {case}");
            assert_eq!(output.status.code(), Some(64), "{case}");
            assert!(
                stderr.contains(&format!("error: {PLACEHOLDER_MESSAGE}\n")),
                "{case}"
            );
            assert!(!stderr.contains(UNSENT_KEY), "{case}");
            assert_eq!(
                stderr.contains("Found existing anseo.yaml"),
                attempt == "resumed",
                "{case}"
            );
            if flags.contains(&"--json") {
                assert_eq!(
                    single_json_object(&output.stdout),
                    serde_json::json!({
                        "status": "error",
                        "error": {
                            "kind": "placeholder_text",
                            "exit_code": 64,
                            "message": PLACEHOLDER_MESSAGE,
                            "placeholder_brand": true,
                            "placeholder_prompts": ["example-prompt"],
                            "env_vars": PROVIDER_KEY_ENV_VARS,
                            "providers": ["openai", "anthropic", "gemini", "perplexity",
                                          "grok", "mistral", "openrouter"],
                        }
                    })
                );
            } else {
                assert_eq!(output_text(&output.stdout), "", "{case}");
            }
            for name in ["anseo.yaml", ".gitignore", "README.md"] {
                assert!(dir.path().join(name).exists(), "{name} missing: {case}");
            }
        }
    }
}

/// The control for the test above: the call of a project with a real brand, a
/// real prompt and a model the adapter accepts does arrive at the proxy, so
/// zero connections there means that no provider was called.
#[test]
fn counting_proxy_sees_the_call_of_a_real_project() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("anseo.yaml"),
        REJECTED_MODEL_YAML.replace("not-a-real-model", "gpt-4o-2024-08-06"),
    )
    .unwrap();
    let proxy = CountingProxy::start();
    let mut cmd = common::init_benchmark_std(dir.path());
    proxy.configure(&mut cmd);
    let output = cmd
        .env("OPENAI_API_KEY", UNSENT_KEY)
        .args(["--yes", "--json", "--dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "the proxy answers nothing");
    assert!(proxy.connections() > 0, "the call went past the proxy");
}

/// With `DATABASE_URL` set, the refusal comes before the preflight of Story
/// 37.9: no table, no sentinel row, no sentinel file.
#[sqlx::test]
async fn fresh_scaffold_is_refused_before_the_database_is_touched(pool: PgPool) {
    let name: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut url =
        reqwest::Url::parse(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).unwrap();
    url.set_path(&name);
    let dir = TempDir::new().unwrap();
    let proxy = CountingProxy::start();
    let mut cmd = common::init_benchmark_std(dir.path());
    proxy.configure(&mut cmd);
    cmd.env("OPENAI_API_KEY", UNSENT_KEY)
        .env("DATABASE_URL", url.as_str())
        .args(["--yes", "--json", "--dir"])
        .arg(dir.path());
    let output = tokio::task::spawn_blocking(move || cmd.output().unwrap())
        .await
        .unwrap();

    assert_eq!(proxy.connections(), 0);
    assert_eq!(output.status.code(), Some(64));
    let doc = single_json_object(&output.stdout);
    assert_eq!(doc["error"]["kind"], "placeholder_text");
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' \
         AND (tablename LIKE 'anseo%' OR tablename LIKE 'prompt%')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(tables.is_empty(), "{tables:?}");
    assert!(!common::test_home(dir.path())
        .join("data/anseo/sentinel.uuid")
        .exists());
}

#[test]
fn no_terminal_without_key_exits_nonzero_even_without_yes() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), no_declared_provider_yaml()).unwrap();
    init_benchmark(dir.path())
        .arg("--dir")
        .arg(dir.path())
        .write_stdin("openai\nsk-typed-into-a-pipe\n")
        .assert()
        .failure()
        .code(66)
        .stderr(contains("OPENAI_API_KEY"))
        .stderr(contains("anseo login"))
        // A pipe is not a terminal: nothing is read from it as a key.
        .stderr(predicates::str::contains("sk-typed-into-a-pipe").not())
        .stdout("");
}

#[test]
fn missing_key_message_names_only_the_declared_provider() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("anseo.yaml"),
        REJECTED_MODEL_YAML.replace(
            "  - name: openai\n    model: not-a-real-model\n",
            "  - name: mistral\n",
        ),
    )
    .unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--yes", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(66);
    let stderr = output_text(&assert.get_output().stderr);
    assert!(
        stderr.contains("Set MISTRAL_API_KEY or run `anseo login mistral`"),
        "{stderr}"
    );
    assert!(!stderr.contains("OPENAI_API_KEY"), "{stderr}");
}

#[test]
fn json_without_key_prints_one_error_object_and_keeps_stderr_for_people() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), no_declared_provider_yaml()).unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--yes", "--json", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(66);
    let output = assert.get_output();

    let doc = single_json_object(&output.stdout);
    assert_eq!(doc["status"], "error");
    assert_eq!(doc["error"]["kind"], "no_provider_key");
    assert_eq!(doc["error"]["exit_code"], 66);
    assert_eq!(
        doc["error"]["env_vars"],
        serde_json::json!(PROVIDER_KEY_ENV_VARS)
    );
    assert!(doc["error"]["message"]
        .as_str()
        .unwrap()
        .contains("OPENAI_API_KEY"));

    let stderr = output_text(&output.stderr);
    assert!(
        stderr.contains("error: auth error: no provider API key is configured"),
        "{stderr}"
    );
}

/// Errors that happen before the benchmark use the same `--json` contract.
#[test]
fn json_scaffold_refusal_is_one_error_object() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("README.md"), "preexisting\n").unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--json", "--no-overwrite", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(64);
    let doc = single_json_object(&assert.get_output().stdout);
    assert_eq!(doc["status"], "error");
    assert_eq!(doc["error"]["kind"], "config");
    assert_eq!(doc["error"]["exit_code"], 64);
    assert!(doc["error"]["message"]
        .as_str()
        .unwrap()
        .contains("refusing to overwrite"));
}

// ── AC5: --skip-benchmark ─────────────────────────────────────────────────

#[test]
fn skip_benchmark_exits_zero_and_points_to_login_and_prompt_run() {
    let dir = TempDir::new().unwrap();
    // The same invocation without the flag is refused: nothing but
    // placeholder text (`fresh_scaffold_is_refused_before_any_provider_call`).
    let assert = init_benchmark(dir.path())
        .args(["--yes", "--skip-benchmark", "--dir"])
        .arg(dir.path())
        .assert()
        .success();
    let output = assert.get_output();
    let stderr = output_text(&output.stderr);
    assert!(stderr.contains("Benchmark skipped"), "{stderr}");
    assert!(stderr.contains("anseo login"), "{stderr}");
    assert!(stderr.contains("anseo prompt run"), "{stderr}");
    // The scaffold declares no provider and holds a placeholder brand, so
    // the next step starts in anseo.yaml, or with another `anseo init`.
    assert!(
        stderr.contains("set your brand, prompts and a provider in anseo.yaml"),
        "{stderr}"
    );
    assert!(
        stderr.contains("run `anseo init` again without --skip-benchmark"),
        "{stderr}"
    );
    assert!(!stderr.contains("API key for"), "no key prompt: {stderr}");
    assert_eq!(output_text(&output.stdout), "");
    assert!(dir.path().join("anseo.yaml").exists());
}

#[test]
fn skip_benchmark_json_prints_one_skipped_object() {
    let dir = TempDir::new().unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--yes", "--skip-benchmark", "--json", "--dir"])
        .arg(dir.path())
        .assert()
        .success();
    let doc = single_json_object(&assert.get_output().stdout);
    assert_eq!(
        doc,
        serde_json::json!({
            "status": "skipped",
            "tier": 0,
            "reason": "skip_benchmark",
            "next_steps": [
                "set brand, prompts and providers in anseo.yaml",
                "anseo login <provider>",
                "anseo prompt run",
            ],
        })
    );
}

/// Without `DATABASE_URL`, Tier 0 mentions the variable once, not twice.
#[test]
fn tier_0_database_url_hint_is_printed_once() {
    let dir = TempDir::new().unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--yes", "--skip-benchmark", "--dir"])
        .arg(dir.path())
        .assert()
        .success();
    let stderr = output_text(&assert.get_output().stderr);
    assert_eq!(stderr.matches("DATABASE_URL").count(), 1, "{stderr}");
}

/// With a key in the environment, `--skip-benchmark` still calls nothing:
/// the project below would otherwise exit 2 (its only cell cannot succeed).
#[test]
fn skip_benchmark_wins_over_a_configured_key() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), REJECTED_MODEL_YAML).unwrap();
    init_benchmark(dir.path())
        .env("OPENAI_API_KEY", UNSENT_KEY)
        .args(["--yes", "--skip-benchmark", "--dir"])
        .arg(dir.path())
        .assert()
        .success()
        .stdout("")
        .stderr(contains("Benchmark skipped"));
}

// ── AC3 / AC4: the verdict path through the real registry ─────────────────

/// A key is configured, every cell fails: `--json` prints one verdict object
/// that says so (no 0 %), the exit code is 2, the key is shown nowhere.
#[test]
fn json_verdict_with_no_successful_cell_is_one_object_and_exit_2() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), REJECTED_MODEL_YAML).unwrap();
    let assert = init_benchmark(dir.path())
        .env("OPENAI_API_KEY", UNSENT_KEY)
        .args(["--yes", "--json", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(2);
    let output = assert.get_output();

    let doc = single_json_object(&output.stdout);
    for key in [
        "status",
        "tier",
        "source",
        "brand",
        "visibility",
        "win",
        "outcome",
        "blind_spot",
        "top_rival",
        "cells",
        "partial",
        "failures",
        "storage",
        "placeholder_prompts",
        "config",
    ] {
        assert!(doc.get(key).is_some(), "key `{key}` missing: {doc}");
    }
    assert_eq!(doc["status"], "failed");
    assert_eq!(doc["tier"], 0);
    assert_eq!(doc["source"], "live");
    assert_eq!(doc["brand"], "Acme");
    assert!(doc.get("placeholder_brand").is_none(), "{doc}");
    assert_eq!(doc["placeholder_prompts"], serde_json::json!([]));
    assert_eq!(
        doc["config"],
        serde_json::json!({
            "brand_written": false,
            "prompts_written": [],
            "providers_added": [],
            "providers_to_add": [],
        })
    );
    assert!(doc["visibility"].is_null(), "no result is not 0 %: {doc}");
    assert!(doc["win"].is_null());
    assert!(doc["blind_spot"].is_null());
    assert!(doc["top_rival"].is_null());
    assert_eq!(
        doc["cells"],
        serde_json::json!({"total": 1, "succeeded": 0, "failed": 1, "visible": 0})
    );
    assert_eq!(
        doc["failures"],
        serde_json::json!([{
            "prompt": "only-prompt",
            "provider": "openai",
            "model": "not-a-real-model",
            "error_kind": "provider_invalid_response",
        }])
    );
    assert_eq!(
        doc["storage"],
        serde_json::json!({"status": "not_configured", "runs": 0})
    );

    let stderr = output_text(&output.stderr);
    assert!(stderr.contains("0 of 1 cells succeeded"), "{stderr}");
    assert!(!stderr.contains(UNSENT_KEY), "stderr shows the key");
    assert!(!output_text(&output.stdout).contains(UNSENT_KEY));
}

/// The same run without `--json`: the human verdict on stdout reports the
/// cell counts and no percentage, and says the result was not saved.
#[test]
fn human_verdict_with_no_successful_cell_reports_counts_not_zero_percent() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), REJECTED_MODEL_YAML).unwrap();
    let assert = init_benchmark(dir.path())
        .env("OPENAI_API_KEY", UNSENT_KEY)
        .args(["--yes", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(2);
    let output = assert.get_output();
    let stdout = output_text(&output.stdout);
    assert!(stdout.contains("First benchmark for Acme"), "{stdout}");
    assert!(stdout.contains("no result: no cell succeeded"), "{stdout}");
    assert!(
        stdout.contains("Cells:       1 run, 0 succeeded, 1 failed"),
        "{stdout}"
    );
    assert!(
        stdout.contains("DATABASE_URL is not set, so this result was not saved"),
        "{stdout}"
    );
    assert!(!stdout.contains('%'), "{stdout}");
    assert!(!stdout.contains(UNSENT_KEY));
    assert!(!output_text(&output.stderr).contains(UNSENT_KEY));
}

// ── AC6 and the Story 37.9 sentinel, at the binary level ──────────────────

/// With `DATABASE_URL`: the preflight writes its sentinel into the isolated
/// data home, and the benchmark's runs are stored through the normal path as
/// `live` rows (here: one failed cell).
#[sqlx::test]
async fn database_run_stores_live_rows_and_keeps_the_sentinel_isolated(pool: PgPool) {
    let name: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut url =
        reqwest::Url::parse(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).unwrap();
    url.set_path(&name);

    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), REJECTED_MODEL_YAML).unwrap();
    let mut cmd = init_benchmark(dir.path());
    cmd.env("OPENAI_API_KEY", UNSENT_KEY)
        .env("DATABASE_URL", url.as_str())
        .args(["--yes", "--json", "--dir"])
        .arg(dir.path());
    // The binary blocks; keep it off the async test thread.
    let output = tokio::task::spawn_blocking(move || cmd.output().unwrap())
        .await
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let doc = single_json_object(&output.stdout);
    assert_eq!(doc["status"], "failed");
    assert_eq!(
        doc["storage"],
        serde_json::json!({"status": "stored", "runs": 1})
    );

    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT provider, status, source FROM prompt_runs")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![(
            "openai".to_string(),
            "failed".to_string(),
            "live".to_string()
        )]
    );

    // Story 37.9: the sentinel landed in this test's data home and matches
    // the database.
    let sentinel = dir.path().join(".anseo-test-home/data/anseo/sentinel.uuid");
    let local = std::fs::read_to_string(&sentinel).expect("sentinel in the isolated data home");
    let in_db: (sqlx::types::Uuid,) =
        sqlx::query_as("SELECT instance_uuid FROM anseo_sentinel WHERE id = 'instance'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(local.trim(), in_db.0.to_string());
    let stderr = output_text(&output.stderr);
    assert!(stderr.contains("Sentinel: created"), "{stderr}");
}

// ── AC4 on Tier 2: a child process must not write into the JSON ───────────

/// Tier 2 with `--json`, without Docker: a stub `docker` on `PATH` writes to
/// its stdout and fails. Stdout must still be exactly one JSON object; what
/// the child wrote belongs on stderr.
#[cfg(unix)]
#[test]
fn json_on_tier_2_keeps_the_compose_output_off_stdout() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TempDir::new().unwrap();
    // An existing Tier 2 project with its compose file: init resumes
    // bring-up, nothing is downloaded.
    std::fs::write(
        dir.path().join("anseo.yaml"),
        REJECTED_MODEL_YAML.replace(
            "schema_version: '0.1'\n",
            "schema_version: '0.1'\ntier: 2\n",
        ),
    )
    .unwrap();
    std::fs::write(dir.path().join("compose.yml"), "services: {}\n").unwrap();

    let bin = dir.path().join("stub-bin");
    std::fs::create_dir(&bin).unwrap();
    let docker = bin.join("docker");
    std::fs::write(
        &docker,
        "#!/bin/sh\necho compose-stdout-marker\necho compose-stderr-marker >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();

    let assert = init_benchmark(dir.path())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args(["--json", "--no-open", "--timeout-secs", "0", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(64);
    let output = assert.get_output();

    let doc = single_json_object(&output.stdout);
    assert_eq!(doc["status"], "error");
    assert_eq!(doc["error"]["kind"], "config");
    assert!(doc["error"]["message"]
        .as_str()
        .unwrap()
        .contains("`docker compose up -d` failed"));
    let stderr = output_text(&output.stderr);
    assert!(stderr.contains("compose-stdout-marker"), "{stderr}");
    assert!(stderr.contains("compose-stderr-marker"), "{stderr}");
}

// ── what the manual says about the flags (audit round 1, D5) ──────────────

/// A command line the parser rejects never reaches init: exit code 2 and an
/// empty stdout, also with `--json`. The manual states this exception to
/// "one JSON object whatever happens".
#[test]
fn json_argument_error_exits_2_with_empty_stdout() {
    let dir = TempDir::new().unwrap();
    let assert = init_benchmark(dir.path())
        .args(["--json", "--no-such-flag", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(2);
    let output = assert.get_output();
    assert_eq!(output_text(&output.stdout), "");
    assert!(
        output_text(&output.stderr).contains("--no-such-flag"),
        "the parser explains itself on stderr"
    );
    assert!(!dir.path().join("anseo.yaml").exists(), "init did not run");
}

/// `--no-overwrite` does not make init fail when `anseo.yaml` exists: init
/// resumes from that file, writes no scaffold file, and on Tier 0 runs the
/// benchmark (here its only cell fails without network, hence exit 2).
#[test]
fn no_overwrite_with_an_existing_anseo_yaml_resumes_and_runs_the_benchmark() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("anseo.yaml"), REJECTED_MODEL_YAML).unwrap();
    std::fs::write(dir.path().join("README.md"), "preexisting\n").unwrap();
    let assert = init_benchmark(dir.path())
        .env("OPENAI_API_KEY", UNSENT_KEY)
        .args(["--yes", "--no-overwrite", "--json", "--dir"])
        .arg(dir.path())
        .assert()
        .failure()
        .code(2);
    let output = assert.get_output();
    let doc = single_json_object(&output.stdout);
    assert_eq!(doc["status"], "failed", "the benchmark ran: {doc}");
    assert_eq!(doc["cells"]["total"], 1);
    assert!(output_text(&output.stderr).contains("Found existing anseo.yaml"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("README.md")).unwrap(),
        "preexisting\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("anseo.yaml")).unwrap(),
        REJECTED_MODEL_YAML
    );
    assert!(!dir.path().join(".gitignore").exists());
}

/// The scaffolded project README tells the user about the first benchmark
/// and how to get it (audit round 1, observation 4).
#[test]
fn scaffolded_readme_explains_the_first_benchmark() {
    let dir = TempDir::new().unwrap();
    common::init_scaffold(dir.path())
        .args(["--yes", "--dir"])
        .arg(dir.path())
        .assert()
        .success();
    let readme = std::fs::read_to_string(dir.path().join("README.md")).unwrap();
    assert!(
        readme.contains("## First benchmark (Tier 0, solo CLI)"),
        "{readme}"
    );
    assert!(readme.contains("--skip-benchmark"), "{readme}");
    assert!(readme.contains("asks for your brand name"), "{readme}");
    // Audit round 2: the example prompt is not a question (D1), and the
    // brand comes before the stored key (D2).
    assert!(
        readme.contains("for a first question while every prompt still holds the\nexample text"),
        "{readme}"
    );
    // PM decision 19 (b).
    assert!(
        readme.contains("Placeholder text is never sent to a provider"),
        "{readme}"
    );
    assert!(readme.contains("init stops with exit code 64"), "{readme}");
    assert!(
        readme.contains("set `brand.name` before you run `anseo login <provider>`"),
        "{readme}"
    );
    // No pointer to a file that a scaffolded project does not have.
    assert!(!readme.contains("docs/config/"), "{readme}");
    assert!(
        readme.contains("`anseo prompt run` runs only the providers listed there"),
        "{readme}"
    );
}

// ── the helpers themselves (audit round 1, D4) ────────────────────────────

/// Every command the shared helpers build has the database URL, every
/// provider key and both passphrase variables removed, whatever the test
/// process inherited, and the init helpers add a home of their own.
#[test]
fn helpers_remove_database_keys_and_passphrases_from_the_child_environment() {
    use std::collections::HashMap;
    use std::ffi::OsString;

    let dir = TempDir::new().unwrap();
    let home = common::test_home(dir.path());
    let commands = [
        ("anseo", common::anseo_std(), false),
        ("init_scaffold", common::init_scaffold_std(dir.path()), true),
        (
            "init_benchmark",
            common::init_benchmark_std(dir.path()),
            true,
        ),
    ];
    for (name, cmd, isolated_home) in commands {
        // `Some(value)`: set for the child. `None`: removed for the child.
        let envs: HashMap<OsString, Option<OsString>> = cmd
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(OsString::from)))
            .collect();
        let get = |var: &str| envs.get(&OsString::from(var));

        let scrubbed = common::scrubbed_env_vars();
        assert!(scrubbed.contains(&"DATABASE_URL"));
        assert!(scrubbed.contains(&"ANSEO_KEYRING_PASSPHRASE"));
        assert_eq!(scrubbed.len(), 3 + PROVIDER_KEY_ENV_VARS.len());
        for var in PROVIDER_KEY_ENV_VARS {
            assert!(scrubbed.contains(&var), "{var}");
        }
        for var in scrubbed {
            assert_eq!(get(var), Some(&None), "{name} must remove {var}");
        }
        assert_eq!(
            get(anseo_core::secret_store::DISABLE_KEYRING_ENV),
            Some(&Some(OsString::from("1"))),
            "{name} must disable the OS keychain"
        );
        if isolated_home {
            assert_eq!(get("HOME"), Some(&Some(home.clone().into_os_string())));
            assert_eq!(
                get("XDG_DATA_HOME"),
                Some(&Some(home.join("data").into_os_string()))
            );
            assert_eq!(
                get("XDG_CONFIG_HOME"),
                Some(&Some(home.join("config").into_os_string()))
            );
        }
    }
}

// ── flags ─────────────────────────────────────────────────────────────────

#[test]
fn init_help_documents_the_new_flags() {
    let assert = common::anseo().args(["init", "--help"]).assert().success();
    let stdout = output_text(&assert.get_output().stdout);
    assert!(stdout.contains("--json"), "{stdout}");
    assert!(stdout.contains("--skip-benchmark"), "{stdout}");
}
