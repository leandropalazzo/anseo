//! Preflight identity probe — Story 37.9.
//!
//! Validates DB connectivity and sentinel UUID after `anseo init` brings the
//! tier backend up. Skipped when DATABASE_URL is not set (Tier 1/2 manage their
//! own Postgres; the URL is not known at init time).
//!
//! Sentinel design: a single-row table `anseo_sentinel` (PRIMARY KEY fixed to
//! `'instance'`) holds a UUID that binds this DB to this local installation.
//! A local copy at `~/.local/share/anseo/sentinel.uuid` is compared on every
//! init run; mismatches hard-abort with clear instructions.

use std::path::{Path, PathBuf};

use anseo_core::AnseoError;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// Options forwarded from `InitArgs` to the preflight check.
pub struct PreflightOpts {
    /// Value of `DATABASE_URL` env var, if set.
    pub database_url: Option<String>,
    /// `--adopt-instance`: adopt DB sentinel as local identity on mismatch.
    pub adopt_instance: bool,
    /// `--reinit`: clear sentinel from DB + local file, then start fresh.
    pub reinit: bool,
}

/// Run pre-handoff sanity checks after the tier backend is started.
///
/// Returns immediately when `opts.database_url` is `None` (no DB to check).
pub fn run_preflight(opts: PreflightOpts) -> Result<(), AnseoError> {
    let url = match opts.database_url {
        Some(ref u) => u.clone(),
        None => return Ok(()),
    };

    // main() is a plain sync fn — no active tokio runtime. Create a
    // lightweight single-thread runtime just for the async DB calls.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| AnseoError::Config(format!("preflight: runtime init failed: {e}")))?;

    rt.block_on(check_sentinel(&url, opts.adopt_instance, opts.reinit))
}

// ── Sentinel file helpers ─────────────────────────────────────────────────────

fn sentinel_dir() -> Result<PathBuf, AnseoError> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            return Ok(p.join("anseo"));
        }
    }
    let home = std::env::var("HOME")
        .map_err(|_| AnseoError::Config("HOME is not set; cannot locate sentinel file".into()))?;
    Ok(PathBuf::from(home).join(".local/share/anseo"))
}

const SENTINEL_FILE: &str = "sentinel.uuid";

fn read_local_sentinel() -> Result<Option<Uuid>, AnseoError> {
    read_sentinel_in(&sentinel_dir()?)
}

fn write_local_sentinel(uuid: Uuid) -> Result<(), AnseoError> {
    write_sentinel_in(&sentinel_dir()?, uuid)
}

fn delete_local_sentinel() -> Result<(), AnseoError> {
    delete_sentinel_in(&sentinel_dir()?)
}

/// Reads the sentinel file in `dir`. A missing file is `None`, including when
/// another process removes it (`--reinit`) while this one is reading.
fn read_sentinel_in(dir: &Path) -> Result<Option<Uuid>, AnseoError> {
    let raw = match std::fs::read_to_string(dir.join(SENTINEL_FILE)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(AnseoError::Config(format!(
                "preflight: cannot read sentinel file: {e}"
            )))
        }
    };
    let uuid = Uuid::parse_str(raw.trim()).map_err(|e| {
        AnseoError::Config(format!("preflight: sentinel file has invalid UUID: {e}"))
    })?;
    Ok(Some(uuid))
}

/// Writes the sentinel file in `dir` so that a reader never sees a partial
/// file.
///
/// Several `anseo` processes can start at the same time against one data
/// directory (parallel CI jobs, a shell loop, the test suite). Writing the
/// file in place truncates it first, and a process that reads at that moment
/// finds an empty file and fails with "invalid UUID". So the value goes to a
/// private temporary file in the same directory, is flushed to disk, and is
/// then renamed over the final name. A rename within one directory is atomic:
/// a reader gets the old file, the new file, or no file.
fn write_sentinel_in(dir: &Path, uuid: Uuid) -> Result<(), AnseoError> {
    use std::io::Write as _;

    let write_err = |e: std::io::Error| {
        AnseoError::Config(format!("preflight: cannot write sentinel file: {e}"))
    };

    std::fs::create_dir_all(dir)
        .map_err(|e| AnseoError::Config(format!("preflight: cannot create sentinel dir: {e}")))?;

    // Unique per process and per call, so two writers never share a temporary file.
    let tmp = dir.join(format!(
        ".{SENTINEL_FILE}.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(uuid.to_string().as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, dir.join(SENTINEL_FILE))
    })();
    if let Err(e) = written {
        // Leave no temporary file behind; the write error is the one to report.
        let _ = std::fs::remove_file(&tmp);
        return Err(write_err(e));
    }
    Ok(())
}

/// Removes the sentinel file in `dir`. A file that is already gone is not an
/// error, including when another process removes it first.
fn delete_sentinel_in(dir: &Path) -> Result<(), AnseoError> {
    match std::fs::remove_file(dir.join(SENTINEL_FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AnseoError::Config(format!(
            "preflight: cannot delete sentinel file: {e}"
        ))),
    }
}

// ── DB sentinel logic ─────────────────────────────────────────────────────────

// Inserts the sentinel row if absent; if a concurrent caller wins the race,
// adopts whatever UUID they inserted instead of erroring.
async fn insert_or_adopt_sentinel(
    pool: &sqlx::PgPool,
    candidate_uuid: Uuid,
) -> Result<Uuid, AnseoError> {
    let inserted: Option<(Uuid,)> = sqlx::query_as(
        "INSERT INTO anseo_sentinel (id, instance_uuid) VALUES ('instance', $1) \
         ON CONFLICT (id) DO NOTHING RETURNING instance_uuid",
    )
    .bind(candidate_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnseoError::Config(format!("preflight: cannot write sentinel: {e}")))?;

    match inserted {
        Some((uuid,)) => Ok(uuid),
        None => sqlx::query_as("SELECT instance_uuid FROM anseo_sentinel WHERE id = 'instance'")
            .fetch_one(pool)
            .await
            .map(|(uuid,): (Uuid,)| uuid)
            .map_err(|e| AnseoError::Config(format!("preflight: cannot read sentinel: {e}"))),
    }
}

async fn check_sentinel(url: &str, adopt: bool, reinit: bool) -> Result<(), AnseoError> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(url)
        .await
        .map_err(|e| AnseoError::Config(format!("preflight: cannot connect to database: {e}")))?;

    // Print DB identity for operator visibility.
    let (db_name, db_user): (String, String) =
        sqlx::query_as("SELECT current_database()::text, current_user::text")
            .fetch_one(&pool)
            .await
            .map_err(|e| AnseoError::Config(format!("preflight: DB identity query failed: {e}")))?;
    eprintln!("  DB: {db_name} (user: {db_user})");

    // Ensure sentinel table exists (idempotent bootstrap DDL). Under true
    // concurrency `CREATE TABLE IF NOT EXISTS` isn't atomic — two racing
    // connections can both see "doesn't exist" and both attempt creation,
    // colliding on the implicit row type's `pg_type_typname_nsp_index`
    // unique index (Postgres SQLSTATE 23505). That collision just means a
    // concurrent caller already created the table, so treat it as success.
    if let Err(e) = sqlx::query(
        "CREATE TABLE IF NOT EXISTS anseo_sentinel (\
            id            TEXT        PRIMARY KEY DEFAULT 'instance',\
            instance_uuid UUID        NOT NULL,\
            created_at    TIMESTAMPTZ NOT NULL DEFAULT now()\
        )",
    )
    .execute(&pool)
    .await
    {
        let is_concurrent_create_race = e
            .as_database_error()
            .is_some_and(|db_err| db_err.code().as_deref() == Some("23505"));
        if !is_concurrent_create_race {
            return Err(AnseoError::Config(format!(
                "preflight: cannot create sentinel table: {e}"
            )));
        }
    }

    // --reinit: clear both sides, then fall through to first-run creation.
    if reinit {
        sqlx::query("DELETE FROM anseo_sentinel WHERE id = 'instance'")
            .execute(&pool)
            .await
            .map_err(|e| AnseoError::Config(format!("preflight: cannot clear sentinel: {e}")))?;
        delete_local_sentinel()?;
    }

    // Read current DB sentinel (if any).
    let db_row: Option<(Uuid,)> =
        sqlx::query_as("SELECT instance_uuid FROM anseo_sentinel WHERE id = 'instance'")
            .fetch_optional(&pool)
            .await
            .map_err(|e| AnseoError::Config(format!("preflight: cannot read sentinel: {e}")))?;

    let local_uuid = read_local_sentinel()?;

    match (db_row, local_uuid) {
        // First run (or post-reinit): create a fresh UUID in both places.
        //
        // Racing concurrent callers (e.g. parallel test processes against a
        // shared DB) can all observe `db_row == None` and all attempt this
        // insert — `ON CONFLICT DO NOTHING` + a re-read on the losing side
        // makes that safe and keeps every caller agreeing on one final UUID.
        (None, None) => {
            let new_uuid = Uuid::new_v4();
            let final_uuid = insert_or_adopt_sentinel(&pool, new_uuid).await?;
            write_local_sentinel(final_uuid)?;
            let verb = if reinit { "reinitialised" } else { "created" };
            eprintln!("  Sentinel: {verb} ({final_uuid})");
        }

        // DB has sentinel, local file absent: write local file (adopt from DB).
        (Some((db_uuid,)), None) => {
            write_local_sentinel(db_uuid)?;
            eprintln!("  Sentinel: adopted from DB ({db_uuid})");
        }

        // Local file exists, DB row absent (DB was wiped/migrated): restore into DB.
        (None, Some(local_uuid)) => {
            let final_uuid = insert_or_adopt_sentinel(&pool, local_uuid).await?;
            eprintln!("  Sentinel: restored to DB ({final_uuid})");
        }

        // Both sides present: check for match.
        (Some((db_uuid,)), Some(local_uuid)) => {
            if db_uuid == local_uuid {
                eprintln!("  Sentinel: OK ({db_uuid})");
            } else if adopt {
                write_local_sentinel(db_uuid)?;
                eprintln!("  Sentinel: adopted DB value ({db_uuid})");
            } else {
                pool.close().await;
                return Err(AnseoError::Config(format!(
                    "preflight: DB sentinel mismatch — this database appears to belong to a \
                     different anseo instance.\n  DB:    {db_uuid}\n  Local: {local_uuid}\n\
                     Re-run with --adopt-instance to adopt the DB's identity, or \
                     --reinit to start fresh."
                )));
            }
        }
    }

    pool.close().await;
    Ok(())
}

// ── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tempfile::TempDir;

    // Env-var tests mutate XDG_DATA_HOME; serialise them so parallel test
    // threads don't race each other.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn skip_when_no_database_url() {
        let result = run_preflight(PreflightOpts {
            database_url: None,
            adopt_instance: false,
            reinit: false,
        });
        assert!(result.is_ok(), "no DATABASE_URL → must return Ok(())");
    }

    #[test]
    fn sentinel_dir_uses_xdg_when_absolute() {
        let _lock = ENV_LOCK.lock().unwrap();
        let tmp = TempDir::new().unwrap();
        std::env::set_var("XDG_DATA_HOME", tmp.path());
        let dir = sentinel_dir().unwrap();
        std::env::remove_var("XDG_DATA_HOME");
        assert_eq!(dir, tmp.path().join("anseo"));
    }

    #[test]
    fn sentinel_dir_uses_home_fallback() {
        let _lock = ENV_LOCK.lock().unwrap();
        std::env::remove_var("XDG_DATA_HOME");
        let home = std::env::var("HOME").expect("HOME must be set for this test");
        let dir = sentinel_dir().unwrap();
        assert_eq!(dir, PathBuf::from(&home).join(".local/share/anseo"));
    }

    #[test]
    fn sentinel_dir_ignores_relative_xdg() {
        let _lock = ENV_LOCK.lock().unwrap();
        std::env::set_var("XDG_DATA_HOME", "relative/path");
        let home = std::env::var("HOME").expect("HOME must be set for this test");
        let dir = sentinel_dir().unwrap();
        std::env::remove_var("XDG_DATA_HOME");
        assert_eq!(dir, PathBuf::from(&home).join(".local/share/anseo"));
    }

    #[test]
    fn read_write_local_sentinel_roundtrip() {
        let _lock = ENV_LOCK.lock().unwrap();
        let tmp = TempDir::new().unwrap();
        std::env::set_var("XDG_DATA_HOME", tmp.path());

        let uuid = Uuid::new_v4();
        write_local_sentinel(uuid).unwrap();
        let read_back = read_local_sentinel().unwrap();
        std::env::remove_var("XDG_DATA_HOME");
        assert_eq!(read_back, Some(uuid));
    }

    #[test]
    fn delete_local_sentinel_is_idempotent() {
        let _lock = ENV_LOCK.lock().unwrap();
        let tmp = TempDir::new().unwrap();
        std::env::set_var("XDG_DATA_HOME", tmp.path());

        // Delete when file doesn't exist → no error
        delete_local_sentinel().unwrap();

        // Write then delete
        write_local_sentinel(Uuid::new_v4()).unwrap();
        delete_local_sentinel().unwrap();
        let after = read_local_sentinel().unwrap();
        std::env::remove_var("XDG_DATA_HOME");
        assert_eq!(after, None);
    }

    #[test]
    fn reading_a_missing_sentinel_is_none_and_deleting_it_is_ok() {
        let tmp = TempDir::new().unwrap();
        // The directory itself does not exist yet.
        let dir = tmp.path().join("anseo");
        assert_eq!(read_sentinel_in(&dir).unwrap(), None);
        delete_sentinel_in(&dir).unwrap();
    }

    #[test]
    fn an_empty_or_damaged_sentinel_file_is_still_reported() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(SENTINEL_FILE), "").unwrap();
        let err = read_sentinel_in(tmp.path()).unwrap_err().to_string();
        assert!(err.contains("sentinel file has invalid UUID"), "{err}");
    }

    #[test]
    fn writing_replaces_the_value_and_leaves_no_temporary_file() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("anseo");
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        write_sentinel_in(&dir, first).unwrap();
        assert_eq!(read_sentinel_in(&dir).unwrap(), Some(first));
        write_sentinel_in(&dir, second).unwrap();
        assert_eq!(read_sentinel_in(&dir).unwrap(), Some(second));

        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![SENTINEL_FILE.to_string()]);
    }

    /// Several `anseo` processes share one data directory. While some of them
    /// write the sentinel, the others must read a complete UUID or no file,
    /// never an empty or partial one. With an in-place write (truncate, then
    /// write) a reader in this loop hits the empty file and gets
    /// "sentinel file has invalid UUID".
    #[test]
    fn concurrent_writers_never_show_a_partial_sentinel_to_readers() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let tmp = TempDir::new().unwrap();
        let dir = Arc::new(tmp.path().join("anseo"));
        let uuid = Uuid::new_v4();
        let stop = Arc::new(AtomicBool::new(false));

        let writers: Vec<_> = (0..4)
            .map(|_| {
                let (dir, stop) = (Arc::clone(&dir), Arc::clone(&stop));
                std::thread::spawn(move || {
                    let mut writes = 0u32;
                    while !stop.load(Ordering::Relaxed) {
                        write_sentinel_in(&dir, uuid).unwrap();
                        writes += 1;
                    }
                    writes
                })
            })
            .collect();

        let readers: Vec<_> = (0..4)
            .map(|_| {
                let dir = Arc::clone(&dir);
                std::thread::spawn(move || {
                    let mut seen = 0u32;
                    for _ in 0..20_000 {
                        match read_sentinel_in(&dir) {
                            Ok(Some(found)) => {
                                assert_eq!(found, uuid);
                                seen += 1;
                            }
                            Ok(None) => {}
                            Err(e) => panic!("a reader saw a partial sentinel file: {e}"),
                        }
                    }
                    seen
                })
            })
            .collect();

        let seen: u32 = readers.into_iter().map(|r| r.join().unwrap()).sum();
        stop.store(true, Ordering::Relaxed);
        let writes: u32 = writers.into_iter().map(|w| w.join().unwrap()).sum();

        // The loop really overlapped: files were written and read.
        assert!(writes > 0, "no write happened");
        assert!(seen > 0, "no reader ever found the file");
    }
}
