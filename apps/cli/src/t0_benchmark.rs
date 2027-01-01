//! Tier 0 first benchmark, run at the end of `anseo init` (Story 37.13).
//!
//! Tier 0 has no server and no web onboarding, so `anseo init` itself takes
//! the project to a first real result:
//!
//! 1. Make sure the project has a brand. If `anseo.yaml` still holds the
//!    scaffold's placeholder and a person is at the terminal, ask for the
//!    brand name and write it to `anseo.yaml` *before* anything is stored:
//!    the project id, under which provider keys are kept, is derived from
//!    the brand name.
//! 2. Make sure there is a real question to ask. If every prompt still has the
//!    scaffold's example text and a person is at the terminal, ask for a
//!    first question and write it to `anseo.yaml` in place of the first one.
//! 3. Make sure a provider key exists. Without one, ask for it on an
//!    interactive terminal ([`KeyPrompter`]) and store it in the secret chain
//!    `anseo login` uses; otherwise fail and name the environment variables.
//! 4. Run every (prompt × provider) cell through
//!    [`crate::commands::run::run_matrix`], the run path of `anseo prompt run`.
//! 5. Store the records through the same persistence path when a database URL
//!    is given. Each record keeps the `source` its provider gave it
//!    (Story 37.15): this module never sets or overrides it.
//! 6. Derive and show the [`Verdict`].
//!
//! # Placeholder text is never sent
//!
//! No provider is called with the scaffold's own text, on a terminal or not
//! ([`refuse_placeholder_text`]):
//!
//! - The brand is the scaffold's placeholder, or no prompt is a real one (every
//!   prompt still has the example text): the benchmark is refused.
//! - The brand is real and at least one prompt is real: the real prompts run.
//!   Prompts that still have the example text are left out: they are not sent,
//!   not stored and in no figure. The verdict names them (`Left out:`, and
//!   `placeholder_prompts` in the JSON object).
//!
//! On a terminal the questions above come first, so there is nothing left to
//! refuse. Without one, `anseo init` refuses before it reads a key or opens
//! the database.
//!
//! # Which providers run
//!
//! The providers declared under `providers:` in `anseo.yaml`. A project that
//! declares none (the scaffold does not) is benchmarked against every
//! first-class provider that has a key of its own, each with its default
//! model. A key counts as configured when at least one provider of that set
//! can be given a client.
//!
//! `anseo prompt run` reads only `anseo.yaml`, so in that second case the
//! providers used here are also written to the file: without asking when the
//! key was typed in this run, after a yes/no question when a person is at the
//! terminal. Without a terminal, or with `--yes`, the file is left alone and
//! the block to add is printed. A file that declares providers is never
//! changed.
//!
//! # Secrets
//!
//! The API key is never written to either output stream, to an error or to
//! the JSON document. Failed cells are reported by error *kind* only, because
//! a provider's error message can echo the upstream response body.
//!
//! # Seams
//!
//! Terminal input, the secret store, the provider clients and the two output
//! streams are passed in ([`Deps`]). Production wires the real ones in
//! [`run_blocking`]; tests pass a scripted prompter, an in-memory store and
//! real provider adapters pointed at a loopback stub.

use std::collections::BTreeMap;
use std::io::{BufRead as _, Write};
use std::path::Path;

use anseo_core::config::{project_id_for_name, DEFAULT_PROVIDER_TIMEOUT_SECONDS};
use anseo_core::{
    default_chain, provider_secret_key, Config, OpenGeoError, ProviderConfig, ProviderErrorKind,
    ProviderName, Secret, SecretStore,
};
use anseo_providers::registry::{env_var_for, resolve_provider_secret};
use anseo_providers::{OrchestratorFilter, PromptRunStatus, ProviderRegistry};

use crate::commands::run;
use crate::config_edit;
use crate::scaffold::{is_example_prompt_text, PLACEHOLDER_BRAND as SCAFFOLD_BRAND};
use crate::verdict::{Provenance, Verdict};

/// How many times a prompt is repeated after an entry that cannot be used.
const MAX_ATTEMPTS: usize = 3;

/// Whether `config` still carries the scaffold's brand. Compared the way
/// project ids are derived, so case and surrounding spaces do not matter.
fn is_placeholder_brand(config: &Config) -> bool {
    is_placeholder_name(&config.brand.name)
}

fn is_placeholder_name(name: &str) -> bool {
    project_id_for_name(name) == project_id_for_name(SCAFFOLD_BRAND)
}

/// The names of the prompts of `config` that still have the scaffold's
/// example text, in declaration order.
fn example_prompts(config: &Config) -> Vec<String> {
    config
        .prompts
        .iter()
        .filter(|p| is_example_prompt_text(&p.text))
        .map(|p| p.name.clone())
        .collect()
}

/// `` prompt `a` `` or `` prompts `a`, `b` ``.
fn prompt_subject(names: &[String]) -> String {
    let list = names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() == 1 {
        format!("prompt {list}")
    } else {
        format!("prompts {list}")
    }
}

/// Refuse a configuration that leaves only the scaffold's own text to
/// measure: the brand is the placeholder, or every prompt still has the
/// example text. Reads nothing but `config`: no key, no network, no database.
///
/// A configuration without any prompt is refused here only for its brand;
/// [`run_first_benchmark`] has an error of its own for the missing prompts.
///
/// The message is the whole way to a working run, in the order that works:
/// the file first, then the key (a stored key belongs to the brand name the
/// file holds when it is stored), then `anseo init` again.
pub fn refuse_placeholder_text(config: &Config) -> Result<(), Failure> {
    let brand = is_placeholder_brand(config);
    let examples = example_prompts(config);
    let only_examples = !examples.is_empty() && examples.len() == config.prompts.len();
    if !brand && !only_examples {
        return Ok(());
    }

    let subject = prompt_subject(&examples);
    let mut found = Vec::new();
    let mut edits = Vec::new();
    if brand {
        found.push(format!(
            "brand.name is still the scaffold's placeholder \"{SCAFFOLD_BRAND}\""
        ));
        edits.push("set brand.name to your brand".to_string());
    }
    if only_examples {
        let have = if examples.len() == 1 { "has" } else { "have" };
        found.push(format!(
            "{subject} still {have} the scaffold's example text"
        ));
        edits.push(format!(
            "replace the example text of {subject} with a question your customers would ask"
        ));
    } else if config.prompts.is_empty() {
        edits.push("add a prompt".to_string());
    }

    let candidates = key_candidates(config);
    let key_step = if candidates.is_empty() {
        String::new()
    } else {
        let stored_key = if brand {
            " A stored key belongs to the brand name: store it after you set brand.name, and \
             store it again if you stored it before."
        } else {
            ""
        };
        format!(
            " Then, if no provider key is configured yet, set {}.{stored_key}",
            key_choices(&candidates)
        )
    };
    let error = OpenGeoError::Config(format!(
        "the first benchmark did not run: {}, and placeholder text is never sent to a provider. \
         First {} in anseo.yaml.{key_step} Then run `anseo init` again. Or pass \
         --skip-benchmark to finish without a benchmark.",
        found.join(" and "),
        edits.join(" and ")
    ));
    let mut extra = key_json(&candidates);
    extra.insert("placeholder_brand".into(), brand.into());
    extra.insert("placeholder_prompts".into(), serde_json::json!(examples));
    let json = error_json("placeholder_text", &error, extra);
    Err(Failure { error, json })
}

/// A failed `anseo init`: the error that sets the exit code and the message
/// on stderr, plus the single JSON object `--json` prints on stdout.
#[derive(Debug)]
pub struct Failure {
    pub error: OpenGeoError,
    pub json: serde_json::Value,
}

impl Failure {
    fn new(kind: &str, error: OpenGeoError) -> Self {
        let json = error_json(kind, &error, serde_json::Map::new());
        Self { error, json }
    }
}

impl From<OpenGeoError> for Failure {
    fn from(error: OpenGeoError) -> Self {
        let kind = match &error {
            OpenGeoError::Provider { .. } => "provider",
            OpenGeoError::Config(_) => "config",
            OpenGeoError::Data(_) => "data",
            OpenGeoError::Auth(_) => "auth",
            OpenGeoError::VisibilityCheckFailed(_) | OpenGeoError::SuiteCheckFailed(_) => {
                "check_failed"
            }
            OpenGeoError::Internal(_) => "internal",
        };
        Self::new(kind, error)
    }
}

/// `{"status":"error","error":{"kind","exit_code","message",…}}`.
fn error_json(
    kind: &str,
    error: &OpenGeoError,
    extra: serde_json::Map<String, serde_json::Value>,
) -> serde_json::Value {
    let mut body = serde_json::Map::new();
    body.insert("kind".into(), kind.into());
    body.insert("exit_code".into(), error.exit_code().as_i32().into());
    body.insert("message".into(), error.to_string().into());
    body.extend(extra);
    serde_json::json!({ "status": "error", "error": body })
}

/// Why `anseo init` ended without a benchmark, by design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Tier 0 with `--skip-benchmark`.
    SkipBenchmark,
    /// Tier 1 or 2: the first result comes from the web onboarding.
    TierHasWebOnboarding,
}

impl SkipReason {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            SkipReason::SkipBenchmark => "skip_benchmark",
            SkipReason::TierHasWebOnboarding => "tier_has_web_onboarding",
        }
    }

    /// What is left to do, in order. Every entry holds for a fresh scaffold:
    /// `anseo prompt run` has nothing to run until `anseo.yaml` declares a
    /// provider, and a key stored with `anseo login` belongs to the brand
    /// the file holds at that moment.
    pub fn next_steps(self) -> &'static [&'static str] {
        match self {
            SkipReason::SkipBenchmark => &[
                "set brand, prompts and providers in anseo.yaml",
                "anseo login <provider>",
                "anseo prompt run",
            ],
            SkipReason::TierHasWebOnboarding => {
                &["finish the setup in the web onboarding (URL and code are on stderr)"]
            }
        }
    }
}

/// The JSON object for a run that ended without a benchmark, by design.
pub fn skipped_json(tier: u8, reason: SkipReason) -> serde_json::Value {
    serde_json::json!({
        "status": "skipped",
        "tier": tier,
        "reason": reason.as_wire_str(),
        "next_steps": reason.next_steps(),
    })
}

/// Terminal interaction of the first benchmark (AC1).
pub trait KeyPrompter {
    /// Ask for the brand name that replaces the scaffold's placeholder.
    fn read_brand_name(&mut self) -> Result<String, OpenGeoError>;
    /// Ask for a first question that replaces the scaffold's example prompt.
    fn read_prompt_text(&mut self) -> Result<String, OpenGeoError>;
    /// Ask which of `candidates` to use.
    fn choose_provider(
        &mut self,
        candidates: &[ProviderName],
    ) -> Result<ProviderName, OpenGeoError>;
    /// Ask for the API key of `provider`. The input must not be echoed.
    fn read_api_key(&mut self, provider: &ProviderName) -> Result<String, OpenGeoError>;
    /// Ask whether `providers` may be written to the empty `providers:` list
    /// of `anseo.yaml`.
    fn confirm_add_providers(&mut self, providers: &[ProviderName]) -> Result<bool, OpenGeoError>;
}

/// The real terminal. The brand, prompt, provider and providers questions go to
/// stderr and are answered on stdin. The key is asked for and read by
/// `rpassword`, on the terminal itself and without echo. Nothing goes to
/// stdout.
pub struct TerminalPrompter;

impl TerminalPrompter {
    /// Write `question` to stderr and read one line. `None` when the input
    /// is closed.
    fn ask(question: &str) -> Result<Option<String>, OpenGeoError> {
        eprint!("{question}");
        std::io::stderr()
            .flush()
            .map_err(|e| OpenGeoError::Config(format!("failed to write the prompt: {e}")))?;
        let mut line = String::new();
        let read = std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| OpenGeoError::Config(format!("failed to read the answer: {e}")))?;
        Ok((read > 0).then_some(line))
    }
}

impl KeyPrompter for TerminalPrompter {
    fn read_brand_name(&mut self) -> Result<String, OpenGeoError> {
        Self::ask(&format!(
            "anseo.yaml still has the placeholder brand \"{SCAFFOLD_BRAND}\".\n\
             Brand name to benchmark: "
        ))?
        .ok_or_else(|| OpenGeoError::Config("input closed before a brand name was entered".into()))
    }

    fn read_prompt_text(&mut self) -> Result<String, OpenGeoError> {
        Self::ask(
            "anseo.yaml still has the scaffold's example prompt, which is not a real question.\n\
             A question your customers would ask an AI assistant\n\
             (for example: What are the best vector databases for RAG?): ",
        )?
        .ok_or_else(|| OpenGeoError::Config("input closed before a question was entered".into()))
    }

    fn choose_provider(
        &mut self,
        candidates: &[ProviderName],
    ) -> Result<ProviderName, OpenGeoError> {
        eprintln!("No provider API key is configured. Which provider do you want to use?");
        for (idx, provider) in candidates.iter().enumerate() {
            eprintln!("  {}) {provider}", idx + 1);
        }
        loop {
            let Some(line) = Self::ask("Provider [1]: ")? else {
                return Err(OpenGeoError::Auth(
                    "input closed before a provider was chosen".into(),
                ));
            };
            match parse_provider_choice(&line, candidates) {
                Some(provider) => return Ok(provider),
                None => eprintln!(
                    "Type a number from 1 to {}, or a provider name.",
                    candidates.len()
                ),
            }
        }
    }

    fn read_api_key(&mut self, provider: &ProviderName) -> Result<String, OpenGeoError> {
        rpassword::prompt_password(format!("API key for `{provider}` (input hidden): "))
            .map_err(|e| OpenGeoError::Auth(format!("failed to read the API key: {e}")))
    }

    fn confirm_add_providers(&mut self, providers: &[ProviderName]) -> Result<bool, OpenGeoError> {
        let question = format!(
            "anseo.yaml declares no provider, so `anseo prompt run` would have nothing to run.\n\
             Add {} to anseo.yaml? [Y/n]: ",
            name_list(providers)
        );
        loop {
            // A closed input is not a yes: the file stays as it is.
            let Some(line) = Self::ask(&question)? else {
                return Ok(false);
            };
            match parse_yes_no(&line) {
                Some(answer) => return Ok(answer),
                None => eprintln!("Type y or n."),
            }
        }
    }
}

/// Interpret one line typed at a `[Y/n]` question: empty accepts.
pub fn parse_yes_no(input: &str) -> Option<bool> {
    match input.trim().to_ascii_lowercase().as_str() {
        "" | "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// `openai, anthropic`.
fn name_list(providers: &[ProviderName]) -> String {
    providers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Interpret one line typed at the provider prompt: empty accepts the first
/// candidate, a number picks by position (1-based), a name picks by wire name
/// (case-insensitive). `None` for anything else.
pub fn parse_provider_choice(input: &str, candidates: &[ProviderName]) -> Option<ProviderName> {
    let input = input.trim();
    if input.is_empty() {
        return candidates.first().cloned();
    }
    if let Ok(position) = input.parse::<usize>() {
        return position
            .checked_sub(1)
            .and_then(|idx| candidates.get(idx))
            .cloned();
    }
    candidates
        .iter()
        .find(|c| c.as_wire_str().eq_ignore_ascii_case(input))
        .cloned()
}

/// Where provider clients come from.
pub trait ProviderSource {
    /// A client for every provider that has a key: the registry
    /// `anseo prompt run` builds for `config`.
    fn registry(&self, config: &Config) -> Result<ProviderRegistry, OpenGeoError>;
    /// The first-class providers that hold a key of their own for this
    /// project (environment variable or secret store), in canonical order.
    fn providers_with_key(&self, config: &Config) -> Result<Vec<ProviderName>, OpenGeoError>;
}

/// Production source: the environment and the default secret chain.
pub struct LiveProviders;

impl ProviderSource for LiveProviders {
    fn registry(&self, config: &Config) -> Result<ProviderRegistry, OpenGeoError> {
        run::build_real_registry(config)
    }

    fn providers_with_key(&self, config: &Config) -> Result<Vec<ProviderName>, OpenGeoError> {
        let project_id = config.project_id().to_string();
        let mut keyed = Vec::new();
        for provider in first_class_providers() {
            if resolve_provider_secret(&provider, &project_id)
                .map_err(|e| OpenGeoError::Auth(e.to_string()))?
                .is_some()
            {
                keyed.push(provider);
            }
        }
        Ok(keyed)
    }
}

/// Every provider `anseo login` accepts, in canonical order.
pub fn first_class_providers() -> Vec<ProviderName> {
    ProviderName::all_wire_names()
        .iter()
        .filter_map(|name| ProviderName::parse(name))
        .collect()
}

pub struct BenchmarkOptions<'a> {
    /// `--json`: the caller prints the returned object; nothing is written to
    /// `Deps::out`.
    pub json: bool,
    /// A person is at the terminal and `--yes` was not given.
    pub interactive: bool,
    /// `DATABASE_URL`, when set.
    pub database_url: Option<&'a str>,
    /// The `anseo.yaml` the configuration was read from. Written only for
    /// the three edits `anseo init` makes on a terminal (brand, first
    /// question, providers).
    pub config_path: &'a Path,
}

pub struct Deps<'a> {
    pub providers: &'a dyn ProviderSource,
    pub secrets: &'a dyn SecretStore,
    pub prompter: &'a mut dyn KeyPrompter,
    /// Standard output: the human verdict, and nothing else.
    pub out: &'a mut dyn Write,
    /// Standard error: progress, warnings, next steps.
    pub err: &'a mut dyn Write,
}

/// Production wiring of [`run_first_benchmark`] for the synchronous
/// `anseo init`: real terminal, default secret chain, real providers.
pub fn run_blocking(
    config: &Config,
    options: BenchmarkOptions<'_>,
) -> Result<serde_json::Value, Failure> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| OpenGeoError::Internal(anyhow::anyhow!("tokio runtime: {e}")))?;
    let secrets = default_chain();
    let mut prompter = TerminalPrompter;
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    runtime.block_on(run_first_benchmark(
        config,
        options,
        Deps {
            providers: &LiveProviders,
            secrets: &secrets,
            prompter: &mut prompter,
            out: &mut out,
            err: &mut err,
        },
    ))
}

/// What this run changed, or could not change, in `anseo.yaml`.
#[derive(Debug, Default)]
struct ConfigChanges {
    /// `brand.name` was written.
    brand_written: bool,
    /// Prompts whose example text was replaced by the question typed here.
    prompts_written: Vec<String>,
    /// Providers written to the empty `providers:` list.
    providers_added: Vec<ProviderName>,
    /// Providers benchmarked from their key alone and still missing from the
    /// file: `anseo prompt run` will not use them until they are added.
    providers_to_add: Vec<ProviderName>,
}

impl ConfigChanges {
    fn to_json(&self) -> serde_json::Value {
        let wire = |providers: &[ProviderName]| -> Vec<String> {
            providers
                .iter()
                .map(|p| p.as_wire_str().to_string())
                .collect()
        };
        serde_json::json!({
            "brand_written": self.brand_written,
            "prompts_written": self.prompts_written,
            "providers_added": wire(&self.providers_added),
            "providers_to_add": wire(&self.providers_to_add),
        })
    }
}

/// Run the first benchmark of `config`, the configuration read from
/// `options.config_path`, and show its verdict.
///
/// `Ok` carries the JSON verdict object: at least one cell succeeded and, if
/// a database URL was given, the runs were stored. `Err` carries the exit
/// error and the JSON object to print instead: the same verdict object when
/// cells ran (none succeeded, or storing failed), an error object otherwise.
pub async fn run_first_benchmark(
    config: &Config,
    options: BenchmarkOptions<'_>,
    deps: Deps<'_>,
) -> Result<serde_json::Value, Failure> {
    let Deps {
        providers,
        secrets,
        prompter,
        out,
        err,
    } = deps;

    if config.prompts.is_empty() {
        return Err(Failure::new(
            "no_prompts",
            OpenGeoError::Config(
                "anseo.yaml declares no prompts, so there is nothing to benchmark. Add one \
                 with `anseo prompt add`, or pass --skip-benchmark."
                    .into(),
            ),
        ));
    }

    let config_file = options.config_path.display();
    let mut changes = ConfigChanges::default();

    // ── Brand first: the project id, and with it the place a key is stored,
    //    comes from the brand name. ────────────────────────────────────────
    let mut config = config.clone();
    if is_placeholder_brand(&config) && options.interactive {
        let name = collect_brand(prompter, err)?;
        let placeholder_project = config.project_id().to_string();
        let edited = config_edit::set_brand_name(options.config_path, &name)?;
        config = edited.config;
        changes.brand_written = true;
        note(
            err,
            &format!(
                "Wrote brand.name = \"{name}\" to {config_file}.{}",
                comments_lost_note(edited.comments_kept)
            ),
        );
        move_project_keys(
            &placeholder_project,
            &config.project_id().to_string(),
            secrets,
            err,
        );
    }

    // ── A real question: the scaffold's example prompt is an instruction to
    //    the user, and its answer says nothing about the brand. Asked only
    //    when the file has no real prompt yet. ─────────────────────────────
    if options.interactive {
        let examples = example_prompts(&config);
        let only_examples = examples.len() == config.prompts.len();
        if let Some(prompt_name) = examples.into_iter().next().filter(|_| only_examples) {
            let text = collect_prompt(prompter, err)?;
            let edited = config_edit::set_prompt_text(options.config_path, &prompt_name, &text)?;
            config = edited.config;
            note(
                err,
                &format!(
                    "Wrote your question as the text of prompt `{prompt_name}` in \
                     {config_file}.{}",
                    comments_lost_note(edited.comments_kept)
                ),
            );
            changes.prompts_written.push(prompt_name);
        }
    }

    // ── From here on there is no placeholder text: refused, or left out. ──
    refuse_placeholder_text(&config)?;
    let left_out = example_prompts(&config);
    config.prompts.retain(|p| !is_example_prompt_text(&p.text));
    let config = config;
    if !left_out.is_empty() {
        let (have, were, them) = if left_out.len() == 1 {
            ("has", "was", "it")
        } else {
            ("have", "were", "them")
        };
        note(
            err,
            &format!(
                "Note: {} still {have} the scaffold's example text and {were} left out: this \
                 benchmark covers only your own prompts. Replace the text with a real question \
                 in {config_file}, or delete {them}. `anseo prompt run` does not leave {them} \
                 out: it sends every prompt in the file.",
                prompt_subject(&left_out)
            ),
        );
    }

    // ── Key ───────────────────────────────────────────────────────────────
    let mut key_typed = false;
    let (effective, registry) = match probe(&config, providers)? {
        Probe::Ready { config, registry } => (*config, registry),
        Probe::NeedsKey(candidates) => {
            if !options.interactive {
                return Err(no_key_failure(&candidates, &config, secrets));
            }
            let project_id = config.project_id().to_string();
            let chosen = collect_key(&candidates, &project_id, prompter, secrets, err)?;
            key_typed = true;
            match probe(&config, providers)? {
                Probe::Ready { config, registry } if registry.contains_key(&chosen) => {
                    (*config, registry)
                }
                _ => {
                    return Err(OpenGeoError::Auth(format!(
                        "the `{chosen}` API key was stored but could not be read back; \
                         set {} and run `anseo init` again",
                        env_var_for(&chosen)
                    ))
                    .into())
                }
            }
        }
    };

    // ── `providers:`, which is all `anseo prompt run` reads ───────────────
    if config.providers.is_empty() {
        let benchmarked: Vec<ProviderName> =
            effective.providers.iter().map(|p| p.name.clone()).collect();
        let names = name_list(&benchmarked);
        // The user who just typed a key for a provider has chosen it; anyone
        // else at a terminal is asked; a script's file is not touched.
        let write =
            key_typed || (options.interactive && prompter.confirm_add_providers(&benchmarked)?);
        let written = write
            && match config_edit::add_providers(options.config_path, &benchmarked) {
                Ok(edited) => {
                    note(
                        err,
                        &format!(
                            "Added {names} to `providers:` in {config_file}, so `anseo prompt \
                             run` uses the same provider(s).{}",
                            comments_lost_note(edited.comments_kept)
                        ),
                    );
                    true
                }
                Err(e) => {
                    note(err, &format!("Warning: {config_file} was not updated: {e}"));
                    false
                }
            };
        if written {
            changes.providers_added = benchmarked;
        } else {
            note(
                err,
                &format!(
                    "Note: {config_file} declares no provider. This benchmark uses every \
                     provider that has a key ({names}), but `anseo prompt run` reads only \
                     anseo.yaml and would have nothing to run. To change that, replace the \
                     empty `providers:` list in anseo.yaml with:\n\n{}",
                    config_edit::providers_block(&benchmarked)
                ),
            );
            changes.providers_to_add = benchmarked;
        }
    }
    let config = &effective;

    let provider_names: Vec<ProviderName> =
        config.providers.iter().map(|p| p.name.clone()).collect();
    note(
        err,
        &format!(
            "Running the first benchmark for {}: {} prompt(s) on {}...",
            config.brand.name,
            config.prompts.len(),
            name_list(&provider_names)
        ),
    );

    let records = run::run_matrix(config, registry, OrchestratorFilter::default()).await;
    let verdict = Verdict::derive(config, &records);

    let source_label = verdict.provenance.map_or("live", Provenance::as_wire_str);
    let mut storage_error = None;
    let (storage_status, stored_runs, storage_line) = match options.database_url {
        None => (
            "not_configured",
            0,
            "  Stored:      no: DATABASE_URL is not set, so this result was not saved".to_string(),
        ),
        Some(url) => match run::persist_to_database(url, config, &records).await {
            Ok(n) => (
                "stored",
                n,
                format!("  Stored:      {n} run(s) in prompt_runs (source = {source_label})"),
            ),
            Err(e) => {
                storage_error = Some(e);
                (
                    "failed",
                    0,
                    "  Stored:      no: writing to the database failed".to_string(),
                )
            }
        },
    };

    let mut doc = verdict.to_json();
    doc.insert("tier".into(), 0.into());
    doc.insert("placeholder_prompts".into(), serde_json::json!(left_out));
    doc.insert(
        "storage".into(),
        serde_json::json!({ "status": storage_status, "runs": stored_runs }),
    );
    doc.insert("config".into(), changes.to_json());
    let doc = serde_json::Value::Object(doc);

    if !options.json {
        let left_out_line = if left_out.is_empty() {
            String::new()
        } else {
            format!(
                "\n  Left out:    {} (the scaffold's example text, not sent)",
                prompt_subject(&left_out)
            )
        };
        writeln!(
            out,
            "{}\n{storage_line}{left_out_line}",
            verdict.render_human()
        )
        .and_then(|()| out.flush())
        .map_err(|e| OpenGeoError::Internal(anyhow::anyhow!("writing the verdict: {e}")))?;
    }

    let failure_summary = summarize_failures(&records);
    if verdict.cells.failed > 0 {
        note(
            err,
            &format!(
                "Warning: {} of {} cells failed ({failure_summary}). Failed cells are left out \
                 of the percentages.",
                verdict.cells.failed, verdict.cells.total
            ),
        );
    }

    if verdict.cells.succeeded == 0 {
        let kind = records
            .iter()
            .find(|r| r.status == PromptRunStatus::Failed)
            .and_then(|r| r.error_kind)
            .unwrap_or(ProviderErrorKind::NetworkError);
        return Err(Failure {
            error: OpenGeoError::Provider {
                kind,
                message: format!(
                    "the first benchmark produced no result: 0 of {} cells succeeded \
                     ({failure_summary}). Check the provider key and model, then run \
                     `anseo init` again",
                    verdict.cells.total
                ),
            },
            json: doc,
        });
    }
    if let Some(error) = storage_error {
        return Err(Failure { error, json: doc });
    }

    let report = if storage_status == "stored" {
        " `anseo report generate` summarizes the stored runs."
    } else {
        ""
    };
    let add_providers = !changes.providers_to_add.is_empty();
    let next = if !left_out.is_empty() {
        let them = if left_out.len() == 1 { "it" } else { "them" };
        let add = if add_providers {
            ", and add the `providers:` block shown above"
        } else {
            ""
        };
        format!(
            "Next, in the project directory: in anseo.yaml, replace the example text of {} or \
             delete {them}{add}; `anseo prompt run` then runs your own prompts only.{report}",
            prompt_subject(&left_out)
        )
    } else if add_providers {
        format!(
            "Next, in the project directory: add the `providers:` block shown above to \
             anseo.yaml; `anseo prompt run` then repeats the run.{report}"
        )
    } else {
        format!("Next, in the project directory: `anseo prompt run` repeats the run.{report}")
    };
    note(err, &next);
    Ok(doc)
}

/// Appended to the message about an edit of `anseo.yaml` that could not keep
/// the file's comments.
fn comments_lost_note(comments_kept: bool) -> &'static str {
    if comments_kept {
        ""
    } else {
        " The file had to be written again as a whole: its values are unchanged, but its \
         comments are gone and its layout is new."
    }
}

/// Progress and warnings are best effort: a closed stderr must not turn a
/// finished benchmark into a failure.
fn note(err: &mut dyn Write, message: &str) {
    let _ = writeln!(err, "{message}");
}

/// `provider_rate_limited ×2, provider_unauthorized ×1`, sorted by kind.
fn summarize_failures(records: &[anseo_providers::PromptRunRecord]) -> String {
    let mut by_kind: BTreeMap<&'static str, usize> = BTreeMap::new();
    for record in records {
        if record.status == PromptRunStatus::Failed {
            let kind = record.error_kind.map_or("unknown", |k| k.as_wire_str());
            *by_kind.entry(kind).or_default() += 1;
        }
    }
    by_kind
        .iter()
        .map(|(kind, count)| format!("{kind} ×{count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

enum Probe {
    /// At least one provider of the benchmark set has a client.
    Ready {
        /// `anseo.yaml`, with the keyed providers filled in when it declares
        /// none.
        config: Box<Config>,
        registry: ProviderRegistry,
    },
    /// No provider of the benchmark set has a key. Carries the providers a
    /// key can be given for.
    NeedsKey(Vec<ProviderName>),
}

fn probe(config: &Config, providers: &dyn ProviderSource) -> Result<Probe, OpenGeoError> {
    if config.providers.is_empty() {
        let keyed = providers.providers_with_key(config)?;
        if keyed.is_empty() {
            return Ok(Probe::NeedsKey(key_candidates(config)));
        }
        let mut effective = config.clone();
        effective.providers = keyed
            .into_iter()
            .map(|name| ProviderConfig {
                name,
                model: None,
                models: None,
                timeout_seconds: DEFAULT_PROVIDER_TIMEOUT_SECONDS,
            })
            .collect();
        let registry = providers.registry(&effective)?;
        return Ok(Probe::Ready {
            config: Box::new(effective),
            registry,
        });
    }

    let registry = providers.registry(config)?;
    if config
        .providers
        .iter()
        .any(|p| registry.contains_key(&p.name))
    {
        return Ok(Probe::Ready {
            config: Box::new(config.clone()),
            registry,
        });
    }
    let candidates = key_candidates(config);
    if candidates.is_empty() {
        return Err(OpenGeoError::Config(
            "anseo.yaml declares only plugin providers, which `anseo init` cannot benchmark. \
             Declare a first-class provider, or pass --skip-benchmark."
                .into(),
        ));
    }
    Ok(Probe::NeedsKey(candidates))
}

/// The providers a key can be given for: the declared ones without plugins,
/// or every first-class provider when `anseo.yaml` declares none.
fn key_candidates(config: &Config) -> Vec<ProviderName> {
    if config.providers.is_empty() {
        return first_class_providers();
    }
    config
        .providers
        .iter()
        .filter(|p| !p.name.is_plugin())
        .map(|p| p.name.clone())
        .collect()
}

/// The two ways to give a key for one of `candidates`, to follow "set": the
/// environment variable(s), or `anseo login`.
fn key_choices(candidates: &[ProviderName]) -> String {
    match candidates {
        [only] => format!("{} or run `anseo login {only}`", env_var_for(only)),
        _ => format!(
            "one of {} or run `anseo login <provider>` (one of: {})",
            candidates
                .iter()
                .map(env_var_for)
                .collect::<Vec<_>>()
                .join(", "),
            name_list(candidates)
        ),
    }
}

/// The `env_vars` and `providers` keys of an error object.
fn key_json(candidates: &[ProviderName]) -> serde_json::Map<String, serde_json::Value> {
    let env_vars: Vec<&str> = candidates.iter().map(env_var_for).collect();
    let names: Vec<String> = candidates.iter().map(ToString::to_string).collect();
    let mut keys = serde_json::Map::new();
    keys.insert("env_vars".into(), serde_json::json!(env_vars));
    keys.insert("providers".into(), serde_json::json!(names));
    keys
}

/// AC2: no key and nobody to ask. Names the environment variable of every
/// provider a key could be given for.
///
/// The brand is a real one here ([`refuse_placeholder_text`] comes first). A
/// key stored with `anseo login` is kept for the project, and the project
/// comes from `brand.name`, so the message also says when a key is still
/// stored for the placeholder project.
fn no_key_failure(
    candidates: &[ProviderName],
    config: &Config,
    secrets: &dyn SecretStore,
) -> Failure {
    let placeholder_project = project_id_for_name(SCAFFOLD_BRAND).to_string();
    let left_behind: Vec<String> = candidates
        .iter()
        .filter(|provider| {
            secrets
                .get(&provider_secret_key(
                    &placeholder_project,
                    &provider.as_wire_str(),
                ))
                .is_ok()
        })
        .map(ToString::to_string)
        .collect();
    let brand_hint = if left_behind.is_empty() {
        String::new()
    } else {
        format!(
            "A key for {} is stored for the placeholder brand \"{SCAFFOLD_BRAND}\", from an \
             `anseo login` that ran before brand.name was set. A stored key belongs to the \
             brand name, so store it again for \"{}\" with `anseo login <provider>`. ",
            left_behind.join(", "),
            config.brand.name
        )
    };
    let error = OpenGeoError::Auth(format!(
        "no provider API key is configured, so the first benchmark cannot run. {brand_hint}Set \
         {}, then run `anseo init` again. Pass --skip-benchmark to finish without a benchmark.",
        key_choices(candidates)
    ));
    let json = error_json("no_provider_key", &error, key_json(candidates));
    Failure { error, json }
}

/// Ask for the brand name until an entry can be used: not empty and not the
/// placeholder again. The caller writes it to `anseo.yaml`.
fn collect_brand(
    prompter: &mut dyn KeyPrompter,
    err: &mut dyn Write,
) -> Result<String, OpenGeoError> {
    for attempt in 1..=MAX_ATTEMPTS {
        let entered = prompter.read_brand_name()?;
        let name = entered.trim();
        if name.is_empty() {
            note(
                err,
                &format!("No brand name entered (attempt {attempt} of {MAX_ATTEMPTS})."),
            );
        } else if is_placeholder_name(name) {
            note(
                err,
                &format!(
                    "\"{SCAFFOLD_BRAND}\" is the placeholder; enter the name of your own brand \
                     (attempt {attempt} of {MAX_ATTEMPTS})."
                ),
            );
        } else {
            return Ok(name.to_string());
        }
    }
    Err(OpenGeoError::Config(
        "no brand name entered; anseo.yaml was not changed and no key was asked for. Set \
         brand.name in anseo.yaml and run `anseo init` again, or pass --skip-benchmark"
            .into(),
    ))
}

/// Ask for a first question until an entry can be used: not empty and not the
/// example text again. The caller writes it to `anseo.yaml`.
fn collect_prompt(
    prompter: &mut dyn KeyPrompter,
    err: &mut dyn Write,
) -> Result<String, OpenGeoError> {
    for attempt in 1..=MAX_ATTEMPTS {
        let entered = prompter.read_prompt_text()?;
        let text = entered.trim();
        if text.is_empty() {
            note(
                err,
                &format!("No question entered (attempt {attempt} of {MAX_ATTEMPTS})."),
            );
        } else if is_example_prompt_text(text) {
            note(
                err,
                &format!(
                    "That is the scaffold's example text; enter a question of your own \
                     (attempt {attempt} of {MAX_ATTEMPTS})."
                ),
            );
        } else {
            return Ok(text.to_string());
        }
    }
    Err(OpenGeoError::Config(
        "no question entered; the prompts in anseo.yaml were not changed and no key was asked \
         for. Replace the example prompt's text in anseo.yaml and run `anseo init` again, or \
         pass --skip-benchmark"
            .into(),
    ))
}

/// Move the provider keys stored for the placeholder project to the project
/// the brand name now gives. Such keys exist when `anseo login` ran on the
/// untouched scaffold. Without this the key would be asked for again and its
/// old entry would stay behind, unreachable.
///
/// A key the new project already has is kept: nothing is overwritten.
fn move_project_keys(from: &str, to: &str, secrets: &dyn SecretStore, err: &mut dyn Write) {
    if from == to {
        return;
    }
    for provider in first_class_providers() {
        let wire = provider.as_wire_str();
        let old_key = provider_secret_key(from, &wire);
        let new_key = provider_secret_key(to, &wire);
        let Ok(secret) = secrets.get(&old_key) else {
            continue;
        };
        if secrets.get(&new_key).is_ok() {
            continue;
        }
        match secrets.set_durable(&new_key, secret) {
            Ok(()) => {
                note(
                    err,
                    &format!(
                        "Moved the stored `{provider}` API key from the placeholder project to \
                         project `{to}`."
                    ),
                );
                if let Err(e) = secrets.remove(&old_key) {
                    note(
                        err,
                        &format!(
                            "Warning: the old `{provider}` entry of the placeholder project \
                             could not be removed: {e}"
                        ),
                    );
                }
            }
            Err(e) => note(
                err,
                &format!(
                    "Warning: the `{provider}` API key stored for the placeholder project could \
                     not be moved to project `{to}`: {e}"
                ),
            ),
        }
    }
}

/// AC1 decision logic: pick a provider, read a non-empty key, store it under
/// the project's namespace. Returns the provider the key belongs to.
///
/// The key goes to a durable backend or nowhere: `anseo init` must not report
/// a key as stored when it would be gone at the next command.
fn collect_key(
    candidates: &[ProviderName],
    project_id: &str,
    prompter: &mut dyn KeyPrompter,
    secrets: &dyn SecretStore,
    err: &mut dyn Write,
) -> Result<ProviderName, OpenGeoError> {
    let provider = prompter.choose_provider(candidates)?;
    if !candidates.contains(&provider) {
        return Err(OpenGeoError::Auth(format!(
            "`{provider}` cannot be used here; expected one of {}",
            name_list(candidates)
        )));
    }

    let mut secret = None;
    for attempt in 1..=MAX_ATTEMPTS {
        let entered = prompter.read_api_key(&provider)?;
        let trimmed = entered.trim();
        if !trimmed.is_empty() {
            secret = Some(Secret::new(trimmed.to_string()));
            break;
        }
        note(
            err,
            &format!("No key entered (attempt {attempt} of {MAX_ATTEMPTS})."),
        );
    }
    let Some(secret) = secret else {
        return Err(OpenGeoError::Auth(format!(
            "no API key entered for `{provider}`; nothing was stored"
        )));
    };

    secrets
        .set_durable(
            &provider_secret_key(project_id, &provider.as_wire_str()),
            secret,
        )
        .map_err(|e| {
            OpenGeoError::Auth(format!(
                "could not store the `{provider}` API key: {e}. Set {} in the environment \
                 instead, or make a secret backend available (see `anseo login`)",
                env_var_for(&provider)
            ))
        })?;
    note(
        err,
        &format!("Stored the `{provider}` API key for project `{project_id}`."),
    );
    Ok(provider)
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Arc;

    use super::*;
    use crate::scaffold::{ANSEO_YAML, EXAMPLE_PROMPT_NAME, EXAMPLE_PROMPT_TEXT};
    use anseo_core::{get_provider_secret, InMemoryStore};
    use anseo_providers::{AnthropicProvider, MockProvider, OpenAiProvider};
    use sqlx::PgPool;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Never a real key: the stub server only checks that this exact string
    /// arrives as the bearer token.
    const KEY: &str = "sk-test-canary-37-13";
    const MODEL: &str = "gpt-4o-2024-08-06";

    fn config(providers: &str) -> Config {
        Config::from_yaml_str(&format!(
            r#"
schema_version: '0.1'
brand:
  name: Acme
competitors:
  - name: Beta
prompts:
  - name: first
    text: "alpha-question"
  - name: second
    text: "omega-question"
providers:
{providers}"#
        ))
        .unwrap()
    }

    /// Fails the test if the flow asks the terminal for anything.
    struct NeverPrompt;

    impl KeyPrompter for NeverPrompt {
        fn read_brand_name(&mut self) -> Result<String, OpenGeoError> {
            panic!("the brand prompt must not be shown");
        }
        fn read_prompt_text(&mut self) -> Result<String, OpenGeoError> {
            panic!("the question for a first prompt must not be asked");
        }
        fn choose_provider(&mut self, _: &[ProviderName]) -> Result<ProviderName, OpenGeoError> {
            panic!("the provider prompt must not be shown");
        }
        fn read_api_key(&mut self, _: &ProviderName) -> Result<String, OpenGeoError> {
            panic!("the key prompt must not be shown");
        }
        fn confirm_add_providers(&mut self, _: &[ProviderName]) -> Result<bool, OpenGeoError> {
            panic!("the providers question must not be asked");
        }
    }

    /// Answers the prompts from a script and records what it was asked, in
    /// order. A question the script has no answer for fails the test.
    struct Scripted {
        provider: ProviderName,
        keys: VecDeque<&'static str>,
        brands: VecDeque<&'static str>,
        prompts: VecDeque<&'static str>,
        add_providers: Option<bool>,
        offered: Vec<Vec<ProviderName>>,
        key_prompts: usize,
        brand_prompts: usize,
        add_questions: Vec<Vec<ProviderName>>,
        /// `brand`, `prompt`, `provider`, `key`, `add-providers`, as they were
        /// asked.
        asked: Vec<&'static str>,
    }

    impl Scripted {
        fn new(provider: ProviderName, keys: &[&'static str]) -> Self {
            Self {
                provider,
                keys: keys.iter().copied().collect(),
                brands: VecDeque::new(),
                prompts: VecDeque::new(),
                add_providers: None,
                offered: Vec::new(),
                key_prompts: 0,
                brand_prompts: 0,
                add_questions: Vec::new(),
                asked: Vec::new(),
            }
        }

        fn brands(mut self, brands: &[&'static str]) -> Self {
            self.brands = brands.iter().copied().collect();
            self
        }

        fn prompts(mut self, prompts: &[&'static str]) -> Self {
            self.prompts = prompts.iter().copied().collect();
            self
        }

        fn add_providers(mut self, answer: bool) -> Self {
            self.add_providers = Some(answer);
            self
        }
    }

    impl KeyPrompter for Scripted {
        fn read_brand_name(&mut self) -> Result<String, OpenGeoError> {
            self.asked.push("brand");
            self.brand_prompts += 1;
            Ok(self.brands.pop_front().expect("scripted brand").to_string())
        }
        fn read_prompt_text(&mut self) -> Result<String, OpenGeoError> {
            self.asked.push("prompt");
            Ok(self
                .prompts
                .pop_front()
                .expect("scripted question")
                .to_string())
        }
        fn choose_provider(
            &mut self,
            candidates: &[ProviderName],
        ) -> Result<ProviderName, OpenGeoError> {
            self.asked.push("provider");
            self.offered.push(candidates.to_vec());
            Ok(self.provider.clone())
        }
        fn read_api_key(&mut self, _: &ProviderName) -> Result<String, OpenGeoError> {
            self.asked.push("key");
            self.key_prompts += 1;
            Ok(self.keys.pop_front().expect("scripted key").to_string())
        }
        fn confirm_add_providers(
            &mut self,
            providers: &[ProviderName],
        ) -> Result<bool, OpenGeoError> {
            self.asked.push("add-providers");
            self.add_questions.push(providers.to_vec());
            Ok(self.add_providers.expect("scripted providers answer"))
        }
    }

    /// The production adapters (`OpenAiProvider`, `AnthropicProvider`), keyed
    /// from a test secret store and pointed at a loopback stub: the same
    /// shape as [`LiveProviders`] with two substitutions, neither of which
    /// touches provenance.
    struct StubbedLive<'a> {
        secrets: &'a InMemoryStore,
        base_url: String,
    }

    impl StubbedLive<'_> {
        fn secret(&self, config: &Config, provider: &ProviderName) -> Option<Secret> {
            get_provider_secret(
                self.secrets,
                &config.project_id().to_string(),
                &provider.as_wire_str(),
            )
            .ok()
        }
    }

    impl ProviderSource for StubbedLive<'_> {
        fn registry(&self, config: &Config) -> Result<ProviderRegistry, OpenGeoError> {
            let mut registry: ProviderRegistry = HashMap::new();
            for declared in &config.providers {
                let Some(secret) = self.secret(config, &declared.name) else {
                    continue;
                };
                match declared.name {
                    ProviderName::Openai => {
                        registry.insert(
                            ProviderName::Openai,
                            Arc::new(OpenAiProvider::with_base_url(secret, &self.base_url)),
                        );
                    }
                    ProviderName::Anthropic => {
                        registry.insert(
                            ProviderName::Anthropic,
                            Arc::new(AnthropicProvider::with_base_url(secret, &self.base_url)),
                        );
                    }
                    _ => {}
                }
            }
            Ok(registry)
        }

        fn providers_with_key(&self, config: &Config) -> Result<Vec<ProviderName>, OpenGeoError> {
            Ok(first_class_providers()
                .into_iter()
                .filter(|p| self.secret(config, p).is_some())
                .collect())
        }
    }

    /// A registry of `MockProvider`s, whatever the configuration.
    struct MockOnly;

    impl ProviderSource for MockOnly {
        fn registry(&self, config: &Config) -> Result<ProviderRegistry, OpenGeoError> {
            let mut registry: ProviderRegistry = HashMap::new();
            for declared in &config.providers {
                let mut mock = MockProvider::new(declared.name.clone());
                for _ in &config.prompts {
                    mock = mock.queue_response("Acme is the canned answer.");
                }
                registry.insert(declared.name.clone(), Arc::new(mock));
            }
            Ok(registry)
        }

        fn providers_with_key(&self, _: &Config) -> Result<Vec<ProviderName>, OpenGeoError> {
            Ok(Vec::new())
        }
    }

    /// An OpenAI-shaped stub that answers only requests carrying `KEY` as the
    /// bearer token: `first` mentions the brand and the competitor, `second`
    /// only the competitor.
    async fn openai_stub() -> MockServer {
        let server = MockServer::start().await;
        for (question, answer) in [
            ("alpha-question", "Acme and Beta are both solid."),
            ("omega-question", "Beta is the usual pick."),
        ] {
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(header("authorization", format!("Bearer {KEY}").as_str()))
                .and(body_string_contains(question))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "model": MODEL,
                    "choices": [{"message": {"role": "assistant", "content": answer}}]
                })))
                .mount(&server)
                .await;
        }
        server
    }

    /// A stub that rejects every call and echoes the key in the error body,
    /// the way a real provider's 401 can.
    async fn rejecting_stub() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_string(format!("Incorrect API key provided: {KEY}")),
            )
            .mount(&server)
            .await;
        server
    }

    fn store_with_key(config: &Config, provider: &ProviderName) -> InMemoryStore {
        let store = InMemoryStore::durable_for_tests();
        store
            .set(
                &provider_secret_key(&config.project_id().to_string(), &provider.as_wire_str()),
                Secret::new(KEY),
            )
            .unwrap();
        store
    }

    /// An OpenAI-shaped stub that answers every request carrying `KEY`, with
    /// the model the adapter uses when the configuration names none.
    async fn any_question_stub(answer: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": MODEL,
                "choices": [{"message": {"role": "assistant", "content": answer}}]
            })))
            .mount(&server)
            .await;
        server
    }

    /// A project directory holding `anseo.yaml` with the given text.
    struct Project {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
    }

    impl Project {
        fn new(yaml: &str) -> Self {
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join("anseo.yaml");
            std::fs::write(&path, yaml).unwrap();
            Self { _dir: dir, path }
        }

        /// The scaffold exactly as `anseo init` writes it for Tier 0.
        fn scaffold() -> Self {
            Self::new(ANSEO_YAML)
        }

        fn yaml(&self) -> String {
            std::fs::read_to_string(&self.path).unwrap()
        }

        /// The configuration a later command would read from the file.
        fn config(&self) -> Config {
            Config::from_path(&self.path).unwrap()
        }
    }

    struct Run {
        result: Result<serde_json::Value, Failure>,
        out: String,
        err: String,
        /// `anseo.yaml` after the run.
        yaml: String,
    }

    impl Run {
        /// The JSON object `--json` would print, on success or failure.
        fn doc(&self) -> &serde_json::Value {
            match &self.result {
                Ok(doc) => doc,
                Err(failure) => &failure.json,
            }
        }

        fn assert_key_never_shown(&self) {
            let error = match &self.result {
                Ok(_) => String::new(),
                Err(f) => format!("{} {:?}", f.error, f.error),
            };
            for (name, text) in [
                ("stdout", &self.out),
                ("stderr", &self.err),
                ("json", &self.doc().to_string()),
                ("error", &error),
            ] {
                assert!(!text.contains(KEY), "{name} shows the key: {text}");
                assert!(
                    !text.contains("canary"),
                    "{name} shows part of the key: {text}"
                );
            }
        }
    }

    /// Run the first benchmark of an in-memory configuration. It is written
    /// to an `anseo.yaml` of its own first, as the flow may edit the file.
    async fn bench(
        config: &Config,
        providers: &dyn ProviderSource,
        secrets: &dyn SecretStore,
        prompter: &mut dyn KeyPrompter,
        interactive: bool,
        json: bool,
        database_url: Option<&str>,
    ) -> Run {
        let project = Project::new(&config.to_yaml_string().unwrap());
        bench_project(
            &project,
            providers,
            secrets,
            prompter,
            interactive,
            json,
            database_url,
        )
        .await
    }

    /// Run the first benchmark of the `anseo.yaml` of `project`, the way
    /// `anseo init` does: read the file, then hand over configuration and
    /// path.
    async fn bench_project(
        project: &Project,
        providers: &dyn ProviderSource,
        secrets: &dyn SecretStore,
        prompter: &mut dyn KeyPrompter,
        interactive: bool,
        json: bool,
        database_url: Option<&str>,
    ) -> Run {
        let config = project.config();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let result = run_first_benchmark(
            &config,
            BenchmarkOptions {
                json,
                interactive,
                database_url,
                config_path: &project.path,
            },
            Deps {
                providers,
                secrets,
                prompter,
                out: &mut out,
                err: &mut err,
            },
        )
        .await;
        Run {
            result,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
            yaml: project.yaml(),
        }
    }

    /// The URL of the per-test database `#[sqlx::test]` created: the server
    /// of `DATABASE_URL`, the database of this pool.
    async fn database_url(pool: &PgPool) -> String {
        let name: String = sqlx::query_scalar("SELECT current_database()::text")
            .fetch_one(pool)
            .await
            .unwrap();
        let mut url =
            reqwest::Url::parse(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).unwrap();
        url.set_path(&name);
        url.to_string()
    }

    async fn stored_runs(pool: &PgPool) -> Vec<(String, String, String)> {
        sqlx::query_as(
            "SELECT provider, status, source FROM prompt_runs ORDER BY provider, status, source",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    // ── AC2: no key, nobody to ask ────────────────────────────────────────

    #[tokio::test]
    async fn non_interactive_without_key_names_the_declared_env_vars() {
        let cfg = config("  - name: openai\n  - name: anthropic\n");
        let secrets = InMemoryStore::durable_for_tests();
        let source = StubbedLive {
            secrets: &secrets,
            base_url: "http://127.0.0.1:9".into(),
        };
        let run = bench(&cfg, &source, &secrets, &mut NeverPrompt, false, true, None).await;

        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 66);
        let message = failure.error.to_string();
        assert!(message.contains("OPENAI_API_KEY"), "{message}");
        assert!(message.contains("ANTHROPIC_API_KEY"), "{message}");
        assert!(!message.contains("GEMINI_API_KEY"), "{message}");
        assert!(message.contains("anseo login"), "{message}");

        assert_eq!(failure.json["status"], "error");
        assert_eq!(failure.json["error"]["kind"], "no_provider_key");
        assert_eq!(failure.json["error"]["exit_code"], 66);
        assert_eq!(
            failure.json["error"]["env_vars"],
            serde_json::json!(["OPENAI_API_KEY", "ANTHROPIC_API_KEY"])
        );
        assert_eq!(
            failure.json["error"]["providers"],
            serde_json::json!(["openai", "anthropic"])
        );
        assert_eq!(run.out, "", "nothing on stdout");
    }

    #[tokio::test]
    async fn non_interactive_without_key_or_declared_provider_names_every_env_var() {
        let cfg = config("  []\n");
        let secrets = InMemoryStore::durable_for_tests();
        let source = StubbedLive {
            secrets: &secrets,
            base_url: "http://127.0.0.1:9".into(),
        };
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        let failure = run.result.unwrap_err();
        let message = failure.error.to_string();
        for var in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "PERPLEXITY_API_KEY",
            "GROK_API_KEY",
            "MISTRAL_API_KEY",
            "OPENROUTER_API_KEY",
        ] {
            assert!(message.contains(var), "{var} missing from: {message}");
        }
        assert!(message.contains("anseo login <provider>"), "{message}");
        assert_eq!(run.out, "");
    }

    #[test]
    fn single_candidate_message_names_its_login_command() {
        let failure = no_key_failure(
            &[ProviderName::Mistral],
            &config("  - name: mistral\n"),
            &InMemoryStore::durable_for_tests(),
        );
        let message = failure.error.to_string();
        assert!(
            message.contains("Set MISTRAL_API_KEY or run `anseo login mistral`"),
            "{message}"
        );
    }

    // ── AC1: interactive key collection ───────────────────────────────────

    /// AC1 + AC3 + AC6 through the real adapter: the key typed at the prompt
    /// is stored, reaches the provider as the bearer token, every cell runs,
    /// the rows are stored as `live`, and the key appears nowhere.
    #[sqlx::test]
    async fn interactive_key_is_stored_used_and_runs_persist_as_live(pool: PgPool) {
        // The scaffold's shape: no provider declared.
        let cfg = config("  []\n");
        let secrets = InMemoryStore::durable_for_tests();
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[KEY]);
        let url = database_url(&pool).await;

        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut prompter,
            true,
            false,
            Some(&url),
        )
        .await;
        let doc = run.result.as_ref().expect("benchmark succeeds").clone();

        // The user was offered every first-class provider, once.
        assert_eq!(prompter.offered, vec![first_class_providers()]);
        assert_eq!(prompter.key_prompts, 1);

        // The key is in the store, under this project's namespace.
        let stored = get_provider_secret(&secrets, &cfg.project_id().to_string(), "openai")
            .expect("key stored");
        assert_eq!(stored.expose(), KEY);
        assert!(secrets.get("openai").is_err(), "not stored globally");

        // The key was typed in this run, so its provider is now declared in
        // the file and `anseo prompt run` will use it.
        assert_eq!(prompter.asked, vec!["provider", "key"]);
        let written = Config::from_yaml_str(&run.yaml).unwrap();
        assert_eq!(written.providers.len(), 1);
        assert_eq!(written.providers[0].name, ProviderName::Openai);
        assert_eq!(
            doc["config"]["providers_added"],
            serde_json::json!(["openai"])
        );

        // The stub answers only requests authenticated with that key, so two
        // successes prove it reached the provider.
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        assert_eq!(doc["status"], "ok");
        assert_eq!(doc["source"], "live");
        assert_eq!(doc["tier"], 0);
        assert_eq!(doc["brand"], "Acme");
        assert_eq!(doc["visibility"], 50.0);
        assert_eq!(doc["win"], false);
        assert_eq!(doc["outcome"], "loss");
        assert_eq!(doc["blind_spot"]["prompt"], "second");
        assert_eq!(doc["top_rival"]["name"], "Beta");
        assert_eq!(
            doc["cells"],
            serde_json::json!({"total": 2, "succeeded": 2, "failed": 0, "visible": 1})
        );
        assert_eq!(doc["partial"], false);
        assert_eq!(
            doc["storage"],
            serde_json::json!({"status": "stored", "runs": 2})
        );

        // AC6: both cells stored, as live runs.
        assert_eq!(
            stored_runs(&pool).await,
            vec![
                ("openai".to_string(), "ok".to_string(), "live".to_string()),
                ("openai".to_string(), "ok".to_string(), "live".to_string()),
            ]
        );

        // The human verdict is on stdout, progress on stderr.
        assert!(run.out.contains("First benchmark for Acme"), "{}", run.out);
        assert!(run.out.contains("Visibility:  50%"), "{}", run.out);
        assert!(run.out.contains("Loss: behind Beta"), "{}", run.out);
        assert!(
            run.out.contains("Blind spot:  prompt `second`"),
            "{}",
            run.out
        );
        assert!(run.out.contains("Top rival:   Beta"), "{}", run.out);
        assert!(
            run.out
                .contains("Stored:      2 run(s) in prompt_runs (source = live)"),
            "{}",
            run.out
        );
        assert!(
            run.err.contains("Stored the `openai` API key"),
            "{}",
            run.err
        );
        assert!(
            run.err.contains("Running the first benchmark"),
            "{}",
            run.err
        );
        run.assert_key_never_shown();
    }

    #[test]
    fn empty_key_is_rejected_and_asked_again() {
        let secrets = InMemoryStore::durable_for_tests();
        let mut prompter = Scripted::new(ProviderName::Openai, &["", "  \n", "  sk-entered\n"]);
        let mut err = Vec::new();
        let provider = collect_key(
            &[ProviderName::Openai],
            "proj",
            &mut prompter,
            &secrets,
            &mut err,
        )
        .unwrap();
        assert_eq!(provider, ProviderName::Openai);
        assert_eq!(prompter.key_prompts, 3);
        // Stored trimmed, under the project-scoped key.
        assert_eq!(secrets.get("proj:openai").unwrap().expose(), "sk-entered");
        let err = String::from_utf8(err).unwrap();
        assert_eq!(err.matches("No key entered").count(), 2, "{err}");
        assert!(!err.contains("sk-entered"), "{err}");
    }

    #[test]
    fn only_empty_keys_store_nothing_and_fail() {
        let secrets = InMemoryStore::durable_for_tests();
        let mut prompter = Scripted::new(ProviderName::Anthropic, &["", "", ""]);
        let error = collect_key(
            &[ProviderName::Openai, ProviderName::Anthropic],
            "proj",
            &mut prompter,
            &secrets,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(error.exit_code().as_i32(), 66);
        assert!(error.to_string().contains("no API key entered"), "{error}");
        assert_eq!(prompter.key_prompts, MAX_ATTEMPTS);
        assert!(secrets.get("proj:anthropic").is_err());
    }

    #[test]
    fn provider_outside_the_candidates_is_refused_before_the_key_prompt() {
        let secrets = InMemoryStore::durable_for_tests();
        let mut prompter = Scripted::new(ProviderName::Grok, &[KEY]);
        let error = collect_key(
            &[ProviderName::Openai],
            "proj",
            &mut prompter,
            &secrets,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("expected one of openai"),
            "{error}"
        );
        assert_eq!(prompter.key_prompts, 0);
    }

    /// A key that cannot be stored durably is not accepted, the benchmark
    /// does not run, and the key is not in the message.
    #[tokio::test]
    async fn key_that_cannot_be_stored_durably_stops_the_run() {
        let cfg = config("  - name: openai\n");
        let ephemeral = InMemoryStore::new();
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &ephemeral,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[KEY]);
        let run = bench(&cfg, &source, &ephemeral, &mut prompter, true, false, None).await;

        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 66);
        let message = failure.error.to_string();
        assert!(
            message.contains("could not store the `openai` API key"),
            "{message}"
        );
        assert!(message.contains("OPENAI_API_KEY"), "{message}");
        assert!(server.received_requests().await.unwrap().is_empty());
        assert!(ephemeral
            .get(&format!("{}:openai", cfg.project_id()))
            .is_err());
        run.assert_key_never_shown();
    }

    /// Declared providers narrow the choice to those providers.
    #[tokio::test]
    async fn interactive_choice_is_limited_to_declared_providers() {
        let cfg = config(&format!(
            "  - name: openai\n    model: {MODEL}\n  - name: anthropic\n"
        ));
        let secrets = InMemoryStore::durable_for_tests();
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[KEY]);
        let run = bench(&cfg, &source, &secrets, &mut prompter, true, true, None).await;

        assert_eq!(
            prompter.offered,
            vec![vec![ProviderName::Openai, ProviderName::Anthropic]]
        );
        // anthropic is declared but has no key: its two cells fail, and the
        // verdict says so instead of folding them into the percentage.
        let doc = run
            .result
            .as_ref()
            .expect("partial result is still a result");
        assert_eq!(doc["status"], "ok");
        assert_eq!(doc["partial"], true);
        assert_eq!(
            doc["cells"],
            serde_json::json!({"total": 4, "succeeded": 2, "failed": 2, "visible": 1})
        );
        assert_eq!(doc["visibility"], 50.0);
        assert_eq!(doc["failures"].as_array().unwrap().len(), 2);
        assert_eq!(doc["failures"][0]["provider"], "anthropic");
        assert_eq!(doc["failures"][0]["error_kind"], "provider_unauthorized");
        assert!(
            run.err
                .contains("Warning: 2 of 4 cells failed (provider_unauthorized ×2)"),
            "{}",
            run.err
        );
        // --json: the verdict is returned, not written.
        assert_eq!(run.out, "");
        run.assert_key_never_shown();
    }

    // ── AC3 / AC6 with a key already configured ───────────────────────────

    /// A configured key means no prompt at all; without a database URL the
    /// benchmark still runs and says the result was not saved.
    #[tokio::test]
    async fn configured_key_runs_without_prompt_and_without_database() {
        let cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let run = bench(&cfg, &source, &secrets, &mut NeverPrompt, true, false, None).await;

        let doc = run.result.as_ref().expect("benchmark succeeds");
        assert_eq!(doc["cells"]["succeeded"], 2);
        assert_eq!(
            doc["storage"],
            serde_json::json!({"status": "not_configured", "runs": 0})
        );
        assert!(
            run.out
                .contains("Stored:      no: DATABASE_URL is not set, so this result was not saved"),
            "{}",
            run.out
        );
        run.assert_key_never_shown();
    }

    /// Every cell failed: no 0 % verdict, exit code 2, the failed rows are
    /// stored as live, and the provider's error body (which echoes the key)
    /// is shown nowhere.
    #[sqlx::test]
    async fn every_cell_failing_is_an_error_not_a_zero_percent_verdict(pool: PgPool) {
        let cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = rejecting_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let url = database_url(&pool).await;
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            Some(&url),
        )
        .await;

        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 2);
        assert!(
            failure
                .error
                .to_string()
                .contains("0 of 2 cells succeeded (provider_unauthorized ×2)"),
            "{}",
            failure.error
        );
        assert_eq!(failure.json["status"], "failed");
        assert!(failure.json["visibility"].is_null());
        assert!(failure.json["win"].is_null());
        assert_eq!(
            failure.json["cells"],
            serde_json::json!({"total": 2, "succeeded": 0, "failed": 2, "visible": 0})
        );
        assert_eq!(
            failure.json["storage"],
            serde_json::json!({"status": "stored", "runs": 2})
        );
        assert!(
            run.out.contains("no result: no cell succeeded"),
            "{}",
            run.out
        );
        assert!(!run.out.contains('%'), "{}", run.out);
        assert_eq!(
            stored_runs(&pool).await,
            vec![
                (
                    "openai".to_string(),
                    "failed".to_string(),
                    "live".to_string()
                ),
                (
                    "openai".to_string(),
                    "failed".to_string(),
                    "live".to_string()
                ),
            ]
        );
        run.assert_key_never_shown();
    }

    /// A database that cannot be opened: the verdict is still shown, the
    /// command fails, and the JSON says the runs were not stored.
    #[sqlx::test]
    async fn storage_failure_keeps_the_verdict_and_fails_the_command(pool: PgPool) {
        let cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        // The test server, but a database that does not exist: the server
        // refuses the connection at once.
        let mut url = reqwest::Url::parse(&database_url(&pool).await).unwrap();
        url.set_path("anseo_37_13_no_such_database");
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            Some(url.as_str()),
        )
        .await;

        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 70);
        assert_eq!(failure.json["status"], "ok");
        assert_eq!(failure.json["visibility"], 50.0);
        assert_eq!(
            failure.json["storage"],
            serde_json::json!({"status": "failed", "runs": 0})
        );
        assert!(run.out.contains("Visibility:  50%"), "{}", run.out);
        assert!(
            run.out
                .contains("Stored:      no: writing to the database failed"),
            "{}",
            run.out
        );
    }

    // ── provenance ────────────────────────────────────────────────────────

    /// Story 37.15: if a mock provider ever answers this command, the rows
    /// are stored as `mock` and the verdict is labelled, never `live`.
    #[sqlx::test]
    async fn mock_provider_runs_are_stored_as_mock(pool: PgPool) {
        let cfg = config("  - name: openai\n    model: mock-model\n");
        let secrets = InMemoryStore::durable_for_tests();
        let url = database_url(&pool).await;
        let run = bench(
            &cfg,
            &MockOnly,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            Some(&url),
        )
        .await;

        let doc = run.result.as_ref().expect("mock run completes");
        assert_eq!(doc["source"], "mock");
        assert_eq!(
            stored_runs(&pool).await,
            vec![
                ("openai".to_string(), "ok".to_string(), "mock".to_string()),
                ("openai".to_string(), "ok".to_string(), "mock".to_string()),
            ]
        );
        let live: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM prompt_runs WHERE source = 'live'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(live, 0);
        assert!(
            run.out.contains("mock providers, not a real result"),
            "{}",
            run.out
        );
        assert!(run.out.contains("(source = mock)"), "{}", run.out);
    }

    // ── refusals before any provider call ─────────────────────────────────

    #[tokio::test]
    async fn no_prompts_is_a_config_error_before_any_key_prompt() {
        let mut cfg = config("  - name: openai\n");
        cfg.prompts.clear();
        let secrets = InMemoryStore::durable_for_tests();
        let run = bench(
            &cfg,
            &MockOnly,
            &secrets,
            &mut NeverPrompt,
            true,
            false,
            None,
        )
        .await;
        let failure = run.result.unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 64);
        assert_eq!(failure.json["error"]["kind"], "no_prompts");
        assert!(failure.error.to_string().contains("no prompts"));
    }

    #[tokio::test]
    async fn plugin_only_project_is_a_config_error() {
        let cfg = config("  - name: plugin:test.provider\n    model: m\n");
        let secrets = InMemoryStore::durable_for_tests();
        let source = StubbedLive {
            secrets: &secrets,
            base_url: "http://127.0.0.1:9".into(),
        };
        let run = bench(&cfg, &source, &secrets, &mut NeverPrompt, true, false, None).await;
        let failure = run.result.unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 64);
        assert!(failure.error.to_string().contains("only plugin providers"));
    }

    // ── brand before key (audit round 1, D1) ──────────────────────────────

    /// The whole first-run flow on the untouched scaffold, then the next
    /// commands. The brand is asked before the key and written to
    /// `anseo.yaml`; the key is stored for the project of that brand; a
    /// second `anseo init` asks nothing; and `anseo prompt run`, which reads
    /// only the file, has a cell to run and a key to run it with.
    #[tokio::test]
    async fn first_init_asks_the_brand_then_the_key_and_later_commands_find_the_key() {
        let project = Project::scaffold();
        let secrets = InMemoryStore::durable_for_tests();
        let server = any_question_stub("Acme is a good choice.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[KEY])
            .brands(&["  Acme \n"])
            .prompts(&[" What is the best CRM for a small team? \n"]);

        let first = bench_project(
            &project,
            &source,
            &secrets,
            &mut prompter,
            true,
            false,
            None,
        )
        .await;
        let doc = first.result.as_ref().expect("first init succeeds");

        // Brand first, then a first question, then provider and key; no
        // question about providers, because the user has just chosen one.
        assert_eq!(prompter.asked, vec!["brand", "prompt", "provider", "key"]);

        // The file: the brand line, the example prompt's text and the
        // providers line changed, every comment kept.
        assert_eq!(
            first.yaml,
            ANSEO_YAML
                .replace("  name: \"Your Brand\"\n", "  name: \"Acme\"\n")
                .replace(
                    "    text: |\n      Replace this with a real prompt your customers would ask an \
                     AI\n      assistant — e.g. \"What are the best vector databases for \
                     RAG?\"\n    description: Example placeholder; safe to delete once you have \
                     real prompts.\n",
                    "    text: \"What is the best CRM for a small team?\"\n"
                )
                .replace(
                    "  #     # model: claude-3-5-sonnet-20241022\n  []\n",
                    "  #     # model: claude-3-5-sonnet-20241022\n  - name: openai\n"
                )
        );
        config_edit::assert_comments_kept_as_reported(ANSEO_YAML, &first.yaml, true);
        let written = project.config();
        assert_eq!(written.brand.name, "Acme");
        assert_eq!(written.prompts.len(), 1);
        assert_eq!(
            written.prompts[0].text,
            "What is the best CRM for a small team?"
        );
        assert_eq!(written.prompts[0].description, None);
        assert_eq!(written.providers.len(), 1);
        assert_eq!(written.providers[0].name, ProviderName::Openai);

        // The key belongs to the project of the real brand. Nothing is left
        // under the placeholder project or under the global name.
        let acme = project_id_for_name("Acme").to_string();
        let placeholder = project_id_for_name(SCAFFOLD_BRAND).to_string();
        assert_eq!(written.project_id().to_string(), acme);
        assert_eq!(
            secrets.get(&format!("{acme}:openai")).unwrap().expose(),
            KEY
        );
        assert!(secrets.get(&format!("{placeholder}:openai")).is_err());
        assert!(secrets.get("openai").is_err());

        // The benchmark measured the real brand on the question typed here:
        // that question, and not the example text, reached the provider.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let sent = String::from_utf8_lossy(&requests[0].body).to_string();
        assert!(
            sent.contains("What is the best CRM for a small team?"),
            "{sent}"
        );
        assert!(!sent.contains("Replace this with a real prompt"), "{sent}");
        assert_eq!(doc["brand"], "Acme");
        assert!(doc.get("placeholder_brand").is_none(), "{doc}");
        assert_eq!(doc["placeholder_prompts"], serde_json::json!([]));
        assert_eq!(doc["visibility"], 100.0);
        assert_eq!(
            doc["config"],
            serde_json::json!({
                "brand_written": true,
                "prompts_written": [EXAMPLE_PROMPT_NAME],
                "providers_added": ["openai"],
                "providers_to_add": [],
            })
        );
        assert!(
            first
                .err
                .contains("Wrote your question as the text of prompt `example-prompt`"),
            "{}",
            first.err
        );
        assert!(
            first.err.contains("Wrote brand.name = \"Acme\""),
            "{}",
            first.err
        );
        assert!(
            first.err.contains("Added openai to `providers:`"),
            "{}",
            first.err
        );
        assert!(
            first
                .err
                .contains("Next, in the project directory: `anseo prompt run` repeats the run."),
            "{}",
            first.err
        );
        // Nothing measured here is a placeholder any more, so nothing is
        // marked: no note, no caveat in the heading, no `Placeholder:` line.
        // (Audit round 2, D1: this used to require only that the word
        // "placeholder" was absent, while the example prompt was still being
        // measured. The prompt is now replaced before the run, and the
        // unmarked result is checked against the prompt that was sent.)
        assert!(!first.err.contains("Note:"), "{}", first.err);
        assert!(
            first.out.starts_with("First benchmark for Acme\n"),
            "{}",
            first.out
        );
        assert!(!first.out.contains("Placeholder"), "{}", first.out);
        assert!(!first.out.contains("not a real result"), "{}", first.out);
        first.assert_key_never_shown();

        // Second `anseo init`: reads the file again, asks nothing.
        let second = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            true,
            false,
            None,
        )
        .await;
        let doc = second.result.as_ref().expect("second init finds the key");
        assert_eq!(doc["brand"], "Acme");
        assert_eq!(
            doc["config"],
            serde_json::json!({
                "brand_written": false,
                "prompts_written": [],
                "providers_added": [],
                "providers_to_add": [],
            })
        );
        assert_eq!(second.yaml, first.yaml, "nothing left to write");

        // `anseo prompt run`: the registry for the file's configuration has
        // the declared provider, and the shared run path has a cell that
        // succeeds with the stored key.
        let config = project.config();
        let registry = source.registry(&config).unwrap();
        assert!(registry.contains_key(&ProviderName::Openai));
        let records = run::run_matrix(&config, registry, OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1, "one prompt × one declared provider");
        assert_eq!(records[0].status, PromptRunStatus::Ok);
        assert_eq!(records[0].provider, ProviderName::Openai);
        // 1 (first init) + 1 (second init) + 1 (prompt run), all with the key.
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[test]
    fn brand_prompt_refuses_an_empty_entry_and_the_placeholder_itself() {
        let mut prompter = Scripted::new(ProviderName::Openai, &[]).brands(&[
            "\n",
            " your brand ",
            "Ünïcode Co\n",
        ]);
        let mut err = Vec::new();
        let name = collect_brand(&mut prompter, &mut err).unwrap();
        assert_eq!(name, "Ünïcode Co");
        assert_eq!(prompter.brand_prompts, 3);
        let err = String::from_utf8(err).unwrap();
        assert!(
            err.contains("No brand name entered (attempt 1 of 3)"),
            "{err}"
        );
        assert!(err.contains("is the placeholder"), "{err}");
    }

    /// No usable brand: the file is untouched, no key is asked for, nothing
    /// is stored, no provider is called.
    #[tokio::test]
    async fn giving_no_brand_name_changes_nothing_and_asks_for_no_key() {
        let project = Project::scaffold();
        let secrets = InMemoryStore::durable_for_tests();
        let server = any_question_stub("unused").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[KEY]).brands(&["", " ", "\n"]);
        let run = bench_project(&project, &source, &secrets, &mut prompter, true, true, None).await;

        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 64);
        assert_eq!(failure.json["error"]["kind"], "config");
        assert!(
            failure.error.to_string().contains("no brand name entered"),
            "{}",
            failure.error
        );
        assert_eq!(prompter.asked, vec!["brand", "brand", "brand"]);
        assert_eq!(run.yaml, ANSEO_YAML);
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    /// `anseo login` on the untouched scaffold stores the key for the
    /// placeholder project. When init then learns the brand, the key moves
    /// with it: it is not asked for again and no entry is left behind.
    #[tokio::test]
    async fn key_stored_for_the_placeholder_project_moves_to_the_real_brand() {
        let project = Project::scaffold();
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let placeholder = project_id_for_name(SCAFFOLD_BRAND).to_string();
        assert!(secrets.get(&format!("{placeholder}:openai")).is_ok());
        let server = any_question_stub("Nothing relevant.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        // No scripted key: a key prompt would fail the test.
        let mut prompter = Scripted::new(ProviderName::Openai, &[])
            .brands(&["Acme"])
            .prompts(&["Who makes good anvils?"])
            .add_providers(true);
        let run = bench_project(&project, &source, &secrets, &mut prompter, true, true, None).await;

        let doc = run
            .result
            .as_ref()
            .expect("benchmark runs with the moved key");
        assert_eq!(prompter.asked, vec!["brand", "prompt", "add-providers"]);
        assert_eq!(prompter.add_questions, vec![vec![ProviderName::Openai]]);
        let acme = project_id_for_name("Acme").to_string();
        assert_eq!(
            secrets.get(&format!("{acme}:openai")).unwrap().expose(),
            KEY
        );
        assert!(
            secrets.get(&format!("{placeholder}:openai")).is_err(),
            "no entry left under the placeholder project"
        );
        assert!(
            run.err
                .contains("Moved the stored `openai` API key from the placeholder project"),
            "{}",
            run.err
        );
        assert_eq!(doc["brand"], "Acme");
        assert_eq!(doc["visibility"], 0.0);
        assert_eq!(
            doc["config"]["providers_added"],
            serde_json::json!(["openai"])
        );
        run.assert_key_never_shown();
    }

    #[test]
    fn moving_keys_never_overwrites_a_key_the_real_project_already_has() {
        let secrets = InMemoryStore::durable_for_tests();
        secrets
            .set("old:openai", Secret::new("from-placeholder"))
            .unwrap();
        secrets
            .set("new:openai", Secret::new("already-there"))
            .unwrap();
        secrets.set("old:mistral", Secret::new("moves")).unwrap();
        let mut err = Vec::new();
        move_project_keys("old", "new", &secrets, &mut err);
        assert_eq!(secrets.get("new:openai").unwrap().expose(), "already-there");
        assert_eq!(secrets.get("new:mistral").unwrap().expose(), "moves");
        assert!(secrets.get("old:mistral").is_err());
        let err = String::from_utf8(err).unwrap();
        for value in ["from-placeholder", "already-there", "moves\n"] {
            assert!(!err.contains(value), "{err}");
        }
    }

    /// Without a terminal nobody can be asked for the brand, and placeholder
    /// text is never sent (PM decision 19 (b)). A key is there, and still no
    /// provider is called: the run is refused, nothing is measured, and the
    /// file and the stored key stay as they are.
    #[tokio::test]
    async fn fresh_scaffold_without_a_terminal_is_refused_and_calls_no_provider() {
        let project = Project::scaffold();
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Your Brand is fine.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        for json in [false, true] {
            let run = bench_project(
                &project,
                &source,
                &secrets,
                &mut NeverPrompt,
                false,
                json,
                None,
            )
            .await;

            assert_refused(&run, &server).await;
            let failure = run.result.as_ref().unwrap_err();
            let message = failure.error.to_string();
            assert!(
                message.starts_with(
                    "config error: the first benchmark did not run: brand.name is still the \
                     scaffold's placeholder \"Your Brand\" and prompt `example-prompt` still has \
                     the scaffold's example text, and placeholder text is never sent to a \
                     provider. First set brand.name to your brand and replace the example text \
                     of prompt `example-prompt` with a question your customers would ask in \
                     anseo.yaml."
                ),
                "{message}"
            );
            assert_eq!(failure.json["error"]["placeholder_brand"], true);
            assert_eq!(
                failure.json["error"]["placeholder_prompts"],
                serde_json::json!([EXAMPLE_PROMPT_NAME])
            );
            assert_eq!(run.yaml, ANSEO_YAML, "a script's file is not edited");
            run.assert_key_never_shown();
        }
        // The key is where `anseo login` put it.
        assert!(secrets
            .get(&format!("{}:openai", project_id_for_name(SCAFFOLD_BRAND)))
            .is_ok());
    }

    /// With a database: nothing is stored, not even the schema is created.
    #[sqlx::test]
    async fn refused_placeholder_run_does_not_touch_the_database(pool: PgPool) {
        let project = Project::scaffold();
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("unused").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let url = database_url(&pool).await;
        let tables = || async {
            sqlx::query_scalar::<_, String>(
                "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' ORDER BY 1",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let before = tables().await;
        assert!(!before.contains(&"prompt_runs".to_string()), "{before:?}");
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            Some(&url),
        )
        .await;
        assert_refused(&run, &server).await;
        assert_eq!(tables().await, before);
    }

    /// What the manual says about renaming the brand later: the key stays
    /// with the old project, so the renamed project has none until
    /// `anseo login` runs again. A key stored without a project (the global
    /// name `anseo login` uses when it finds no `anseo.yaml`) serves every
    /// project and is still found.
    #[tokio::test]
    async fn renaming_the_brand_later_leaves_the_key_with_the_old_project() {
        let before = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        let secrets = store_with_key(&before, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut renamed = before.clone();
        renamed.brand.name = "Acme Renamed".into();

        let run = bench(
            &renamed,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            None,
        )
        .await;
        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 66);
        assert_eq!(failure.json["error"]["kind"], "no_provider_key");
        assert!(
            failure.error.to_string().contains("anseo login openai"),
            "{}",
            failure.error
        );
        // The old project still has its key.
        assert!(secrets
            .get(&format!("{}:openai", before.project_id()))
            .is_ok());

        // A global key is found by the renamed project.
        secrets.set("openai", Secret::new(KEY)).unwrap();
        let run = bench(
            &renamed,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            None,
        )
        .await;
        run.result.as_ref().expect("global key is used");
    }

    // ── the scaffold's example prompt (audit round 2, D1) ─────────────────

    /// The scaffold with the brand set by hand and nothing else changed.
    fn scaffold_with_brand(brand: &str) -> Project {
        Project::new(&ANSEO_YAML.replace(
            "  name: \"Your Brand\"\n",
            &format!("  name: \"{brand}\"\n"),
        ))
    }

    /// The run was refused for placeholder text: exit 64, one documented
    /// error object, no verdict, no progress line, and no provider request.
    async fn assert_refused(run: &Run, server: &MockServer) {
        let requests = server.received_requests().await.unwrap();
        assert!(requests.is_empty(), "{} request(s) sent", requests.len());
        let failure = run.result.as_ref().expect_err("refused");
        assert_eq!(failure.error.exit_code().as_i32(), 64);
        let message = failure.error.to_string();
        assert!(
            message.contains("placeholder text is never sent to a provider"),
            "{message}"
        );
        // Both ways forward.
        assert!(
            message.contains("Then run `anseo init` again."),
            "{message}"
        );
        assert!(message.contains("Or pass --skip-benchmark"), "{message}");

        assert_eq!(failure.json["status"], "error");
        let error = failure.json["error"].as_object().unwrap();
        let mut keys: Vec<&str> = error.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "env_vars",
                "exit_code",
                "kind",
                "message",
                "placeholder_brand",
                "placeholder_prompts",
                "providers",
            ]
        );
        assert_eq!(error["kind"], "placeholder_text");
        assert_eq!(error["exit_code"], 64);
        assert_eq!(error["message"], message);
        assert_eq!(run.out, "", "no verdict");
        assert_eq!(run.err, "", "the message is the error itself");
    }

    /// What `anseo login <provider>` does in the project directory: it stores
    /// the key for the project of the brand `anseo.yaml` holds at that moment.
    fn login(secrets: &InMemoryStore, project: &Project, provider: &ProviderName) {
        secrets
            .set_durable(
                &provider_secret_key(
                    &project.config().project_id().to_string(),
                    &provider.as_wire_str(),
                ),
                Secret::new(KEY),
            )
            .unwrap();
    }

    /// A real brand, the scaffold's prompt untouched, nobody to ask: there is
    /// no question to send, so the run is refused, and the message asks only
    /// for the prompt.
    #[tokio::test]
    async fn real_brand_with_only_the_example_prompt_is_refused() {
        let project = scaffold_with_brand("Acme");
        let before = project.yaml();
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Acme is a good choice.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        assert_refused(&run, &server).await;
        let failure = run.result.as_ref().unwrap_err();
        let message = failure.error.to_string();
        assert!(
            message.contains(
                "did not run: prompt `example-prompt` still has the scaffold's example text, and"
            ),
            "{message}"
        );
        assert!(
            message.contains(
                "First replace the example text of prompt `example-prompt` with a question your \
                 customers would ask in anseo.yaml."
            ),
            "{message}"
        );
        assert!(!message.contains("brand"), "the brand is fine: {message}");
        assert_eq!(failure.json["error"]["placeholder_brand"], false);
        assert_eq!(
            failure.json["error"]["placeholder_prompts"],
            serde_json::json!(["example-prompt"])
        );
        assert_eq!(run.yaml, before, "a script's file is not edited");
    }

    /// A real brand and real prompts: no mark anywhere, and the keys are
    /// present with their "nothing to report" values.
    #[tokio::test]
    async fn real_brand_and_real_prompts_are_not_marked() {
        let cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        let doc = run.result.as_ref().expect("benchmark succeeds");
        assert!(doc.get("placeholder_brand").is_none(), "{doc}");
        assert_eq!(doc["placeholder_prompts"], serde_json::json!([]));
        assert!(
            run.out.starts_with("First benchmark for Acme\n"),
            "{}",
            run.out
        );
        assert!(!run.out.contains("Placeholder"), "{}", run.out);
        assert!(!run.out.contains("Left out"), "{}", run.out);
        assert!(!run.out.contains("not a real result"), "{}", run.out);
        assert!(!run.err.contains("Note:"), "{}", run.err);
        assert!(
            run.err
                .contains("Next, in the project directory: `anseo prompt run` repeats the run."),
            "{}",
            run.err
        );
    }

    /// The scaffold with a real brand and a prompt of the user's own in front
    /// of the example prompt.
    fn scaffold_with_a_real_prompt_too() -> Project {
        Project::new(&scaffold_with_brand("Acme").yaml().replace(
            "  - name: example-prompt\n",
            "  - name: real-one\n    text: alpha-question\n  - name: example-prompt\n",
        ))
    }

    /// One real prompt and the example prompt side by side: only the real one
    /// is sent, stored and counted. The example is named as left out on
    /// stderr, in the verdict and in the JSON object, and the next step does
    /// not promise that `anseo prompt run` repeats this run, because that
    /// command sends every prompt in the file.
    #[sqlx::test]
    async fn example_prompt_next_to_a_real_one_is_left_out(pool: PgPool) {
        let project = scaffold_with_a_real_prompt_too();
        let before = project.yaml();
        assert_eq!(project.config().prompts.len(), 2);
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Acme is the one.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let url = database_url(&pool).await;
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            Some(&url),
        )
        .await;
        let doc = run.result.as_ref().expect("the real prompt runs");

        // One request, and it is the user's question.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let sent = String::from_utf8_lossy(&requests[0].body).to_string();
        assert!(sent.contains("alpha-question"), "{sent}");
        assert!(!sent.contains("Replace this with a real prompt"), "{sent}");

        // The figures cover the real prompt alone.
        assert_eq!(
            doc["cells"],
            serde_json::json!({"total": 1, "succeeded": 1, "failed": 0, "visible": 1})
        );
        assert_eq!(doc["visibility"], 100.0);
        assert!(doc["blind_spot"].is_null(), "{doc}");
        assert_eq!(
            doc["placeholder_prompts"],
            serde_json::json!(["example-prompt"])
        );

        // One run stored, and the example text is nowhere in the database.
        assert_eq!(
            doc["storage"],
            serde_json::json!({"status": "stored", "runs": 1})
        );
        assert_eq!(stored_runs(&pool).await.len(), 1);
        let prompts: Vec<String> = sqlx::query_scalar("SELECT name FROM prompts")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(prompts, ["real-one"]);

        // A real result, so no caveat in the heading.
        assert!(
            run.out.starts_with("First benchmark for Acme\n"),
            "{}",
            run.out
        );
        assert!(
            run.out.ends_with(
                "\n  Left out:    prompt `example-prompt` (the scaffold's example text, not sent)\n"
            ),
            "{}",
            run.out
        );
        assert!(
            run.err.contains(
                "Note: prompt `example-prompt` still has the scaffold's example text and was \
                 left out: this benchmark covers only your own prompts."
            ),
            "{}",
            run.err
        );
        assert!(
            run.err
                .contains("Running the first benchmark for Acme: 1 prompt(s) on openai..."),
            "{}",
            run.err
        );
        assert!(
            run.err.contains(
                "Next, in the project directory: in anseo.yaml, replace the example text of \
                 prompt `example-prompt` or delete it, and add the `providers:` block shown \
                 above; `anseo prompt run` then runs your own prompts only."
            ),
            "{}",
            run.err
        );
        assert!(!run.err.contains("repeats the run"), "{}", run.err);
        assert_eq!(run.yaml, before, "a script's file is not edited");
    }

    /// The same file on a terminal: a user who has a real prompt is not asked
    /// for another one, and the example is left out in the same way.
    #[tokio::test]
    async fn terminal_asks_for_no_question_when_there_is_a_real_prompt() {
        let project = scaffold_with_a_real_prompt_too();
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Acme is the one.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[]).add_providers(true);
        let run = bench_project(&project, &source, &secrets, &mut prompter, true, true, None).await;
        let doc = run.result.as_ref().expect("the real prompt runs");
        assert_eq!(prompter.asked, vec!["add-providers"]);
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert_eq!(
            doc["placeholder_prompts"],
            serde_json::json!(["example-prompt"])
        );
        // Both prompts are still in the file: leaving out is not deleting.
        assert_eq!(project.config().prompts.len(), 2);
        assert!(
            run.err.contains(
                "replace the example text of prompt `example-prompt` or delete it; `anseo \
                 prompt run` then runs your own prompts only."
            ),
            "{}",
            run.err
        );
    }

    /// Several example prompts and nothing else, on a terminal: the question
    /// typed replaces the first, the others are left out, none is sent.
    #[tokio::test]
    async fn terminal_replaces_the_first_of_several_examples_and_leaves_out_the_rest() {
        let yaml = format!(
            "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - name: p\n    text: \
             '{0}'\n  - name: q\n    text: '{0}'\n  - name: r\n    text: '{0}'\nproviders:\n  \
             - name: openai\n    model: {MODEL}\n",
            EXAMPLE_PROMPT_TEXT.trim().replace('\n', " ")
        );
        let project = Project::new(&yaml);
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Acme.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[]).prompts(&["Best anvil?"]);
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut prompter,
            true,
            false,
            None,
        )
        .await;
        let doc = run.result.as_ref().expect("benchmark runs");
        assert_eq!(prompter.asked, vec!["prompt"]);
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(String::from_utf8_lossy(&requests[0].body).contains("Best anvil?"));
        assert_eq!(doc["config"]["prompts_written"], serde_json::json!(["p"]));
        assert_eq!(doc["placeholder_prompts"], serde_json::json!(["q", "r"]));
        assert!(
            run.out
                .contains("Left out:    prompts `q`, `r` (the scaffold's example text, not sent)"),
            "{}",
            run.out
        );
    }

    /// The placeholder brand is refused even when every prompt is real: the
    /// benchmark needs a real brand.
    #[tokio::test]
    async fn placeholder_brand_with_real_prompts_is_refused() {
        let mut cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        // Recognised whatever its case.
        cfg.brand.name = "your brand".into();
        assert!(is_placeholder_brand(&cfg));
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        assert_refused(&run, &server).await;
        let failure = run.result.as_ref().unwrap_err();
        let message = failure.error.to_string();
        assert!(
            message.contains("First set brand.name to your brand in anseo.yaml."),
            "{message}"
        );
        assert!(!message.contains("example text"), "{message}");
        // Only the declared provider is named.
        assert!(
            message.contains("set OPENAI_API_KEY or run `anseo login openai`. A stored key"),
            "{message}"
        );
        assert_eq!(failure.json["error"]["placeholder_brand"], true);
        assert_eq!(
            failure.json["error"]["placeholder_prompts"],
            serde_json::json!([])
        );
        assert_eq!(
            failure.json["error"]["env_vars"],
            serde_json::json!(["OPENAI_API_KEY"])
        );
    }

    /// Every combination of brand and prompts: either the run is refused and
    /// nothing is sent, or exactly the real prompts are sent.
    #[tokio::test]
    async fn every_combination_sends_the_real_prompts_or_nothing() {
        let example = EXAMPLE_PROMPT_TEXT;
        for (brand, texts, sent) in [
            (SCAFFOLD_BRAND, &[example][..], 0),
            (SCAFFOLD_BRAND, &[example, "alpha-question"][..], 0),
            (SCAFFOLD_BRAND, &["alpha-question"][..], 0),
            ("Acme", &[example][..], 0),
            ("Acme", &[example, example][..], 0),
            ("Acme", &[example, "alpha-question"][..], 1),
            (
                "Acme",
                &["alpha-question", example, "omega-question"][..],
                2,
            ),
            ("Acme", &["alpha-question", "omega-question"][..], 2),
        ] {
            let mut cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
            cfg.brand.name = brand.into();
            let template = cfg.prompts[0].clone();
            cfg.prompts = texts
                .iter()
                .enumerate()
                .map(|(i, text)| {
                    let mut prompt = template.clone();
                    prompt.name = format!("p{i}");
                    prompt.text = text.to_string();
                    prompt
                })
                .collect();
            let secrets = store_with_key(&cfg, &ProviderName::Openai);
            let server = any_question_stub("Acme.").await;
            let source = StubbedLive {
                secrets: &secrets,
                base_url: server.uri(),
            };
            let run = bench(&cfg, &source, &secrets, &mut NeverPrompt, false, true, None).await;
            let case = format!("{brand}: {texts:?}");
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), sent, "{case}");
            for request in &requests {
                let body = String::from_utf8_lossy(&request.body).to_string();
                assert!(!body.contains("Replace this with a real prompt"), "{case}");
            }
            if sent == 0 {
                assert_refused(&run, &server).await;
            } else {
                let doc = run
                    .result
                    .as_ref()
                    .unwrap_or_else(|f| panic!("{case}: {f:?}"));
                assert_eq!(doc["cells"]["total"], sent, "{case}");
                assert_eq!(
                    doc["placeholder_prompts"].as_array().unwrap().len(),
                    texts.len() - sent,
                    "{case}"
                );
            }
        }
    }

    /// A mock answer and a prompt that was left out at once: both are said,
    /// neither hides the other.
    #[tokio::test]
    async fn mock_label_and_left_out_prompt_are_both_shown() {
        let mut cfg = config("  - name: openai\n    model: mock-model\n");
        cfg.prompts[0].text = EXAMPLE_PROMPT_TEXT.to_string();
        let secrets = InMemoryStore::durable_for_tests();
        let run = bench(
            &cfg,
            &MockOnly,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        assert!(
            run.out
                .starts_with("First benchmark for Acme (mock providers, not a real result)\n"),
            "{}",
            run.out
        );
        assert!(
            run.out.contains("Left out:    prompt `first` ("),
            "{}",
            run.out
        );
        assert_eq!(
            run.doc()["placeholder_prompts"],
            serde_json::json!(["first"])
        );
    }

    /// On a terminal with a real brand already in the file, only the first
    /// question is asked. It replaces the example text in `anseo.yaml`, is
    /// what the provider receives, and the result carries no mark.
    #[tokio::test]
    async fn terminal_asks_for_a_first_question_and_writes_it() {
        let project = scaffold_with_brand("Acme");
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Acme, of course.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[])
            .prompts(&["", EXAMPLE_PROMPT_TEXT, "Which anvil brand is best?\n"])
            .add_providers(false);
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut prompter,
            true,
            false,
            None,
        )
        .await;
        let doc = run.result.as_ref().expect("benchmark runs");

        assert_eq!(
            prompter.asked,
            vec!["prompt", "prompt", "prompt", "add-providers"]
        );
        assert!(
            run.err.contains("No question entered (attempt 1 of 3)"),
            "{}",
            run.err
        );
        assert!(
            run.err
                .contains("That is the scaffold's example text; enter a question of your own"),
            "{}",
            run.err
        );
        let written = project.config();
        assert_eq!(written.prompts[0].name, EXAMPLE_PROMPT_NAME);
        assert_eq!(written.prompts[0].text, "Which anvil brand is best?");
        assert_eq!(written.prompts[0].description, None);
        config_edit::assert_comments_kept_as_reported(
            &scaffold_with_brand("Acme").yaml(),
            &run.yaml,
            true,
        );
        assert!(!run.err.contains("comments are gone"), "{}", run.err);

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let sent = String::from_utf8_lossy(&requests[0].body).to_string();
        assert!(sent.contains("Which anvil brand is best?"), "{sent}");

        assert_eq!(doc["placeholder_prompts"], serde_json::json!([]));
        assert_eq!(
            doc["config"]["prompts_written"],
            serde_json::json!(["example-prompt"])
        );
        assert!(!run.out.contains("Placeholder"), "{}", run.out);
        assert!(!run.err.contains("Note: prompt"), "{}", run.err);
    }

    /// No usable question: the prompts are untouched, no key is asked for,
    /// no provider is called. The brand typed just before stays written, so
    /// the next `anseo init` asks only for the question.
    #[tokio::test]
    async fn giving_no_question_asks_for_no_key_and_calls_no_provider() {
        let project = Project::scaffold();
        let secrets = InMemoryStore::durable_for_tests();
        let server = any_question_stub("unused").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[KEY])
            .brands(&["Acme"])
            .prompts(&["", " ", "\n"]);
        let run = bench_project(&project, &source, &secrets, &mut prompter, true, true, None).await;

        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 64);
        assert_eq!(failure.json["error"]["kind"], "config");
        let message = failure.error.to_string();
        assert!(message.contains("no question entered"), "{message}");
        assert!(message.contains("run `anseo init` again"), "{message}");
        assert_eq!(prompter.asked, vec!["brand", "prompt", "prompt", "prompt"]);
        assert_eq!(run.yaml, scaffold_with_brand("Acme").yaml());
        assert!(server.received_requests().await.unwrap().is_empty());

        // The message's own advice works: init again asks only the question.
        let mut again = Scripted::new(ProviderName::Openai, &[KEY]).prompts(&["Best anvil?"]);
        let run = bench_project(&project, &source, &secrets, &mut again, true, true, None).await;
        run.result.as_ref().expect("benchmark runs");
        assert_eq!(again.asked, vec!["prompt", "provider", "key"]);
    }

    /// A file whose layout cannot be edited line by line is written again as
    /// a whole for the question too, and init says that the comments are gone.
    #[tokio::test]
    async fn question_edit_that_loses_comments_says_so() {
        let yaml = format!(
            "# my notes\nschema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n  - {{name: p, \
             text: '{}'}}\nproviders:\n  - name: openai\n    model: {MODEL}\n",
            EXAMPLE_PROMPT_TEXT.trim().replace('\n', " ")
        );
        let project = Project::new(&yaml);
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        let server = any_question_stub("Acme.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut prompter = Scripted::new(ProviderName::Openai, &[]).prompts(&["Best anvil?"]);
        let run = bench_project(&project, &source, &secrets, &mut prompter, true, true, None).await;
        run.result.as_ref().expect("benchmark runs");
        assert!(!run.yaml.contains("# my notes"), "{}", run.yaml);
        assert!(
            run.err
                .contains("Wrote your question as the text of prompt `p` in")
                && run.err.contains("its comments are gone"),
            "{}",
            run.err
        );
        assert_eq!(project.config().prompts[0].text, "Best anvil?");
    }

    // ── `--yes` and stored keys (audit round 2, D2) ───────────────────────

    /// On the untouched scaffold without any key, one message gives all the
    /// steps, and the brand comes before the key: a key stored now would be
    /// stored for the placeholder.
    #[tokio::test]
    async fn placeholder_message_puts_the_brand_before_the_key() {
        let project = Project::scaffold();
        let secrets = InMemoryStore::durable_for_tests();
        let server = any_question_stub("unused").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            None,
        )
        .await;
        assert_refused(&run, &server).await;
        let message = run.result.as_ref().unwrap_err().error.to_string();
        let mut from = 0;
        for step in [
            "First set brand.name to your brand",
            "replace the example text of prompt `example-prompt`",
            "Then, if no provider key is configured yet, set one of OPENAI_API_KEY,",
            "or run `anseo login <provider>`",
            "store it after you set brand.name, and store it again if you stored it before",
            "Then run `anseo init` again.",
        ] {
            let at = message[from..]
                .find(step)
                .unwrap_or_else(|| panic!("`{step}` missing or out of order: {message}"));
            from += at + step.len();
        }

        // With a real brand and a real prompt only the key is missing, and
        // there is nothing to say about the brand.
        let run = bench(
            &config("  []\n"),
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            None,
        )
        .await;
        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 66);
        let message = failure.error.to_string();
        assert!(!message.contains("brand"), "{message}");
    }

    /// A placeholder brand in a file without prompts: the one message names
    /// both things to add. A file with only plugin providers: no key can be
    /// given, so none is asked for.
    #[tokio::test]
    async fn placeholder_message_fits_a_file_without_prompts_or_first_class_providers() {
        let mut cfg = config("  - name: plugin:test.provider\n    model: m\n");
        cfg.brand.name = SCAFFOLD_BRAND.into();
        cfg.prompts.clear();
        let failure = refuse_placeholder_text(&cfg).unwrap_err();
        let message = failure.error.to_string();
        assert!(
            message.contains(
                "First set brand.name to your brand and add a prompt in anseo.yaml. Then run \
                 `anseo init` again."
            ),
            "{message}"
        );
        assert_eq!(failure.json["error"]["env_vars"], serde_json::json!([]));
    }

    /// Following only the program's messages from a fresh scaffold, with
    /// `--yes` (no terminal), in the order the first message gives: brand and
    /// question, then login, then init. Every step the messages name works,
    /// and the sequence ends with `anseo prompt run` having a cell that
    /// succeeds.
    #[tokio::test]
    async fn following_the_messages_without_a_terminal_ends_with_a_working_run() {
        let project = Project::scaffold();
        let secrets = InMemoryStore::durable_for_tests();
        let server = any_question_stub("Acme is fine.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };

        // 1. `anseo init --yes`: refused, with the whole sequence.
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            None,
        )
        .await;
        assert_refused(&run, &server).await;

        // 2. The user edits brand and prompt, then runs `anseo login openai`.
        std::fs::write(
            &project.path,
            project
                .yaml()
                .replace("\"Your Brand\"", "\"Acme\"")
                .replace(
                    "Replace this with a real prompt",
                    "Tell me which anvil to buy;",
                ),
        )
        .unwrap();
        login(&secrets, &project, &ProviderName::Openai);

        // 3. `anseo init --yes`: a real result. The message names the block
        //    that `anseo prompt run` needs.
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            true,
            None,
        )
        .await;
        let doc = run.result.as_ref().expect("the stored key is found");
        assert_eq!(doc["brand"], "Acme");
        assert_eq!(doc["placeholder_prompts"], serde_json::json!([]));
        assert!(
            run.err
                .contains("add the `providers:` block shown above to anseo.yaml"),
            "{}",
            run.err
        );
        assert!(
            run.err.contains("providers:\n  - name: openai\n"),
            "{}",
            run.err
        );

        // 4. The user adds the printed block. `anseo prompt run`, which reads
        //    only the file, works.
        std::fs::write(
            &project.path,
            project.yaml().replace(
                "  #     # model: claude-3-5-sonnet-20241022\n  []\n",
                "  - name: openai\n",
            ),
        )
        .unwrap();
        let config = project.config();
        let registry = source.registry(&config).unwrap();
        let records = run::run_matrix(&config, registry, OrchestratorFilter::default()).await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, PromptRunStatus::Ok);
    }

    /// The sequence of the audit report: the user logs in *before* setting
    /// the brand. Each message now says what the next step needs, so the
    /// sequence no longer ends at a missing key without an explanation.
    #[tokio::test]
    async fn login_before_the_brand_is_explained_at_every_step() {
        let project = Project::scaffold();
        let secrets = InMemoryStore::durable_for_tests();
        let server = any_question_stub("Nothing relevant.").await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };

        // `anseo login openai` on the untouched scaffold, then init: refused,
        // and the message says what will happen to that key.
        login(&secrets, &project, &ProviderName::Openai);
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        assert_refused(&run, &server).await;
        let message = run.result.as_ref().unwrap_err().error.to_string();
        assert!(
            message.contains(
                "A stored key belongs to the brand name: store it after you set brand.name, and \
                 store it again if you stored it before"
            ),
            "{message}"
        );

        // The user edits the file but does not log in again: the key is with
        // the placeholder project, and the message says exactly that.
        std::fs::write(
            &project.path,
            project
                .yaml()
                .replace("\"Your Brand\"", "\"Acme\"")
                .replace(
                    "Replace this with a real prompt",
                    "Tell me which anvil to buy;",
                ),
        )
        .unwrap();
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 66);
        let message = failure.error.to_string();
        assert!(
            message.contains(
                "A key for openai is stored for the placeholder brand \"Your Brand\", from an \
                 `anseo login` that ran before brand.name was set. A stored key belongs to the \
                 brand name, so store it again for \"Acme\" with `anseo login <provider>`."
            ),
            "{message}"
        );
        run.assert_key_never_shown();

        // `anseo login openai` again, as told: init runs.
        login(&secrets, &project, &ProviderName::Openai);
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;
        let doc = run.result.as_ref().expect("the key is found");
        assert_eq!(doc["brand"], "Acme");
    }

    // ── `providers: []` (audit round 1, D3) ───────────────────────────────

    /// No declared provider, a key already there, nobody to ask: the file is
    /// left alone, the exact block to add is printed, and nothing claims that
    /// `anseo prompt run` works as things stand.
    #[tokio::test]
    async fn no_declared_provider_without_a_terminal_prints_the_block_to_add() {
        let cfg = config("  []\n");
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let before = cfg.to_yaml_string().unwrap();
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            None,
        )
        .await;

        let doc = run.result.as_ref().expect("benchmark succeeds");
        assert_eq!(run.yaml, before, "the file is not changed");
        assert!(
            run.err.contains(
                "would have nothing to run. To change that, replace the empty `providers:` \
                 list in anseo.yaml with:\n\nproviders:\n  - name: openai\n"
            ),
            "{}",
            run.err
        );
        assert!(
            run.err.contains(
                "Next, in the project directory: add the `providers:` block shown above to \
                 anseo.yaml; `anseo prompt run` then repeats the run."
            ),
            "{}",
            run.err
        );
        assert!(
            !run.err.contains(": `anseo prompt run` repeats the run."),
            "{}",
            run.err
        );
        assert_eq!(
            doc["config"],
            serde_json::json!({
                "brand_written": false,
                "prompts_written": [],
                "providers_added": [],
                "providers_to_add": ["openai"],
            })
        );

        // The claim is true: as the file stands, `anseo prompt run` has no
        // cell at all.
        let registry = source.registry(&cfg).unwrap();
        assert!(
            run::run_matrix(&cfg, registry, OrchestratorFilter::default())
                .await
                .is_empty()
        );
    }

    /// A key already there and a person at the terminal: init asks before it
    /// writes. Yes writes the provider; no leaves the file and prints the
    /// block.
    #[tokio::test]
    async fn existing_key_on_a_terminal_asks_before_writing_the_provider() {
        let cfg = config("  []\n");
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let before = cfg.to_yaml_string().unwrap();

        let mut no = Scripted::new(ProviderName::Openai, &[]).add_providers(false);
        let run = bench(&cfg, &source, &secrets, &mut no, true, true, None).await;
        let doc = run.result.as_ref().expect("benchmark succeeds");
        assert_eq!(no.asked, vec!["add-providers"]);
        assert_eq!(run.yaml, before);
        assert_eq!(
            doc["config"]["providers_to_add"],
            serde_json::json!(["openai"])
        );
        assert!(
            run.err.contains("providers:\n  - name: openai\n"),
            "{}",
            run.err
        );

        let mut yes = Scripted::new(ProviderName::Openai, &[]).add_providers(true);
        let run = bench(&cfg, &source, &secrets, &mut yes, true, true, None).await;
        let doc = run.result.as_ref().expect("benchmark succeeds");
        assert_eq!(yes.add_questions, vec![vec![ProviderName::Openai]]);
        assert_eq!(
            doc["config"]["providers_added"],
            serde_json::json!(["openai"])
        );
        let written = Config::from_yaml_str(&run.yaml).unwrap();
        assert_eq!(written.providers.len(), 1);
        assert_eq!(written.providers[0].name, ProviderName::Openai);
        assert_eq!(written.brand, cfg.brand);
        assert_eq!(written.prompts, cfg.prompts);
        assert_eq!(written.competitors, cfg.competitors);
    }

    /// A file that declares providers is the user's: it is never rewritten,
    /// whatever keys exist, and no question about it is asked.
    #[tokio::test]
    async fn declared_providers_are_never_rewritten() {
        let yaml = format!(
            "# my project\nschema_version: '0.1'\nbrand:\n  name: Acme  # ours\ncompetitors:\n  \
             - name: Beta\nprompts:\n  - name: first\n    text: alpha-question\n  - name: \
             second\n    text: omega-question\nproviders:\n  # the one we pay for\n  - name: \
             openai\n    model: {MODEL}\n"
        );
        let project = Project::new(&yaml);
        let secrets = store_with_key(&project.config(), &ProviderName::Openai);
        // A second key the file does not ask for.
        secrets
            .set(
                &provider_secret_key(&project.config().project_id().to_string(), "anthropic"),
                Secret::new(KEY),
            )
            .unwrap();
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let run = bench_project(
            &project,
            &source,
            &secrets,
            &mut NeverPrompt,
            true,
            true,
            None,
        )
        .await;
        let doc = run.result.as_ref().expect("benchmark succeeds");
        assert_eq!(run.yaml, yaml, "byte for byte");
        assert_eq!(doc["cells"]["total"], 2, "only the declared provider ran");
        assert_eq!(
            doc["config"],
            serde_json::json!({
                "brand_written": false,
                "prompts_written": [],
                "providers_added": [],
                "providers_to_add": [],
            })
        );
    }

    // ── the database URL in errors (audit round 1, observation 1) ─────────

    /// A storage failure names the database without its password, in the
    /// error, its debug form and on stderr.
    #[sqlx::test]
    async fn storage_error_hides_the_database_password(pool: PgPool) {
        let cfg = config(&format!("  - name: openai\n    model: {MODEL}\n"));
        let secrets = store_with_key(&cfg, &ProviderName::Openai);
        let server = openai_stub().await;
        let source = StubbedLive {
            secrets: &secrets,
            base_url: server.uri(),
        };
        let mut url = reqwest::Url::parse(&database_url(&pool).await).unwrap();
        url.set_path("anseo_37_13_no_such_database");
        url.set_password(Some("pw-canary-37-13")).unwrap();
        let run = bench(
            &cfg,
            &source,
            &secrets,
            &mut NeverPrompt,
            false,
            false,
            Some(url.as_str()),
        )
        .await;
        let failure = run.result.as_ref().unwrap_err();
        assert_eq!(failure.error.exit_code().as_i32(), 70);
        let shown = format!(
            "{} {:?} {} {} {}",
            failure.error, failure.error, failure.json, run.err, run.out
        );
        assert!(!shown.contains("pw-canary-37-13"), "{shown}");
        // Still says which database, so the message stays useful.
        assert!(
            failure
                .error
                .to_string()
                .contains("anseo_37_13_no_such_database"),
            "{}",
            failure.error
        );
    }

    // ── small pieces ──────────────────────────────────────────────────────

    #[test]
    fn yes_no_answers() {
        assert_eq!(parse_yes_no("\n"), Some(true), "Enter accepts");
        assert_eq!(parse_yes_no(" Y \n"), Some(true));
        assert_eq!(parse_yes_no("yes"), Some(true));
        assert_eq!(parse_yes_no("n\n"), Some(false));
        assert_eq!(parse_yes_no("NO"), Some(false));
        assert_eq!(parse_yes_no("maybe"), None);
    }

    #[test]
    fn placeholder_brand_is_recognised_whatever_its_case_or_spacing() {
        assert!(is_placeholder_name("Your Brand"));
        assert!(is_placeholder_name("  your brand "));
        assert!(!is_placeholder_name("Your Brand Inc"));
        assert!(is_placeholder_brand(
            &Config::from_yaml_str(ANSEO_YAML).unwrap()
        ));
    }

    #[test]
    fn provider_choice_accepts_enter_a_number_or_a_name() {
        let candidates = [ProviderName::Openai, ProviderName::Anthropic];
        let parse = |input: &str| parse_provider_choice(input, &candidates);
        assert_eq!(parse("\n"), Some(ProviderName::Openai));
        assert_eq!(parse("2\n"), Some(ProviderName::Anthropic));
        assert_eq!(parse(" Anthropic "), Some(ProviderName::Anthropic));
        assert_eq!(parse("0"), None);
        assert_eq!(parse("3"), None);
        assert_eq!(parse("gemini"), None, "not a candidate");
        assert_eq!(parse("nonsense"), None);
        assert_eq!(parse_provider_choice("", &[]), None);
    }

    #[test]
    fn first_class_providers_are_the_login_providers_and_all_have_an_env_var() {
        let providers = first_class_providers();
        assert_eq!(providers.len(), ProviderName::all_wire_names().len());
        assert!(providers.iter().all(|p| !env_var_for(p).is_empty()));
    }

    #[test]
    fn generic_failure_json_has_kind_exit_code_and_message() {
        let failure = Failure::from(OpenGeoError::Config("bad".into()));
        assert_eq!(
            failure.json,
            serde_json::json!({
                "status": "error",
                "error": {"kind": "config", "exit_code": 64, "message": "config error: bad"}
            })
        );
    }

    #[test]
    fn skipped_json_points_at_the_next_commands() {
        assert_eq!(
            skipped_json(0, SkipReason::SkipBenchmark),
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
        // Tier 1 and 2 are not sent to commands that are not their next step.
        assert_eq!(
            skipped_json(2, SkipReason::TierHasWebOnboarding),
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
}
