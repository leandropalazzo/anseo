//! Tier 0 first benchmark, run at the end of `anseo init` (Story 37.13).
//!
//! Tier 0 has no server and no web onboarding, so `anseo init` itself takes
//! the project to a first real result:
//!
//! 1. Make sure a provider key exists. Without one, ask for it on an
//!    interactive terminal ([`KeyPrompter`]) and store it in the secret chain
//!    `anseo login` uses; otherwise fail and name the environment variables.
//! 2. Run every (prompt × provider) cell through
//!    [`crate::commands::run::run_matrix`], the run path of `anseo prompt run`.
//! 3. Store the records through the same persistence path when a database URL
//!    is given. Each record keeps the `source` its provider gave it
//!    (Story 37.15): this module never sets or overrides it.
//! 4. Derive and show the [`Verdict`].
//!
//! # Which providers run
//!
//! The providers declared under `providers:` in `anseo.yaml`. A project that
//! declares none (the scaffold does not) is benchmarked against every
//! first-class provider that has a key of its own, each with its default
//! model. A key counts as configured when at least one provider of that set
//! can be given a client.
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

use anseo_core::config::DEFAULT_PROVIDER_TIMEOUT_SECONDS;
use anseo_core::{
    default_chain, provider_secret_key, Config, OpenGeoError, ProviderConfig, ProviderErrorKind,
    ProviderName, Secret, SecretStore,
};
use anseo_providers::registry::{env_var_for, resolve_provider_secret};
use anseo_providers::{OrchestratorFilter, PromptRunStatus, ProviderRegistry};

use crate::commands::run;
use crate::verdict::{Provenance, Verdict};

/// The brand name `anseo init` scaffolds. A benchmark of it measures nothing.
const SCAFFOLD_BRAND: &str = "Your Brand";

/// How many times the key prompt is repeated after an empty entry.
const MAX_KEY_ATTEMPTS: usize = 3;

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

/// The JSON object for a run that ended without a benchmark, by design.
pub fn skipped_json(tier: u8, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "status": "skipped",
        "tier": tier,
        "reason": reason,
        "next_steps": ["anseo login <provider>", "anseo prompt run"],
    })
}

/// Terminal interaction of the key collection (AC1).
pub trait KeyPrompter {
    /// Ask which of `candidates` to use.
    fn choose_provider(
        &mut self,
        candidates: &[ProviderName],
    ) -> Result<ProviderName, OpenGeoError>;
    /// Ask for the API key of `provider`. The input must not be echoed.
    fn read_api_key(&mut self, provider: &ProviderName) -> Result<String, OpenGeoError>;
}

/// The real terminal: the provider list and prompt go to stderr, the choice
/// is read from stdin, the key is read without echo.
pub struct TerminalPrompter;

impl KeyPrompter for TerminalPrompter {
    fn choose_provider(
        &mut self,
        candidates: &[ProviderName],
    ) -> Result<ProviderName, OpenGeoError> {
        eprintln!("No provider API key is configured. Which provider do you want to use?");
        for (idx, provider) in candidates.iter().enumerate() {
            eprintln!("  {}) {provider}", idx + 1);
        }
        loop {
            eprint!("Provider [1]: ");
            std::io::stderr()
                .flush()
                .map_err(|e| OpenGeoError::Auth(format!("failed to write the prompt: {e}")))?;
            let mut line = String::new();
            let read = std::io::stdin()
                .lock()
                .read_line(&mut line)
                .map_err(|e| OpenGeoError::Auth(format!("failed to read the provider: {e}")))?;
            if read == 0 {
                return Err(OpenGeoError::Auth(
                    "input closed before a provider was chosen".into(),
                ));
            }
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

/// Run the first benchmark of `config` and show its verdict.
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

    let (config, registry) = match probe(config, providers)? {
        Probe::Ready { config, registry } => (*config, registry),
        Probe::NeedsKey(candidates) => {
            if !options.interactive {
                return Err(no_key_failure(&candidates));
            }
            let project_id = config.project_id().to_string();
            let chosen = collect_key(&candidates, &project_id, prompter, secrets, err)?;
            match probe(config, providers)? {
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
    let config = &config;

    if config.brand.name == SCAFFOLD_BRAND {
        note(
            err,
            &format!(
                "Note: anseo.yaml still has the placeholder brand \"{SCAFFOLD_BRAND}\". This \
                 benchmark measures the placeholder; edit brand, competitors and prompts, then \
                 run `anseo init` again or `anseo prompt run`."
            ),
        );
    }
    let provider_names: Vec<String> = config
        .providers
        .iter()
        .map(|p| p.name.to_string())
        .collect();
    note(
        err,
        &format!(
            "Running the first benchmark for {}: {} prompt(s) on {}...",
            config.brand.name,
            config.prompts.len(),
            provider_names.join(", ")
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
    doc.insert(
        "storage".into(),
        serde_json::json!({ "status": storage_status, "runs": stored_runs }),
    );
    let doc = serde_json::Value::Object(doc);

    if !options.json {
        writeln!(out, "{}\n{storage_line}", verdict.render_human())
            .and_then(|()| out.flush())
            .map_err(|e| OpenGeoError::Internal(anyhow::anyhow!("writing the verdict: {e}")))?;
    }

    let failure_summary = summarize_failures(&records);
    if verdict.cells.failed > 0 {
        note(
            err,
            &format!(
                "Warning: {} of {} cells failed ({failure_summary}). Failed cells are left out \
                 of the percentages. `anseo prompt run` repeats the run.",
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
                     `anseo prompt run`",
                    verdict.cells.total
                ),
            },
            json: doc,
        });
    }
    if let Some(error) = storage_error {
        return Err(Failure { error, json: doc });
    }

    note(
        err,
        "Next: `anseo prompt run` repeats the run; `anseo report generate` summarizes stored runs.",
    );
    Ok(doc)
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
            return Ok(Probe::NeedsKey(first_class_providers()));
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
    let candidates: Vec<ProviderName> = config
        .providers
        .iter()
        .filter(|p| !p.name.is_plugin())
        .map(|p| p.name.clone())
        .collect();
    if candidates.is_empty() {
        return Err(OpenGeoError::Config(
            "anseo.yaml declares only plugin providers, which `anseo init` cannot benchmark. \
             Declare a first-class provider, or pass --skip-benchmark."
                .into(),
        ));
    }
    Ok(Probe::NeedsKey(candidates))
}

/// AC2: no key and nobody to ask. Names the environment variable of every
/// provider a key could be given for.
fn no_key_failure(candidates: &[ProviderName]) -> Failure {
    let env_vars: Vec<&str> = candidates.iter().map(env_var_for).collect();
    let names: Vec<String> = candidates.iter().map(ToString::to_string).collect();
    let how = match (env_vars.as_slice(), names.as_slice()) {
        ([var], [name]) => format!("Set {var} or run `anseo login {name}`"),
        _ => format!(
            "Set one of {} or run `anseo login <provider>` (one of: {})",
            env_vars.join(", "),
            names.join(", ")
        ),
    };
    let error = OpenGeoError::Auth(format!(
        "no provider API key is configured, so the first benchmark cannot run. {how}, then run \
         `anseo init` again. Pass --skip-benchmark to finish without a benchmark."
    ));
    let mut extra = serde_json::Map::new();
    extra.insert("env_vars".into(), serde_json::json!(env_vars));
    extra.insert("providers".into(), serde_json::json!(names));
    let json = error_json("no_provider_key", &error, extra);
    Failure { error, json }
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
            candidates
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }

    let mut secret = None;
    for attempt in 1..=MAX_KEY_ATTEMPTS {
        let entered = prompter.read_api_key(&provider)?;
        let trimmed = entered.trim();
        if !trimmed.is_empty() {
            secret = Some(Secret::new(trimmed.to_string()));
            break;
        }
        note(
            err,
            &format!("No key entered (attempt {attempt} of {MAX_KEY_ATTEMPTS})."),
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
        fn choose_provider(&mut self, _: &[ProviderName]) -> Result<ProviderName, OpenGeoError> {
            panic!("the provider prompt must not be shown");
        }
        fn read_api_key(&mut self, _: &ProviderName) -> Result<String, OpenGeoError> {
            panic!("the key prompt must not be shown");
        }
    }

    /// Answers the prompts from a script and records what it was asked.
    struct Scripted {
        provider: ProviderName,
        keys: VecDeque<&'static str>,
        offered: Vec<Vec<ProviderName>>,
        key_prompts: usize,
    }

    impl Scripted {
        fn new(provider: ProviderName, keys: &[&'static str]) -> Self {
            Self {
                provider,
                keys: keys.iter().copied().collect(),
                offered: Vec::new(),
                key_prompts: 0,
            }
        }
    }

    impl KeyPrompter for Scripted {
        fn choose_provider(
            &mut self,
            candidates: &[ProviderName],
        ) -> Result<ProviderName, OpenGeoError> {
            self.offered.push(candidates.to_vec());
            Ok(self.provider.clone())
        }
        fn read_api_key(&mut self, _: &ProviderName) -> Result<String, OpenGeoError> {
            self.key_prompts += 1;
            Ok(self.keys.pop_front().expect("scripted key").to_string())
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

    struct Run {
        result: Result<serde_json::Value, Failure>,
        out: String,
        err: String,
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

    async fn bench(
        config: &Config,
        providers: &dyn ProviderSource,
        secrets: &dyn SecretStore,
        prompter: &mut dyn KeyPrompter,
        interactive: bool,
        json: bool,
        database_url: Option<&str>,
    ) -> Run {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let result = run_first_benchmark(
            config,
            BenchmarkOptions {
                json,
                interactive,
                database_url,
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
        let failure = no_key_failure(&[ProviderName::Mistral]);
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
        assert_eq!(prompter.key_prompts, MAX_KEY_ATTEMPTS);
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

    // ── small pieces ──────────────────────────────────────────────────────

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
            skipped_json(0, "skip_benchmark"),
            serde_json::json!({
                "status": "skipped",
                "tier": 0,
                "reason": "skip_benchmark",
                "next_steps": ["anseo login <provider>", "anseo prompt run"],
            })
        );
    }
}
