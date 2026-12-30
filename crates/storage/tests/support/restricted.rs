//! Story 70.5 — a real `LOGIN NOSUPERUSER NOBYPASSRLS` role over a
//! `#[sqlx::test]` database, shared by the storage, API, worker and CLI tests.
#![allow(dead_code)]

use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use uuid::Uuid;

pub const PROVISION: &str =
    include_str!("../../../../scripts/fixtures/restricted-role-provision.sql");
const PASSWORD: &str = "restricted-705-secret";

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

/// A new login role with no grants.
pub async fn login_role(pool: &PgPool) -> Role {
    let name = format!("rt705_{}", Uuid::new_v4().simple());
    pool.execute(
        format!("CREATE ROLE {name} LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD '{PASSWORD}'").as_str(),
    )
    .await
    .expect("create role");
    Role {
        name,
        admin_url: database_url(pool),
    }
}

/// A new login role with the runbook 3.5 grants.
pub async fn runtime_role(pool: &PgPool) -> Role {
    let role = login_role(pool).await;
    sqlx::raw_sql(&PROVISION.replace("__ROLE__", &role.name))
        .execute(pool)
        .await
        .expect("provision");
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
    let key = format!("ogeo_{}", Uuid::new_v4().simple());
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
