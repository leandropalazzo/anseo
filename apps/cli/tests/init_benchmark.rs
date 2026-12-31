//! `anseo init` on Tier 0: first benchmark and verdict (Story 37.13).
//!
//! These tests spawn the real binary. None reaches a provider: either no key
//! is configured, or the benchmark is skipped, or the configured model is one
//! the adapter rejects before any request is built. The key values used here
//! are not keys. Every process gets its own home directory.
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

    // The scaffold is kept, so setting the key and running again resumes.
    assert!(dir.path().join("anseo.yaml").exists());
}

#[test]
fn no_terminal_without_key_exits_nonzero_even_without_yes() {
    let dir = TempDir::new().unwrap();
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
    // The same invocation without the flag fails for want of a key
    // (`yes_without_key_exits_nonzero_and_names_the_env_vars`).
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
            "next_steps": ["anseo login <provider>", "anseo prompt run"],
        })
    );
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
    ] {
        assert!(doc.get(key).is_some(), "key `{key}` missing: {doc}");
    }
    assert_eq!(doc["status"], "failed");
    assert_eq!(doc["tier"], 0);
    assert_eq!(doc["source"], "live");
    assert_eq!(doc["brand"], "Acme");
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

// ── flags ─────────────────────────────────────────────────────────────────

#[test]
fn init_help_documents_the_new_flags() {
    let assert = common::anseo().args(["init", "--help"]).assert().success();
    let stdout = output_text(&assert.get_output().stdout);
    assert!(stdout.contains("--json"), "{stdout}");
    assert!(stdout.contains("--skip-benchmark"), "{stdout}");
}
