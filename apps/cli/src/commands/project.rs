//! `anseo project …` — Story 36.6 CLI project verbs + the shared
//! project-selection precedence chain (ADR-004, CLI flavor).
//!
//! The CLI is a fat direct-DB tool (no HTTP client): every verb reads
//! `DATABASE_URL` and operates on the `projects` repo.
//!
//! Verbs:
//! - `list`   — print active (non-archived) projects, oldest first.
//! - `create <brand>` — derive a `project_id` from the brand name and insert.
//! - `use <id|name>`  — persist a selected project for the working dir, written
//!   to a small `.anseo/selected-project` marker so subsequent verbs in that
//!   directory resolve to it without a flag.
//!
//! ## Precedence (ADR-004, CLI flavor)
//!
//! Resolved by [`resolve_project_id`], applied identically to every verb that
//! needs a project. Most-explicit wins:
//!
//! 1. explicit `--project <id|name>` flag
//! 2. `anseo project use` selection (`.anseo/selected-project` marker) OR the
//!    working-dir `anseo.yaml` brand — the marker, when present, wins over the
//!    YAML; both are the "ambient working-dir" tier
//! 3. legacy sole active project (exactly one project in the DB)
//! 4. otherwise a clear error
//!
//! This mirrors the API/MCP resolver (`--project`/explicit arg > header >
//! working-dir > sole project > error) for cross-surface parity (36.10): the
//! CLI has no header tier, so the `use` marker / working-dir YAML occupies the
//! ambient slot the header fills on the API.

use std::io::{self, BufRead, Write};

use chrono::Utc;
use clap::Args;

use anseo_benchmark::{ProjectKek, TERMS_VERSION};
use anseo_core::{project_id_for_name, AnseoError, BrandConfig, Config, ProjectId};
use anseo_storage::models::ProjectRow;
use anseo_storage::repositories::benchmark_consent::BenchmarkConsentRepo;
use anseo_storage::Storage;

/// File inside the `.anseo` marker directory (written by `anseo project use`)
/// holding the selected project id (ULID string).
const MARKER_FILE: &str = "selected-project";

// ---- args ---------------------------------------------------------------

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Output as JSON (machine-readable).
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    /// Brand name. The `project_id` is derived from it (same identity the
    /// `anseo.yaml` boot path uses), so re-creating the same brand is a
    /// conflict rather than a duplicate.
    pub brand: String,
    /// Optional brand-name variants/aliases to seed the project with.
    #[arg(long = "variant")]
    pub variants: Vec<String>,
    /// Optional owned-site URL.
    #[arg(long)]
    pub site_url: Option<String>,
}

#[derive(Debug, Args)]
pub struct UseArgs {
    /// Project id (ULID) or brand name to select for this working directory.
    pub project: String,
}

#[derive(Debug, Args)]
pub struct ShredArgs {
    /// Project id (ULID) or brand name whose benchmark key to destroy. Defaults
    /// to the working-dir selection / sole project when omitted.
    #[arg(long)]
    pub project: Option<String>,
    /// Skip the interactive confirmation. Because the shred is an IRREVERSIBLE
    /// cryptographic erasure, confirmation is required unless you pass this flag.
    #[arg(long)]
    pub yes: bool,
    /// Operator-facing actor identifier recorded in the audit log.
    #[arg(long)]
    pub actor: Option<String>,
    /// Free-form note recorded alongside the shred (opt-out) audit event.
    #[arg(long)]
    pub note: Option<String>,
}

// ---- list ---------------------------------------------------------------

pub async fn run_list(args: ListArgs) -> Result<(), AnseoError> {
    let storage = connect_storage().await?;
    let projects = storage.projects().list_projects().await.map_err(internal)?;
    if projects.is_empty() {
        if args.json {
            println!("[]");
        } else {
            println!("No projects yet. Create one with `anseo project create <brand>`.");
        }
        return Ok(());
    }

    // Detect the currently-selected project for this working dir (marker tier).
    let cwd = std::env::current_dir()
        .map_err(|e| AnseoError::Config(format!("could not read current directory: {e}")))?;
    let selected = read_selection(&cwd).unwrap_or(None);

    if args.json {
        // Minimal JSON output: [{id, name, selected}]
        print!("[");
        for (i, p) in projects.iter().enumerate() {
            if i > 0 {
                print!(",");
            }
            let is_sel = selected == Some(p.id);
            print!(
                r#"{{"id":"{}","name":{},"selected":{}}}"#,
                p.id,
                serde_json::to_string(&p.name).expect("name is valid JSON"),
                is_sel
            );
        }
        println!("]");
    } else {
        for p in &projects {
            let marker = selected == Some(p.id);
            println!("{}{}  {}", if marker { "* " } else { "  " }, p.id, p.name);
        }
    }
    Ok(())
}

// ---- create -------------------------------------------------------------

pub async fn run_create(args: CreateArgs) -> Result<(), AnseoError> {
    let brand = BrandConfig {
        name: args.brand.clone(),
        variants: args.variants.clone(),
        site_url: args.site_url.clone(),
    };
    let derived = project_id_for_name(&brand.name);

    let storage = connect_storage().await?;
    // Guard against a duplicate so the derived-id collision surfaces as a clean
    // config error instead of a raw unique-violation from the DB layer.
    if storage
        .projects()
        .get_project(derived)
        .await
        .map_err(internal)?
        .is_some()
    {
        return Err(AnseoError::Config(format!(
            "a project named '{}' already exists ({derived})",
            brand.name
        )));
    }

    let id = storage
        .projects()
        .create_project(&brand)
        .await
        .map_err(internal)?;
    println!("Created project '{}' ({id})", brand.name);
    Ok(())
}

// ---- use ----------------------------------------------------------------

pub async fn run_use(args: UseArgs) -> Result<(), AnseoError> {
    let storage = connect_storage().await?;
    let projects = storage.projects().list_projects().await.map_err(internal)?;
    let row = match_project(&projects, &args.project).ok_or_else(|| {
        AnseoError::Config(format!(
            "no active project matches '{}' (try `anseo project list`)",
            args.project
        ))
    })?;

    write_selection(
        &std::env::current_dir()
            .map_err(|e| AnseoError::Config(format!("could not read current directory: {e}")))?,
        row.id,
    )?;
    println!("Selected project '{}' ({})", row.name, row.id);
    Ok(())
}

// ---- shred ---------------------------------------------------------------

/// `anseo project shred` (Story 40.4, AC-3) — crypto-shred the project's
/// benchmark KEK.
///
/// This is the operator-facing "right to erasure" lever for a whole project's
/// benchmark footprint, ingested or native alike. Destroying the single
/// per-project KEK (Story 39.1) makes every wrapped DEK — and therefore every
/// benchmark contribution this project ever sealed, INCLUDING those sealed from
/// `POST /v1/ingest/run` (Story 40.4) — permanently undecryptable. It is the
/// same `ProjectKek::destroy` mechanism `anseo benchmark optout` uses; this verb
/// exposes it directly under the project namespace so an operator can shred
/// without first reasoning about consent tiers.
///
/// Order of operations mirrors the benchmark opt-out: record the audit (opt-out)
/// event FIRST so the intent is captured even if the key-destruction backend
/// errors, then destroy the key across every SecretStore leg.
pub async fn run_shred(args: ShredArgs) -> Result<(), AnseoError> {
    let storage = connect_storage().await?;
    let cwd = std::env::current_dir()
        .map_err(|e| AnseoError::Config(format!("could not read current directory: {e}")))?;
    let project_id = resolve_project_id(&storage, &cwd, args.project.as_deref()).await?;
    let project_str = project_id.to_string();

    eprintln!("⚠  IRREVERSIBLE DESTRUCTIVE ACTION — benchmark key crypto-shred");
    eprintln!(
        "    This destroys the per-project benchmark key for `{project_str}`. Every benchmark"
    );
    eprintln!(
        "    contribution this project ever sealed — native AND ingested (POST /v1/ingest/run)"
    );
    eprintln!("    — becomes permanently undecryptable. There is no recovery.");

    if !args.yes {
        print!("To confirm, type the project id `{project_str}` exactly: ");
        io::stdout().flush().ok();
        let mut answer = String::new();
        io::stdin()
            .lock()
            .read_line(&mut answer)
            .map_err(|e| AnseoError::Config(format!("failed to read confirmation: {e}")))?;
        if answer.trim() != project_str {
            return Err(AnseoError::Config(
                "shred cancelled — the project id was not entered exactly. Nothing was \
                 destroyed; the benchmark key and contributions are untouched. (Re-run with \
                 `--yes` to skip this prompt.)"
                    .into(),
            ));
        }
    }

    // Record the audit event FIRST (append-only opt-out on the anonymous tier),
    // so the erasure intent is durable even if key destruction surfaces an error.
    let actor = args
        .actor
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "cli".to_string());
    let repo = BenchmarkConsentRepo::new(storage.pool());
    let id = repo
        .record_optout(
            project_id,
            TERMS_VERSION,
            Some(&actor),
            args.note.as_deref(),
        )
        .await
        .map_err(|e| AnseoError::Config(format!("failed to record shred audit event: {e}")))?;

    // CRYPTO-SHRED: destroy the per-project KEK across every SecretStore leg.
    // Idempotent — a project that never sealed a contribution simply has no KEK,
    // and that is still a successful, complete shred.
    let store = anseo_core::default_chain();
    ProjectKek::destroy(&store, &project_str).map_err(|e| {
        AnseoError::Config(format!(
            "shred audit recorded (event id {id}) but crypto-shred of the benchmark key FAILED: \
             {e}. The contributions are NOT yet cryptographically erased. Resolve the \
             secret-store backend error and re-run `anseo project shred` to complete the erasure."
        ))
    })?;

    println!(
        "✓ Crypto-shredded benchmark key for project `{project_str}` (audit event id {id}, terms \
         version {TERMS_VERSION}, at {}).",
        Utc::now().to_rfc3339()
    );
    println!(
        "  Every benchmark contribution this project sealed — native and ingested — is now \
         permanently undecryptable."
    );
    Ok(())
}

// ---- shared precedence resolver -----------------------------------------

/// Resolve the active [`ProjectId`] for a CLI verb following ADR-004.
///
/// `flag` is the value of the global `--project <id|name>` flag (if any).
/// `working_dir` anchors the `.anseo/selected-project` marker and the
/// `anseo.yaml` lookup. `storage` is needed to translate a name → id, honor
/// the `use` selection, and fall back to a legacy sole project.
pub async fn resolve_project_id(
    storage: &Storage,
    working_dir: &std::path::Path,
    flag: Option<&str>,
) -> Result<ProjectId, AnseoError> {
    // 1. explicit `--project` flag wins.
    if let Some(sel) = flag {
        let projects = storage.projects().list_projects().await.map_err(internal)?;
        return match_project(&projects, sel).map(|r| r.id).ok_or_else(|| {
            AnseoError::Config(format!(
                "--project '{sel}' did not match any active project"
            ))
        });
    }

    // 2a. `anseo project use` selection marker for this working dir.
    if let Some(id) = read_selection(working_dir)? {
        // Validate the marker still points at a live project; a stale marker
        // (project archived/purged) must fail loudly rather than silently fall
        // through to a different project.
        if storage
            .projects()
            .get_project(id)
            .await
            .map_err(internal)?
            .is_some()
        {
            return Ok(id);
        }
        return Err(AnseoError::Config(format!(
            "selected project {id} (.anseo/selected-project) no longer exists; \
             re-run `anseo project use`"
        )));
    }

    // 2b. working-dir `anseo.yaml` brand.
    let yaml_path = working_dir.join("anseo.yaml");
    if yaml_path.exists() {
        let yaml = std::fs::read_to_string(&yaml_path).map_err(|e| {
            AnseoError::Config(format!("could not read {}: {e}", yaml_path.display()))
        })?;
        let config = Config::from_yaml_str(&yaml).map_err(|e| {
            AnseoError::Config(format!("could not parse {}: {e}", yaml_path.display()))
        })?;
        return Ok(config.project_id());
    }

    // 3. legacy sole active project.
    let projects = storage.projects().list_projects().await.map_err(internal)?;
    if projects.len() == 1 {
        return Ok(projects[0].id);
    }

    // 4. nothing resolved.
    Err(AnseoError::Config(
        "no project selected: pass --project <id|name>, run `anseo project use`, \
         or work in a directory with an anseo.yaml"
            .into(),
    ))
}

/// Resolve a project for a verb that has already loaded its `anseo.yaml`
/// into a [`Config`], honoring the same ADR-004 chain as [`resolve_project_id`]
/// but using the in-hand config as the working-dir tier (no second YAML read).
///
/// Precedence: explicit `--project` flag > `anseo project use` marker (current
/// dir) > the loaded `config`'s brand > legacy sole active project.
pub async fn resolve_with_config(
    storage: &Storage,
    config: &Config,
    flag: Option<&str>,
) -> Result<ProjectId, AnseoError> {
    if let Some(sel) = flag {
        let projects = storage.projects().list_projects().await.map_err(internal)?;
        return match_project(&projects, sel).map(|r| r.id).ok_or_else(|| {
            AnseoError::Config(format!(
                "--project '{sel}' did not match any active project"
            ))
        });
    }

    let cwd = std::env::current_dir()
        .map_err(|e| AnseoError::Config(format!("could not read current directory: {e}")))?;
    if let Some(id) = read_selection(&cwd)? {
        if storage
            .projects()
            .get_project(id)
            .await
            .map_err(internal)?
            .is_some()
        {
            return Ok(id);
        }
        return Err(AnseoError::Config(format!(
            "selected project {id} (.anseo/selected-project) no longer exists; \
             re-run `anseo project use`"
        )));
    }

    Ok(config.project_id())
}

// ---- helpers ------------------------------------------------------------

/// Match a `--project` / `use` selector against the project list by exact id
/// (ULID) first, then by exact brand name (case-insensitive, matching the
/// brand-name canonicalization used to derive ids).
fn match_project<'a>(projects: &'a [ProjectRow], selector: &str) -> Option<&'a ProjectRow> {
    if let Ok(id) = selector.parse::<ProjectId>() {
        if let Some(row) = projects.iter().find(|p| p.id == id) {
            return Some(row);
        }
    }
    projects
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(selector))
}

/// `.anseo/selected-project`, or the pre-rename marker when only that exists.
fn marker_path(working_dir: &std::path::Path) -> std::path::PathBuf {
    anseo_core::legacy_compat::marker_dir_under(working_dir, MARKER_FILE).join(MARKER_FILE)
}

fn write_selection(working_dir: &std::path::Path, id: ProjectId) -> Result<(), AnseoError> {
    let path = marker_path(working_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            AnseoError::Config(format!("could not create {}: {e}", parent.display()))
        })?;
    }
    std::fs::write(&path, format!("{id}\n"))
        .map_err(|e| AnseoError::Config(format!("could not write {}: {e}", path.display())))?;
    Ok(())
}

/// Read the persisted selection for `working_dir`, if any. A missing marker is
/// `Ok(None)`; a present-but-garbage marker is a clean config error.
fn read_selection(working_dir: &std::path::Path) -> Result<Option<ProjectId>, AnseoError> {
    let path = marker_path(working_dir);
    match std::fs::read_to_string(&path) {
        Ok(s) => {
            let trimmed = s.trim();
            let id = trimmed.parse::<ProjectId>().map_err(|_| {
                AnseoError::Config(format!(
                    "{} holds an invalid project id ('{trimmed}')",
                    path.display()
                ))
            })?;
            Ok(Some(id))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(AnseoError::Config(format!(
            "could not read {}: {e}",
            path.display()
        ))),
    }
}

async fn connect_storage() -> Result<Storage, AnseoError> {
    let url = std::env::var("DATABASE_URL")
        .map_err(|_| AnseoError::Config("DATABASE_URL is required for `anseo project`".into()))?;
    let storage = Storage::connect(&url)
        .await
        .map_err(|e| crate::redact::database_connect_error(&e, &url))?;
    storage
        .migrate()
        .await
        .map_err(|e| AnseoError::Internal(anyhow::anyhow!(e)))?;
    Ok(storage)
}

fn internal(e: anseo_storage::Error) -> AnseoError {
    AnseoError::Internal(anyhow::anyhow!(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn row(name: &str) -> ProjectRow {
        let id = project_id_for_name(name);
        ProjectRow {
            id,
            name: name.to_string(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn match_by_name_is_case_insensitive() {
        let projects = vec![row("Sunski"), row("Acme")];
        let found = match_project(&projects, "sunski").unwrap();
        assert_eq!(found.name, "Sunski");
    }

    #[test]
    fn match_by_id_wins() {
        let projects = vec![row("Sunski"), row("Acme")];
        let id = project_id_for_name("Acme");
        let found = match_project(&projects, &id.to_string()).unwrap();
        assert_eq!(found.name, "Acme");
    }

    #[test]
    fn match_unknown_is_none() {
        let projects = vec![row("Sunski")];
        assert!(match_project(&projects, "nope").is_none());
    }

    #[test]
    fn selection_roundtrips_through_marker() {
        let dir = TempDir::new().unwrap();
        let id = project_id_for_name("Sunski");
        write_selection(dir.path(), id).unwrap();
        let read = read_selection(dir.path()).unwrap();
        assert_eq!(read, Some(id));
    }

    #[test]
    fn pre_rename_marker_is_read_and_updated_in_place() {
        let dir = TempDir::new().unwrap();
        let old = dir
            .path()
            .join(anseo_core::legacy_compat::LEGACY_MARKER_DIR)
            .join(MARKER_FILE);
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        let sunski = project_id_for_name("Sunski");
        std::fs::write(&old, format!("{sunski}\n")).unwrap();
        assert_eq!(read_selection(dir.path()).unwrap(), Some(sunski));

        let acme = project_id_for_name("Acme");
        write_selection(dir.path(), acme).unwrap();
        assert_eq!(read_selection(dir.path()).unwrap(), Some(acme));
        assert!(!dir.path().join(".anseo").exists());
    }

    #[test]
    fn missing_marker_reads_none() {
        let dir = TempDir::new().unwrap();
        assert_eq!(read_selection(dir.path()).unwrap(), None);
    }

    #[test]
    fn garbage_marker_is_config_error() {
        let dir = TempDir::new().unwrap();
        let path = marker_path(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not-a-ulid\n").unwrap();
        assert!(read_selection(dir.path()).is_err());
    }
}
