//! Story 70.5 — a real `LOGIN NOSUPERUSER NOBYPASSRLS` role over a
//! `#[sqlx::test]` database, shared by the storage, API, worker, scheduler and
//! CLI tests.
//!
//! [`app_storage`], [`app_pool`] and [`app_url`] choose the login of the code
//! under test. Normally that is the suite's own login. When
//! `scripts/test-restricted-role.sh` names a runtime role in the environment,
//! the application connects as that role, while fixtures and assertions keep
//! the suite's login: they create databases and write across organizations,
//! which the role must not be able to do.
#![allow(dead_code)]

use std::collections::HashSet;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

use anseo_storage::Storage;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Executor, PgPool};
use uuid::Uuid;

const PASSWORD: &str = "restricted-705-secret";
const PROVISION: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../scripts/provision-restricted-role.sql"
);
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const RUNBOOK: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/runbooks/workos-legacy-auth-migration.md"
);
const CHECK: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../scripts/check-restricted-role-readiness.sh"
);

/// Drops the role, and what it was granted, however the test ends.
pub struct Role {
    pub name: String,
    admin_url: String,
}

impl Role {
    /// Connection URL of this role on the test database.
    pub fn url(&self) -> String {
        with_login(&self.admin_url, &self.name, PASSWORD)
    }

    pub async fn pool(&self) -> PgPool {
        PgPoolOptions::new()
            .max_connections(4)
            .connect(&self.url())
            .await
            .expect("restricted pool")
    }

    pub fn password(&self) -> &'static str {
        PASSWORD
    }

    pub fn admin_url(&self) -> &str {
        &self.admin_url
    }
}

impl Drop for Role {
    fn drop(&mut self) {
        let (name, url) = (self.name.clone(), self.admin_url.clone());
        let cleanup = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("cleanup runtime");
            runtime.block_on(async {
                if let Ok(pool) = PgPool::connect(&url).await {
                    let sql = format!("DROP OWNED BY {name}; DROP ROLE {name};");
                    if let Err(err) = sqlx::raw_sql(&sql).execute(&pool).await {
                        eprintln!("could not drop role {name}: {err}");
                    }
                    pool.close().await;
                }
            });
        });
        cleanup.join().ok();
    }
}

/// `DATABASE_URL` pointing at the database behind `pool`.
pub fn database_url(pool: &PgPool) -> String {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let options = pool.connect_options();
    let name = options.get_database().expect("database name");
    let (scheme, rest) = base.split_once("://").expect("database url");
    let (rest, query) = rest.split_once('?').map_or((rest, ""), |(a, b)| (a, b));
    let authority = rest.split('/').next().expect("authority");
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    format!("{scheme}://{authority}/{name}{query}")
}

fn with_login(url: &str, user: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("database url");
    let authority_end = rest.find('/').expect("database path");
    let (authority, path) = rest.split_at(authority_end);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    format!("{scheme}://{user}:{password}@{host}{path}")
}

/// The runtime role `scripts/test-restricted-role.sh` chose, if it is running.
pub fn harness_role() -> Option<String> {
    std::env::var("ANSEO_TEST_RUNTIME_ROLE").ok()
}

/// A role name no other test uses. The harness removes the roles that start
/// with the name of its own role.
pub fn unique_role_name() -> String {
    let prefix = harness_role().unwrap_or_else(|| "rt705".to_string());
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

/// Take charge of a role that a runbook step created with the test password.
pub fn adopt_role(pool: &PgPool, name: String) -> Role {
    Role {
        name,
        admin_url: database_url(pool),
    }
}

/// A new login role with no grants.
pub async fn login_role(pool: &PgPool) -> Role {
    let name = unique_role_name();
    pool.execute(
        format!("CREATE ROLE {name} LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD '{PASSWORD}'").as_str(),
    )
    .await
    .expect("create role");
    adopt_role(pool, name)
}

/// A migration role as on managed Postgres: DDL rights on `public`, but neither
/// SUPERUSER nor BYPASSRLS.
pub async fn migration_role(pool: &PgPool) -> Role {
    let role = login_role(pool).await;
    pool.execute(format!("GRANT USAGE, CREATE ON SCHEMA public TO {}", role.name).as_str())
        .await
        .expect("schema rights");
    role
}

/// The commands under `<!-- restricted-role: NAME -->` in the runbook, for this
/// role: only the role name and the password placeholder are replaced.
pub fn runbook_step(name: &str, role: &str) -> String {
    let text = std::fs::read_to_string(RUNBOOK).expect("runbook");
    let marker = format!("<!-- restricted-role: {name} -->");
    let (_, after) = text.split_once(&marker).expect("runbook step");
    let (_, block) = after.split_once("```").expect("code block");
    let (_, block) = block.split_once('\n').expect("code block");
    let (block, _) = block.split_once("```").expect("end of code block");
    block
        .replace("anseo_app", role)
        .replace("<secret>", PASSWORD)
}

/// Run a runbook step as written: SQL with psql on `url`, shell commands from
/// the repository root with `MIGRATION_DATABASE_URL` set to it.
pub fn run_runbook_step(name: &str, role: &str, url: &str) -> Result<String, String> {
    let step = runbook_step(name, role);
    let mut command = if step.trim_start().starts_with("CREATE ROLE") {
        let mut psql = std::process::Command::new("psql");
        psql.args([url, "-X", "-v", "ON_ERROR_STOP=1", "-c", &step]);
        psql
    } else {
        let mut bash = std::process::Command::new("bash");
        bash.args(["-euc", &step])
            .env("MIGRATION_DATABASE_URL", url);
        bash
    };
    let output = command
        .current_dir(ROOT)
        .env_remove("PGHOST")
        .output()
        .expect("run the step (psql must be on PATH)");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text)
    } else {
        Err(text)
    }
}

/// Run `scripts/provision-restricted-role.sql`, the file the runbook has an
/// operator run, connected as `migration_url`.
pub fn provision(migration_url: &str, role: &str) {
    let output = std::process::Command::new("psql")
        .args([migration_url, "-X", "-v", "ON_ERROR_STOP=1", "-v"])
        .arg(format!("runtime_role={role}"))
        .args(["-f", PROVISION])
        .output()
        .expect("run psql (it must be on PATH)");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Run `scripts/check-restricted-role-readiness.sh`; `Err` holds its output.
pub fn go_live_check(admin_url: &str, role: &str) -> Result<(), String> {
    let output = std::process::Command::new("bash")
        .args([CHECK, role])
        .env_remove("PGHOST")
        .env("DATABASE_URL", admin_url)
        .output()
        .expect("run the check script (psql must be on PATH)");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        assert!(text.contains("PASS"), "{text}");
        Ok(())
    } else {
        Err(text)
    }
}

/// The runtime login the harness chose, prepared on the database at
/// `admin_url`: provisioned, and refused unless it passes the go-live check
/// (so never a superuser, a BYPASSRLS role or an owner). Each use is recorded
/// for the harness to count.
fn harness_login(admin_url: &str) -> Option<(String, String)> {
    static PREPARED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

    let role = harness_role()?;
    let password = std::env::var("ANSEO_TEST_RUNTIME_PASSWORD").expect("runtime password");
    {
        let mut prepared = PREPARED.lock().unwrap_or_else(PoisonError::into_inner);
        let prepared = prepared.get_or_insert_with(HashSet::new);
        if !prepared.contains(admin_url) {
            provision(admin_url, &role);
            go_live_check(admin_url, &role).expect("the runtime role is not restricted");
            prepared.insert(admin_url.to_string());
        }
    }
    record_use();
    Some((role, password))
}

/// Tell the harness, if there is one, that this test connects as a restricted
/// role.
fn record_use() {
    let Ok(log) = std::env::var("ANSEO_TEST_RUNTIME_LOG") else {
        return;
    };
    let program = std::env::current_exe().expect("test binary");
    let program = program.file_stem().unwrap_or_default().to_string_lossy();
    let suite = program.rsplit_once('-').map_or(&*program, |(name, _)| name);
    let test = std::thread::current().name().unwrap_or("?").to_string();
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .and_then(|mut file| file.write_all(format!("{suite}::{test}\n").as_bytes()))
        .expect("record the use of the runtime role");
}

/// The database URL for the application under test.
pub fn app_url(admin_url: &str) -> String {
    match harness_login(admin_url) {
        Some((role, password)) => with_login(admin_url, &role, &password),
        None => admin_url.to_string(),
    }
}

/// The harness's runtime login on the database behind `admin`, if it chose one.
pub fn app_login(admin: &PgPool) -> Option<PgConnectOptions> {
    let options = (*admin.connect_options()).clone();
    // Port 1 is how the offline tests say that nothing is ever connected.
    if options.get_port() == 1 {
        return None;
    }
    let (role, password) = harness_login(&database_url(admin))?;
    Some(options.username(&role).password(&password))
}

/// The pool for the application under test.
pub fn app_pool(admin: &PgPool) -> PgPool {
    match app_login(admin) {
        Some(login) => PgPoolOptions::new()
            .max_connections(5)
            .connect_lazy_with(login),
        None => admin.clone(),
    }
}

/// The storage handle for the application under test.
pub fn app_storage(admin: &PgPool) -> Storage {
    Storage::from_pool(app_pool(admin))
}

/// A new login role with the documented runtime grants.
pub async fn runtime_role(pool: &PgPool) -> Role {
    let role = login_role(pool).await;
    provision(role.admin_url(), &role.name);
    record_use();
    role
}

/// A server or worker binary with a clean environment, its own working
/// directory and its output in a file. Killed on drop.
pub struct Binary {
    child: std::process::Child,
    dir: std::path::PathBuf,
}

impl Binary {
    pub fn spawn(program: &str, args: &[&str], env: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("anseo-705-{}", Uuid::new_v4().simple()));
        std::fs::create_dir(&dir).expect("temp dir");
        let log = std::fs::File::create(dir.join("log")).expect("log file");
        let child = std::process::Command::new(program)
            .args(args)
            .env_clear()
            .env("HOME", &dir)
            .env("ANSEO_DISABLE_KEYRING", "1")
            .envs(env.iter().copied())
            .current_dir(&dir)
            .stdout(log.try_clone().expect("log handle"))
            .stderr(log)
            .spawn()
            .expect("spawn binary");
        Self { child, dir }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }

    pub fn exit(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().expect("wait")
    }

    /// Wait until the process exits by itself and return its status.
    pub fn wait(&mut self) -> std::process::ExitStatus {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if let Some(status) = self.exit() {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "still running:\n{}",
                self.log()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

impl Drop for Binary {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port()
}

pub struct Tenant {
    pub org: Uuid,
    pub project: Uuid,
    pub brand: String,
    /// Plaintext API key.
    pub key: String,
}

/// A non-default organization with one project and one active API key.
pub async fn tenant(pool: &PgPool, brand: &str) -> Tenant {
    let org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("t705-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("org");
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(project)
        .bind(brand)
        .bind(org)
        .execute(pool)
        .await
        .expect("project");
    let key = format!("anseo_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO api_keys (id, project_id, name, sha256_hash, prefix, org_id) \
         VALUES (gen_random_uuid(), $1, 'test', encode(sha256(convert_to($2, 'UTF8')), 'hex'), \
         substr($2, 6, 8), $3)",
    )
    .bind(project)
    .bind(&key)
    .bind(org)
    .execute(pool)
    .await
    .expect("key");
    Tenant {
        org,
        project,
        brand: brand.to_string(),
        key,
    }
}
