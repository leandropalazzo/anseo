//! Story 37.9: the database half of the `anseo init` preflight, and the
//! persistence wiring of `anseo prompt run`, through the real spawned binary.
//!
//! The smoke tests in this directory remove `DATABASE_URL` from every process
//! they spawn, because they would otherwise all share one database. Here each
//! test gets its own database from `#[sqlx::test]` and its own home and data
//! directory, and only the spawned process sees the URL of that database. So
//! the tests can run in parallel with each other and with everything else.
//!
//! `#[sqlx::test(migrations = false)]` on purpose: this crate has no
//! `migrations` directory for the default migrator, and the code under test
//! must create what it needs on a really empty database. The preflight creates
//! the `anseo_sentinel` table itself (no storage migration does), and
//! `anseo prompt run` applies the storage migrations itself before it stores.
//!
//! The database is checked with the runtime `sqlx::query` API. The sentinel
//! table is not part of the storage migrations, so the offline query cache
//! that the `query!` macros need knows nothing about it.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use sqlx::{ConnectOptions, PgPool, Row};
use tempfile::TempDir;
use uuid::Uuid;

/// Same file name as `SENTINEL_FILE` in `apps/cli/src/preflight.rs`.
const SENTINEL_FILE: &str = "sentinel.uuid";

/// One isolated `anseo` installation: a private database, a private home with
/// its data and config directories, and a private project directory.
struct Instance {
    /// URL of the private database of this test. It is given to the spawned
    /// process only; the environment of the test process is never changed.
    database_url: String,
    home: TempDir,
    project: TempDir,
}

impl Instance {
    fn new(pool: &PgPool) -> Self {
        // Host, port, user, password (if any) and the name of the private
        // database, exactly as the pool of this test connects.
        let database_url = pool.connect_options().to_url_lossy().to_string();
        let home = TempDir::new().unwrap();
        std::fs::create_dir(home.path().join("data")).unwrap();
        std::fs::create_dir(home.path().join("config")).unwrap();
        Self {
            database_url,
            home,
            project: TempDir::new().unwrap(),
        }
    }

    /// An `anseo` process that sees only this instance.
    fn anseo(&self) -> Command {
        let mut cmd = Command::cargo_bin("anseo").expect("anseo binary built");
        cmd.current_dir(self.project.path())
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1")
            .env("DATABASE_URL", &self.database_url);
        cmd
    }

    /// `anseo init --yes [extra flags] --dir <project>`.
    fn init(&self, extra: &[&str]) -> Finished {
        let mut cmd = self.anseo();
        cmd.args(["init", "--yes"])
            .args(extra)
            .arg("--dir")
            .arg(self.project.path());
        Finished::of(cmd)
    }

    fn sentinel_dir(&self) -> PathBuf {
        self.home.path().join("data").join("anseo")
    }

    fn sentinel_path(&self) -> PathBuf {
        self.sentinel_dir().join(SENTINEL_FILE)
    }

    /// The exact content of the sentinel file, or `None` when it is missing.
    fn file_content(&self) -> Option<String> {
        match std::fs::read_to_string(self.sentinel_path()) {
            Ok(content) => Some(content),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => panic!("cannot read the sentinel file: {e}"),
        }
    }

    /// The UUID in the sentinel file. The file must hold the UUID in its
    /// canonical form and nothing else.
    fn file_uuid(&self) -> Uuid {
        let content = self.file_content().expect("the sentinel file exists");
        let uuid = Uuid::parse_str(&content).expect("the sentinel file holds a UUID");
        assert_eq!(content, uuid.to_string(), "the file holds only the UUID");
        uuid
    }
}

/// Exit code and stderr of a finished `anseo` process.
struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Finished {
    fn of(mut cmd: Command) -> Self {
        let output = cmd.output().expect("anseo ran");
        Self {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    #[track_caller]
    fn assert_code(&self, expected: i32) -> &Self {
        assert_eq!(
            self.code,
            Some(expected),
            "unexpected exit code; stderr:\n{}",
            self.stderr
        );
        self
    }

    #[track_caller]
    fn assert_stderr_has(&self, needle: &str) -> &Self {
        assert!(
            self.stderr.contains(needle),
            "stderr does not contain `{needle}`:\n{}",
            self.stderr
        );
        self
    }
}

/// Every row of the sentinel table: `(id, instance_uuid, created_at as text)`.
async fn sentinel_rows(pool: &PgPool) -> Vec<(String, Uuid, String)> {
    sqlx::query("SELECT id, instance_uuid, created_at::text AS created_at FROM anseo_sentinel")
        .fetch_all(pool)
        .await
        .expect("the sentinel table can be read")
        .into_iter()
        .map(|row| {
            (
                row.get::<String, _>("id"),
                row.get::<Uuid, _>("instance_uuid"),
                row.get::<String, _>("created_at"),
            )
        })
        .collect()
}

/// The single sentinel row. Fails when the table holds no row or several.
async fn sentinel_row(pool: &PgPool) -> (Uuid, String) {
    let rows = sentinel_rows(pool).await;
    assert_eq!(rows.len(), 1, "exactly one sentinel row: {rows:?}");
    let (id, uuid, created_at) = rows.into_iter().next().unwrap();
    assert_eq!(id, "instance");
    (uuid, created_at)
}

async fn sentinel_table_exists(pool: &PgPool) -> bool {
    sqlx::query("SELECT to_regclass('public.anseo_sentinel') IS NOT NULL AS present")
        .fetch_one(pool)
        .await
        .unwrap()
        .get::<bool, _>("present")
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A first successful `init`, then a different UUID in the sentinel file, so
/// that the database and the file disagree. Returns `(database, file)`.
async fn init_then_mismatch(pool: &PgPool, instance: &Instance) -> (Uuid, Uuid) {
    instance.init(&[]).assert_code(0);
    let (db_uuid, _) = sentinel_row(pool).await;
    let other = Uuid::new_v4();
    assert_ne!(other, db_uuid);
    std::fs::write(instance.sentinel_path(), other.to_string()).unwrap();
    (db_uuid, other)
}

// ── a. first run ─────────────────────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn first_init_creates_the_same_uuid_in_the_row_and_the_file(pool: PgPool) {
    let instance = Instance::new(&pool);
    assert!(
        !sentinel_table_exists(&pool).await,
        "the database starts empty"
    );
    assert_eq!(instance.file_content(), None);

    let run = instance.init(&[]);
    run.assert_code(0);

    let (db_uuid, _) = sentinel_row(&pool).await;
    assert_eq!(instance.file_uuid(), db_uuid);
    run.assert_stderr_has(&format!("Sentinel: created ({db_uuid})"));
    // The preflight names the database that it checked: the private one.
    let db_name = pool
        .connect_options()
        .get_database()
        .expect("database name")
        .to_string();
    run.assert_stderr_has(&format!("DB: {db_name} "));
    // The atomic write leaves no temporary file next to the sentinel.
    assert_eq!(names_in(&instance.sentinel_dir()), vec![SENTINEL_FILE]);
}

// ── b. second run ────────────────────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn second_init_with_the_same_data_directory_changes_nothing(pool: PgPool) {
    let instance = Instance::new(&pool);
    instance.init(&[]).assert_code(0);
    let row_before = sentinel_row(&pool).await;
    let file_before = instance.file_content().expect("file after the first run");

    let run = instance.init(&[]);
    run.assert_code(0);

    assert_eq!(sentinel_row(&pool).await, row_before);
    assert_eq!(instance.file_content(), Some(file_before));
    run.assert_stderr_has(&format!("Sentinel: OK ({})", row_before.0));
    assert_eq!(names_in(&instance.sentinel_dir()), vec![SENTINEL_FILE]);
}

// ── c. file missing, row present ─────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn a_missing_file_is_restored_with_the_database_uuid(pool: PgPool) {
    let instance = Instance::new(&pool);
    instance.init(&[]).assert_code(0);
    let row_before = sentinel_row(&pool).await;
    std::fs::remove_file(instance.sentinel_path()).unwrap();
    assert_eq!(instance.file_content(), None);

    let run = instance.init(&[]);
    run.assert_code(0);

    assert_eq!(instance.file_uuid(), row_before.0);
    assert_eq!(
        sentinel_row(&pool).await,
        row_before,
        "the row is untouched"
    );
    run.assert_stderr_has(&format!("Sentinel: adopted from DB ({})", row_before.0));
}

// ── d. row missing, file present ─────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn a_missing_row_is_restored_with_the_file_uuid(pool: PgPool) {
    let instance = Instance::new(&pool);
    instance.init(&[]).assert_code(0);
    let file_before = instance.file_uuid();
    let deleted = sqlx::query("DELETE FROM anseo_sentinel")
        .execute(&pool)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(deleted, 1);
    assert!(sentinel_rows(&pool).await.is_empty());

    let run = instance.init(&[]);
    run.assert_code(0);

    let (db_uuid, _) = sentinel_row(&pool).await;
    assert_eq!(db_uuid, file_before, "the row takes the UUID of the file");
    assert_eq!(instance.file_uuid(), file_before, "the file is untouched");
    run.assert_stderr_has(&format!("Sentinel: restored to DB ({file_before})"));
}

// ── e. mismatch ──────────────────────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn a_mismatch_exits_64_names_both_uuids_and_both_flags_and_changes_nothing(pool: PgPool) {
    let instance = Instance::new(&pool);
    let (db_uuid, local_uuid) = init_then_mismatch(&pool, &instance).await;
    let row_before = sentinel_row(&pool).await;
    assert_eq!(row_before.0, db_uuid);

    let run = instance.init(&[]);
    run.assert_code(64);
    run.assert_stderr_has("DB sentinel mismatch")
        .assert_stderr_has(&format!("DB:    {db_uuid}"))
        .assert_stderr_has(&format!("Local: {local_uuid}"))
        .assert_stderr_has("--adopt-instance")
        .assert_stderr_has("--reinit");

    assert_eq!(
        sentinel_row(&pool).await,
        row_before,
        "the row is untouched"
    );
    assert_eq!(
        instance.file_content(),
        Some(local_uuid.to_string()),
        "the file is untouched"
    );

    // The refusal is stable: a second plain run fails in the same way.
    instance.init(&[]).assert_code(64);
    assert_eq!(sentinel_row(&pool).await, row_before);
    assert_eq!(instance.file_content(), Some(local_uuid.to_string()));
}

// ── f. --adopt-instance ──────────────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn adopt_instance_resolves_a_mismatch_towards_the_database(pool: PgPool) {
    let instance = Instance::new(&pool);
    let (db_uuid, local_uuid) = init_then_mismatch(&pool, &instance).await;
    let row_before = sentinel_row(&pool).await;
    instance.init(&[]).assert_code(64);

    let run = instance.init(&["--adopt-instance"]);
    run.assert_code(0);

    // `--adopt-instance` overwrites the local file with the database value.
    assert_eq!(
        sentinel_row(&pool).await,
        row_before,
        "the row is untouched"
    );
    assert_eq!(instance.file_uuid(), db_uuid);
    assert_ne!(instance.file_uuid(), local_uuid);
    run.assert_stderr_has(&format!("Sentinel: adopted DB value ({db_uuid})"));

    // The mismatch is gone for a plain run as well.
    instance
        .init(&[])
        .assert_code(0)
        .assert_stderr_has(&format!("Sentinel: OK ({db_uuid})"));
}

// ── g. --reinit ──────────────────────────────────────────────────────────────

#[sqlx::test(migrations = false)]
async fn reinit_after_a_mismatch_creates_a_new_uuid_on_both_sides(pool: PgPool) {
    let instance = Instance::new(&pool);
    let (old_db_uuid, old_local_uuid) = init_then_mismatch(&pool, &instance).await;
    instance.init(&[]).assert_code(64);

    let run = instance.init(&["--reinit"]);
    run.assert_code(0);

    let (new_uuid, _) = sentinel_row(&pool).await;
    assert_ne!(new_uuid, old_db_uuid);
    assert_ne!(new_uuid, old_local_uuid);
    assert_eq!(instance.file_uuid(), new_uuid);
    run.assert_stderr_has(&format!("Sentinel: reinitialised ({new_uuid})"));
    assert_eq!(names_in(&instance.sentinel_dir()), vec![SENTINEL_FILE]);

    // The new identity holds for a plain run.
    instance
        .init(&[])
        .assert_code(0)
        .assert_stderr_has(&format!("Sentinel: OK ({new_uuid})"));
}

// ── `anseo prompt run` stores its rows (`commands/run.rs`) ───────────────────

/// Prompt runs stored for the project with this name.
async fn stored_runs(pool: &PgPool, project_name: &str) -> i64 {
    sqlx::query(
        "SELECT COUNT(*) AS runs FROM prompt_runs \
         JOIN prompts ON prompts.id = prompt_runs.prompt_id \
         JOIN projects ON projects.id = prompts.project_id \
         WHERE projects.name = $1",
    )
    .bind(project_name)
    .fetch_one(pool)
    .await
    .expect("the stored prompt runs can be counted")
    .get::<i64, _>("runs")
}

#[sqlx::test(migrations = false)]
async fn prompt_run_with_the_mock_provider_stores_its_runs_in_the_database(pool: PgPool) {
    let instance = Instance::new(&pool);
    instance.init(&[]).assert_code(0);

    // Same project as `run_smoke.rs`: two prompts and two providers, so one
    // run is four cells.
    let cfg = instance.project.path().join("anseo.yaml");
    std::fs::write(
        &cfg,
        r#"schema_version: '0.1'
brand:
  name: Acme
  variants: [acme]
prompts:
  - name: example-prompt
    text: What are the best vector databases?
  - name: second-prompt
    text: How does Acme compare to its competitors?
providers:
  - name: openai
    model: mock-model
  - name: anthropic
    model: mock-model
"#,
    )
    .unwrap();

    let prompt_run = || {
        let mut cmd = instance.anseo();
        cmd.args(["prompt", "run", "--use-mock-provider", "--config"])
            .arg(&cfg);
        Finished::of(cmd)
    };

    let first = prompt_run();
    first.assert_code(0);
    first.assert_stderr_has("Persisted 4 runs to the database.");
    assert_eq!(
        first
            .stdout
            .lines()
            .filter(|l| l.contains("\"status\":"))
            .count(),
        4
    );
    assert_eq!(stored_runs(&pool, "Acme").await, 4);

    // A second identical run, after the first has finished, also succeeds and
    // adds its own four runs to the same project.
    let second = prompt_run();
    second.assert_code(0);
    second.assert_stderr_has("Persisted 4 runs to the database.");
    assert_eq!(stored_runs(&pool, "Acme").await, 8);

    // The migrations of `prompt run` leave the sentinel of `init` in place.
    let (db_uuid, _) = sentinel_row(&pool).await;
    assert_eq!(instance.file_uuid(), db_uuid);
}
