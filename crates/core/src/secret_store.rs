//! Pluggable secret-storage backends for provider API keys (FR-7, FR-8, FR-11).
//!
//! Three backends ship in Phase 1:
//!
//! 1. [`KeyringStore`] — OS keychain via the `keyring` crate. Primary backend
//!    on desktop OSes (macOS Keychain, Linux Secret Service, Windows
//!    Credential Manager).
//! 2. [`AgeFileStore`] — age-passphrase-encrypted file. Fallback for headless
//!    environments (CI runners, ssh-only servers) where no Secret Service
//!    daemon is reachable. Passphrase read from `ANSEO_KEYRING_PASSPHRASE`.
//! 3. [`InMemoryStore`] — process-local map. Used by integration tests and as
//!    a last-ditch fallback inside `ChainedStore` so a test or one-shot CI
//!    command can run without touching disk.
//!
//! [`ChainedStore`] composes these: try keyring → fall back to age-file →
//! ultimately to in-memory.
//!
//! # One mechanism, two key classes (Stories 36.7 + 39.1b)
//!
//! The [`SecretStore`] abstraction is shared by **two distinct key classes**,
//! each with its own namespace:
//!
//! | Key class       | Storage key shape              | Owner                             |
//! |-----------------|--------------------------------|-----------------------------------|
//! | Provider secret | `<project_id>:<provider>`      | [`provider_secret_key`] (this module) |
//! | Benchmark KEK   | `benchmark-kek:<project_id>`  | `anseo_benchmark::kek_secret_key` |
//!
//! The namespaces are structurally disjoint: a `ProjectId` is a 26-character
//! Crockford base32 ULID; the literal `"benchmark-kek"` is 13 characters and
//! contains a hyphen, which is not valid in a ULID. Therefore a provider key
//! can **never** alias a KEK key, and vice versa — even when the same
//! `project_id` string appears in both.
//!
//! The constant [`BENCHMARK_KEK_KEY_PREFIX`] is declared here (rather than in
//! `anseo-benchmark`) so the provider-key call site can document and enforce
//! the non-collision invariant without creating a circular dependency.
//!
//! ## Durability semantics
//!
//! - **Benchmark KEKs** are written with [`SecretStore::set_durable`], which
//!   refuses to store key material in an ephemeral (in-memory) leg. A KEK lost
//!   on restart would render every contribution it sealed permanently
//!   undecryptable, so the durable-or-fail guard is mandatory.
//! - **Provider secrets** are written with [`SecretStore::set`]. Durability is
//!   the operator's responsibility; the API does not gate on it because a lost
//!   provider key can simply be re-entered, unlike a lost KEK.
//!
//! # NFR-6 redaction posture
//!
//! Every backend stores secrets via [`Secret`]. The `expose()` call is the
//! only legal path to the raw string; callers wrap immediately on retrieval
//! (see `apps/cli/src/commands/login.rs`). `Debug` of any backend type
//! intentionally omits the underlying map.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use thiserror::Error;
use uuid::Uuid;

use crate::{legacy_compat, Secret};

/// Service identifier used by the `keyring` backend. Stable across versions
/// so a user's stored keys survive upgrades.
pub const KEYRING_SERVICE: &str = "anseo";

/// Environment variable that supplies the age passphrase for
/// [`AgeFileStore`].
pub const AGE_PASSPHRASE_ENV: &str = "ANSEO_KEYRING_PASSPHRASE";

/// Deprecated alias for [`AGE_PASSPHRASE_ENV`]. Accepted for one release;
/// will be removed in the next major version.
#[deprecated(since = "0.7.0", note = "use ANSEO_KEYRING_PASSPHRASE instead")]
pub const AGE_PASSPHRASE_ENV_LEGACY: &str = crate::legacy_compat::LEGACY_KEYRING_PASSPHRASE_ENV[0];

/// Errors returned by any [`SecretStore`] backend.
///
/// `Display` is one-line and never includes the secret value.
#[derive(Debug, Error)]
pub enum SecretStoreError {
    #[error("backend `{backend}` reported: {message}")]
    Backend {
        backend: &'static str,
        message: String,
    },

    #[error("`{provider}` secret not found")]
    NotFound { provider: String },

    #[error("io error in `{backend}` backend: {source}")]
    Io {
        backend: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid passphrase for age-encrypted secrets file")]
    InvalidPassphrase,

    #[error("`{}` not set (required for age file fallback)", AGE_PASSPHRASE_ENV)]
    MissingPassphrase,

    /// `set_durable` was asked to persist a secret but no durable backend
    /// (keyring or age-file) accepted the write — only an ephemeral in-memory
    /// leg was available. Surfacing this instead of silently succeeding lets
    /// callers that require durability (e.g. benchmark KEK creation) fail
    /// loudly rather than orphan key material on the next restart.
    #[error("no durable secret backend accepted the write (only ephemeral storage was available)")]
    NoDurableBackend,

    #[error("KMS operation failed: {0}")]
    Kms(String),

    #[error("encrypted secret record is malformed: {0}")]
    MalformedEnvelope(String),
}

impl From<SecretStoreError> for crate::AnseoError {
    fn from(err: SecretStoreError) -> Self {
        crate::AnseoError::Auth(err.to_string())
    }
}

// ---------- Provider-secret key namespacing (Story 36.7) ----------
//
// Provider API keys were originally keyed in ONE global namespace by the bare
// `provider` wire name (e.g. `"openai"`). Multi-project (Epic 36) needs each
// project to carry its own provider credentials, so we introduce a
// project-scoped key:
//
//     "<project_id>:<provider>"
//
// The legacy bare-`provider` key is retained as a back-compat READ fallback so
// existing single-project deployments keep resolving (see
// [`get_provider_secret`]).
//
// IMPORTANT: this namespace is intentionally DISTINCT from the benchmark
// envelope-encryption KEK namespace (Story 39.1), which keys KEKs as
// `"benchmark-kek:<project_id>"`. Provider keys lead with the raw `ProjectId`
// (a ULID), and a ULID can never equal the literal `"benchmark-kek"`, so the
// two namespaces can never alias one another. The constant below records the
// reserved benchmark prefix so this invariant is documented at the provider
// call site too.

/// Reserved key prefix owned by the benchmark KEK namespace (Story 39.1,
/// `crates/benchmark/src/crypto.rs`). Provider-secret keys MUST NOT use this
/// prefix; the project-scoped provider key shape (`<project_id>:<provider>`)
/// cannot collide with it because a `ProjectId` is a ULID and never equals the
/// literal `"benchmark-kek"`.
pub const BENCHMARK_KEK_KEY_PREFIX: &str = "benchmark-kek";

/// Build the project-scoped storage key for a provider secret.
///
/// The shape is `"<project_id>:<provider>"`. Use this everywhere a
/// project-scoped provider secret is read or written so the namespacing stays
/// consistent across the CLI, API, and worker.
pub fn provider_secret_key(project_id: &str, provider: &str) -> String {
    format!("{project_id}:{provider}")
}

/// Read a provider secret with project-scoped → legacy-global fallback.
///
/// Resolution order:
/// 1. Project-scoped key `"<project_id>:<provider>"`.
/// 2. Legacy global key `"<provider>"` (back-compat for deployments that
///    stored keys before per-project keying existed).
///
/// Returns [`SecretStoreError::NotFound`] (naming the bare `provider`) only
/// when neither key resolves. Any non-`NotFound` store error short-circuits.
pub fn get_provider_secret(
    store: &dyn SecretStore,
    project_id: &str,
    provider: &str,
) -> Result<Secret, SecretStoreError> {
    let scoped = provider_secret_key(project_id, provider);
    match store.get(&scoped) {
        Ok(s) => Ok(s),
        Err(SecretStoreError::NotFound { .. }) => store.get(provider),
        Err(other) => Err(other),
    }
}

/// Write a provider secret under the project-scoped namespace.
///
/// Writes always target the project-scoped key; the legacy global key is never
/// written (it only exists as a read fallback for pre-existing deployments).
pub fn set_provider_secret(
    store: &dyn SecretStore,
    project_id: &str,
    provider: &str,
    secret: Secret,
) -> Result<(), SecretStoreError> {
    store.set(&provider_secret_key(project_id, provider), secret)
}

/// Remove a provider secret from the project-scoped namespace.
///
/// Removes only the project-scoped key (`"<project_id>:<provider>"`). The
/// legacy global key (bare `"<provider>"`, if any) is left untouched — it is
/// managed separately and is considered a deployment-wide bootstrap credential
/// rather than a per-project secret.
///
/// Idempotent: removing a provider that was never set returns `Ok(())`.
pub fn remove_provider_secret(
    store: &dyn SecretStore,
    project_id: &str,
    provider: &str,
) -> Result<(), SecretStoreError> {
    store.remove(&provider_secret_key(project_id, provider))
}

/// Common interface every secret backend implements.
pub trait SecretStore: Send + Sync {
    fn get(&self, provider: &str) -> Result<Secret, SecretStoreError>;
    fn set(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError>;
    /// Delete a provider's stored secret. Idempotent: removing a provider
    /// with no stored secret returns `Ok(())`. After a successful `remove`,
    /// a subsequent `get` for the same provider returns
    /// [`SecretStoreError::NotFound`].
    fn remove(&self, provider: &str) -> Result<(), SecretStoreError>;
    /// Like [`Self::get`], for callers that must not mistake an unreadable
    /// backend for an absent secret. By default this is `get`; a backend whose
    /// `get` can report an unreadable store as [`SecretStoreError::NotFound`]
    /// must override it.
    fn get_strict(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        self.get(provider)
    }
    /// Short human-readable backend name for logs (NEVER the secret).
    fn backend_name(&self) -> &'static str;

    /// Whether a successful `set` on this backend survives process restart.
    /// Disk/OS-keychain backends are durable; the in-memory leg is not.
    /// Defaults to `true` so any real persistent backend need not override it.
    fn is_durable(&self) -> bool {
        true
    }

    /// Like [`SecretStore::set`], but guarantees the write landed in a
    /// **durable** backend (one whose [`SecretStore::is_durable`] is `true`).
    /// Returns [`SecretStoreError::NoDurableBackend`] when the only backend
    /// able to accept the write is ephemeral.
    ///
    /// The default implementation covers single backends: persist, then check
    /// durability. [`ChainedStore`] overrides this to skip non-durable legs
    /// entirely so it never writes irrecoverable key material to memory.
    fn set_durable(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        if !self.is_durable() {
            return Err(SecretStoreError::NoDurableBackend);
        }
        self.set(provider, secret)
    }
}

/// Story 23.1 — KMS client seam for per-org envelope encryption.
///
/// Production deployments can implement this against AWS KMS or another cloud
/// KMS. Tests use an in-memory implementation that preserves the contract:
/// data keys are wrapped by a CMK, re-wrapped on rotation, and unwrapped only
/// when runtime execution needs plaintext.
pub trait KmsClient: Send + Sync {
    fn generate_data_key(
        &self,
        org_id: Uuid,
        cmk_id: &str,
    ) -> Result<WrappedDataKey, SecretStoreError>;
    fn unwrap_data_key(&self, wrapped_key: &WrappedDataKey) -> Result<Vec<u8>, SecretStoreError>;
    fn rewrap_data_key(
        &self,
        wrapped_key: &WrappedDataKey,
        new_cmk_id: &str,
    ) -> Result<WrappedDataKey, SecretStoreError>;
}

/// KMS-wrapped data key metadata. `ciphertext` is opaque to the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrappedDataKey {
    pub cmk_id: String,
    pub ciphertext: Vec<u8>,
}

#[derive(Clone, Debug)]
struct OrgSecretEnvelope {
    wrapped_dek: WrappedDataKey,
    nonce_b64: String,
    ciphertext_b64: String,
    last_rotated: std::time::SystemTime,
}

/// Write-only surface for org-scoped provider/webhook secrets.
///
/// There is intentionally no public `get`: external API/UI/CLI code can set,
/// rotate, test existence, and inspect rotation metadata only. The runtime
/// decrypt path lives on [`RuntimeSecretResolver`] and is for worker/provider
/// execution only.
pub trait WriteOnlyOrgSecretStore: Send + Sync {
    fn put(&self, key: &str, secret: Secret) -> Result<(), SecretStoreError>;
    fn rotate(&self, key: &str, secret: Secret) -> Result<(), SecretStoreError>;
    fn remove(&self, key: &str) -> Result<(), SecretStoreError>;
    fn exists(&self, key: &str) -> Result<bool, SecretStoreError>;
    fn last_rotated(&self, key: &str) -> Result<Option<std::time::SystemTime>, SecretStoreError>;
}

/// Worker/provider-only decrypt seam. Do not expose this from HTTP, CLI, UI,
/// export, or serializable DTOs.
pub trait RuntimeSecretResolver: Send + Sync {
    fn decrypt_for_runtime(&self, key: &str) -> Result<Secret, SecretStoreError>;
}

/// Story 23.1 — per-org KMS envelope store.
///
/// Additive to self-host keyring/age stores: no default-chain behavior changes.
/// Each org has one cached plaintext DEK per process; KMS unwrap is paid once
/// after startup/rotation, never per provider run.
pub struct KmsOrgStore {
    org_id: Uuid,
    cmk_id: Mutex<String>,
    kms: Arc<dyn KmsClient>,
    wrapped_dek: Mutex<Option<WrappedDataKey>>,
    records: Mutex<HashMap<String, OrgSecretEnvelope>>,
    cached_dek: Mutex<Option<Vec<u8>>>,
}

impl KmsOrgStore {
    pub fn new(org_id: Uuid, cmk_id: impl Into<String>, kms: Arc<dyn KmsClient>) -> Self {
        Self {
            org_id,
            cmk_id: Mutex::new(cmk_id.into()),
            kms,
            wrapped_dek: Mutex::new(None),
            records: Mutex::new(HashMap::new()),
            cached_dek: Mutex::new(None),
        }
    }

    /// Re-wraps every stored secret's DEK under a new CMK without exposing
    /// plaintext secret values.
    pub fn rotate_cmk(&self, new_cmk_id: impl Into<String>) -> Result<(), SecretStoreError> {
        let new_cmk_id = new_cmk_id.into();
        let mut records = self.records.lock().expect("KmsOrgStore records poisoned");
        let mut rotated_dek: Option<WrappedDataKey> = None;
        for envelope in records.values_mut() {
            let next = match &rotated_dek {
                Some(dek) => dek.clone(),
                None => {
                    let dek = self
                        .kms
                        .rewrap_data_key(&envelope.wrapped_dek, &new_cmk_id)?;
                    rotated_dek = Some(dek.clone());
                    dek
                }
            };
            envelope.wrapped_dek = next;
            envelope.last_rotated = std::time::SystemTime::now();
        }
        if let Some(dek) = rotated_dek {
            *self
                .wrapped_dek
                .lock()
                .expect("KmsOrgStore wrapped_dek poisoned") = Some(dek);
        }
        *self.cmk_id.lock().expect("KmsOrgStore cmk_id poisoned") = new_cmk_id;
        *self
            .cached_dek
            .lock()
            .expect("KmsOrgStore cached_dek poisoned") = None;
        Ok(())
    }

    pub fn current_cmk_id(&self) -> String {
        self.cmk_id
            .lock()
            .expect("KmsOrgStore cmk_id poisoned")
            .clone()
    }

    fn ensure_dek(
        &self,
        existing: Option<&WrappedDataKey>,
    ) -> Result<WrappedDataKey, SecretStoreError> {
        let org_wrapped = existing.cloned().or_else(|| {
            self.wrapped_dek
                .lock()
                .expect("KmsOrgStore wrapped_dek poisoned")
                .clone()
        });

        if let Some(wrapped) = org_wrapped {
            if self
                .cached_dek
                .lock()
                .expect("KmsOrgStore cached_dek poisoned")
                .is_none()
            {
                let dek = self.kms.unwrap_data_key(&wrapped)?;
                *self
                    .cached_dek
                    .lock()
                    .expect("KmsOrgStore cached_dek poisoned") = Some(dek);
            }
            return Ok(wrapped.clone());
        }

        let cmk_id = self.current_cmk_id();
        let wrapped = self.kms.generate_data_key(self.org_id, &cmk_id)?;
        let dek = self.kms.unwrap_data_key(&wrapped)?;
        *self
            .wrapped_dek
            .lock()
            .expect("KmsOrgStore wrapped_dek poisoned") = Some(wrapped.clone());
        *self
            .cached_dek
            .lock()
            .expect("KmsOrgStore cached_dek poisoned") = Some(dek);
        Ok(wrapped)
    }

    fn cached_dek(&self) -> Result<Vec<u8>, SecretStoreError> {
        self.cached_dek
            .lock()
            .expect("KmsOrgStore cached_dek poisoned")
            .clone()
            .ok_or_else(|| SecretStoreError::Kms("data key is not cached".into()))
    }

    fn write_encrypted(&self, key: &str, secret: Secret) -> Result<(), SecretStoreError> {
        let existing_wrapped = self
            .records
            .lock()
            .expect("KmsOrgStore records poisoned")
            .get(key)
            .map(|e| e.wrapped_dek.clone());
        let wrapped_dek = self.ensure_dek(existing_wrapped.as_ref())?;
        let dek = self.cached_dek()?;
        let cipher = Aes256Gcm::new_from_slice(&dek)
            .map_err(|_| SecretStoreError::MalformedEnvelope("invalid DEK length".into()))?;
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| SecretStoreError::Kms(e.to_string()))?;
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), secret.expose().as_bytes())
            .map_err(|_| SecretStoreError::Kms("encrypt failed".into()))?;
        let b64 = base64::engine::general_purpose::STANDARD;
        self.records
            .lock()
            .expect("KmsOrgStore records poisoned")
            .insert(
                key.to_string(),
                OrgSecretEnvelope {
                    wrapped_dek,
                    nonce_b64: b64.encode(nonce),
                    ciphertext_b64: b64.encode(ciphertext),
                    last_rotated: std::time::SystemTime::now(),
                },
            );
        Ok(())
    }
}

impl std::fmt::Debug for KmsOrgStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KmsOrgStore")
            .field("org_id", &self.org_id)
            .field("cmk_id", &self.current_cmk_id())
            .field("records", &"[redacted]")
            .finish()
    }
}

impl WriteOnlyOrgSecretStore for KmsOrgStore {
    fn put(&self, key: &str, secret: Secret) -> Result<(), SecretStoreError> {
        self.write_encrypted(key, secret)
    }

    fn rotate(&self, key: &str, secret: Secret) -> Result<(), SecretStoreError> {
        self.write_encrypted(key, secret)
    }

    fn remove(&self, key: &str) -> Result<(), SecretStoreError> {
        self.records
            .lock()
            .expect("KmsOrgStore records poisoned")
            .remove(key);
        Ok(())
    }

    fn exists(&self, key: &str) -> Result<bool, SecretStoreError> {
        Ok(self
            .records
            .lock()
            .expect("KmsOrgStore records poisoned")
            .contains_key(key))
    }

    fn last_rotated(&self, key: &str) -> Result<Option<std::time::SystemTime>, SecretStoreError> {
        Ok(self
            .records
            .lock()
            .expect("KmsOrgStore records poisoned")
            .get(key)
            .map(|e| e.last_rotated))
    }
}

impl RuntimeSecretResolver for KmsOrgStore {
    fn decrypt_for_runtime(&self, key: &str) -> Result<Secret, SecretStoreError> {
        let envelope = self
            .records
            .lock()
            .expect("KmsOrgStore records poisoned")
            .get(key)
            .cloned()
            .ok_or_else(|| SecretStoreError::NotFound {
                provider: key.to_string(),
            })?;
        self.ensure_dek(Some(&envelope.wrapped_dek))?;
        let dek = self.cached_dek()?;
        let cipher = Aes256Gcm::new_from_slice(&dek)
            .map_err(|_| SecretStoreError::MalformedEnvelope("invalid DEK length".into()))?;
        let b64 = base64::engine::general_purpose::STANDARD;
        let nonce = b64
            .decode(envelope.nonce_b64)
            .map_err(|e| SecretStoreError::MalformedEnvelope(e.to_string()))?;
        let ciphertext = b64
            .decode(envelope.ciphertext_b64)
            .map_err(|e| SecretStoreError::MalformedEnvelope(e.to_string()))?;
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&nonce), ciphertext.as_slice())
            .map_err(|_| SecretStoreError::Kms("decrypt failed".into()))?;
        let raw = String::from_utf8(plaintext)
            .map_err(|e| SecretStoreError::MalformedEnvelope(e.to_string()))?;
        Ok(Secret::new(raw))
    }
}

// ---------- InMemoryStore ----------

/// Process-local secret store. Used in tests and as the in-memory leg of
/// [`ChainedStore`].
#[derive(Default)]
pub struct InMemoryStore {
    inner: std::sync::Mutex<std::collections::HashMap<String, Secret>>,
    /// Process-local stores are ephemeral by definition. Tests that exercise
    /// the durable-write path without touching the real keyring/disk can opt
    /// into reporting durability via [`InMemoryStore::durable_for_tests`].
    durable: bool,
}

impl InMemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// An in-memory store that *reports* itself durable. Strictly a test aid:
    /// it lets the durable-write path (`set_durable`) be exercised without a
    /// real keyring or age-file. Never construct this in production code.
    #[doc(hidden)]
    pub fn durable_for_tests() -> Self {
        Self {
            durable: true,
            ..Self::default()
        }
    }
}

impl std::fmt::Debug for InMemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryStore")
            .field("entries", &"[redacted]")
            .finish()
    }
}

impl SecretStore for InMemoryStore {
    fn get(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        let guard = self.inner.lock().expect("InMemoryStore poisoned");
        guard
            .get(provider)
            .cloned()
            .ok_or_else(|| SecretStoreError::NotFound {
                provider: provider.to_string(),
            })
    }

    fn set(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        let mut guard = self.inner.lock().expect("InMemoryStore poisoned");
        guard.insert(provider.to_string(), secret);
        Ok(())
    }

    fn remove(&self, provider: &str) -> Result<(), SecretStoreError> {
        let mut guard = self.inner.lock().expect("InMemoryStore poisoned");
        guard.remove(provider);
        Ok(())
    }

    fn backend_name(&self) -> &'static str {
        "in-memory"
    }

    fn is_durable(&self) -> bool {
        self.durable
    }
}

// ---------- KeyringStore ----------

/// Real OS-keychain backend. Available on platforms supported by the
/// `keyring` crate. Construct with [`KeyringStore::new`] — the constructor
/// itself never touches the keychain; the first `get`/`set` does.
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self {
            service: KEYRING_SERVICE.to_string(),
        }
    }

    /// Construct with an explicit service name. Used by tests that want to
    /// avoid colliding with a developer's real `anseo` entries.
    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for KeyringStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyringStore")
            .field("service", &self.service)
            .finish()
    }
}

/// Process-wide switch set by [`forbid_keyring`].
static KEYRING_FORBIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Forbid OS-keychain access for the rest of this process.
///
/// Test harnesses call this before they exercise any code path that builds a
/// [`default_chain`]: from then on [`default_chain`] leaves out the keyring leg
/// (as if [`DISABLE_KEYRING_ENV`] were set), and any [`KeyringStore`] operation
/// panics instead of reaching the OS keychain, so a missed call site fails the
/// test loudly rather than raising a keychain prompt on a developer machine.
/// Unlike setting [`DISABLE_KEYRING_ENV`], it does not mutate the process
/// environment, so it is safe to call from parallel tests.
pub fn forbid_keyring() {
    KEYRING_FORBIDDEN.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// True once [`forbid_keyring`] has been called in this process, and always
/// in this crate's own unit tests.
pub fn keyring_forbidden() -> bool {
    cfg!(test) || KEYRING_FORBIDDEN.load(std::sync::atomic::Ordering::SeqCst)
}

impl KeyringStore {
    fn assert_keyring_allowed(&self) {
        assert!(
            !keyring_forbidden(),
            "OS keychain access is forbidden in this process (service {:?});              tests must use an in-memory or age-file secret store",
            self.service
        );
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        self.assert_keyring_allowed();
        let entry = keyring::Entry::new(&self.service, provider).map_err(map_keyring)?;
        match entry.get_password() {
            Ok(s) => Ok(Secret::new(s)),
            Err(keyring::Error::NoEntry) => Err(SecretStoreError::NotFound {
                provider: provider.to_string(),
            }),
            Err(e) => Err(map_keyring(e)),
        }
    }

    fn set(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        self.assert_keyring_allowed();
        let entry = keyring::Entry::new(&self.service, provider).map_err(map_keyring)?;
        entry.set_password(secret.expose()).map_err(map_keyring)
    }

    fn remove(&self, provider: &str) -> Result<(), SecretStoreError> {
        self.assert_keyring_allowed();
        let entry = keyring::Entry::new(&self.service, provider).map_err(map_keyring)?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            // Absent entry → idempotent success.
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(map_keyring(e)),
        }
    }

    fn backend_name(&self) -> &'static str {
        "keyring"
    }
}

fn map_keyring(err: keyring::Error) -> SecretStoreError {
    SecretStoreError::Backend {
        backend: "keyring",
        message: err.to_string(),
    }
}

// ---------- AgeFileStore ----------

/// Age-passphrase-encrypted file backend. Stores a `{provider: secret}`
/// map serialized as JSON, then armored-age-encrypted with the passphrase in
/// `ANSEO_KEYRING_PASSPHRASE`. The on-disk format is intentionally simple
/// so a user can `age -d` the file with their passphrase to recover keys.
///
/// Default path: `<config-dir>/anseo/secrets.age`, where `<config-dir>` is
/// `dirs::config_dir()` (e.g. `~/.config` on Linux, `~/Library/Application
/// Support` on macOS).
///
/// Pre-rebrand installs stored this file under another directory. New
/// writes land in the `anseo/` path above; the legacy path is added to the
/// default chain as a READ fallback (see [`legacy_secrets_path`] and
/// [`default_chain`]) so existing provider keys keep resolving.
pub struct AgeFileStore {
    path: PathBuf,
}

impl AgeFileStore {
    /// Construct using the default path. Returns `None` when the platform
    /// has no notion of a config directory (extremely rare).
    pub fn default_path() -> Option<Self> {
        default_secrets_path().map(|path| Self { path })
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn read_passphrase() -> Result<secrecy::SecretString, SecretStoreError> {
        let raw = legacy_compat::env_with_fallback(
            AGE_PASSPHRASE_ENV,
            legacy_compat::LEGACY_KEYRING_PASSPHRASE_ENV,
        )
        .ok_or(SecretStoreError::MissingPassphrase)?;
        Ok(secrecy::SecretString::new(raw))
    }

    fn decrypt_map(&self) -> Result<std::collections::HashMap<String, String>, SecretStoreError> {
        if !self.path.exists() {
            return Ok(std::collections::HashMap::new());
        }
        // age passphrase mode runs scrypt with an auto-tuned work factor
        // targeting ~1s per operation, so decrypting on every `get` would
        // make the setup-status probe (1s budget) and every run-time key
        // lookup pay that cost repeatedly. Cache the decrypted map per file,
        // keyed by mtime, so reads are ~free until the file changes.
        let current_mtime = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        if let Some(curr) = current_mtime {
            if let Ok(cache) = secrets_cache().lock() {
                if let Some((Some(cached_mtime), map)) = cache.get(&self.path) {
                    if *cached_mtime == curr {
                        return Ok(map.clone());
                    }
                }
            }
        }
        let bytes = std::fs::read(&self.path).map_err(|e| SecretStoreError::Io {
            backend: "age-file",
            source: e,
        })?;
        let passphrase = Self::read_passphrase()?;
        let decryptor =
            match age::Decryptor::new(bytes.as_slice()).map_err(|e| SecretStoreError::Backend {
                backend: "age-file",
                message: format!("decryptor: {e}"),
            })? {
                age::Decryptor::Passphrase(d) => d,
                age::Decryptor::Recipients(_) => {
                    return Err(SecretStoreError::Backend {
                        backend: "age-file",
                        message: "secrets file uses recipient-mode age; expected passphrase mode"
                            .into(),
                    })
                }
            };
        let mut reader = decryptor
            .decrypt(&passphrase, None)
            .map_err(|_| SecretStoreError::InvalidPassphrase)?;
        let mut plaintext = Vec::new();
        use std::io::Read as _;
        reader
            .read_to_end(&mut plaintext)
            .map_err(|e| SecretStoreError::Io {
                backend: "age-file",
                source: e,
            })?;
        let map: std::collections::HashMap<String, String> = serde_json::from_slice(&plaintext)
            .map_err(|e| SecretStoreError::Backend {
                backend: "age-file",
                message: format!("decoded payload is not a JSON object: {e}"),
            })?;
        store_cache(&self.path, current_mtime, &map);
        Ok(map)
    }

    fn encrypt_map(
        &self,
        map: &std::collections::HashMap<String, String>,
    ) -> Result<(), SecretStoreError> {
        let plaintext = serde_json::to_vec(map).map_err(|e| SecretStoreError::Backend {
            backend: "age-file",
            message: format!("serialize: {e}"),
        })?;
        let passphrase = Self::read_passphrase()?;
        let encryptor = age::Encryptor::with_user_passphrase(passphrase);

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| SecretStoreError::Io {
                    backend: "age-file",
                    source: e,
                })?;
            }
        }

        let mut out = Vec::new();
        let mut writer =
            encryptor
                .wrap_output(&mut out)
                .map_err(|e| SecretStoreError::Backend {
                    backend: "age-file",
                    message: format!("wrap_output: {e}"),
                })?;
        use std::io::Write as _;
        writer
            .write_all(&plaintext)
            .map_err(|e| SecretStoreError::Io {
                backend: "age-file",
                source: e,
            })?;
        writer.finish().map_err(|e| SecretStoreError::Io {
            backend: "age-file",
            source: e,
        })?;

        // Restrictive permissions before the bytes hit disk.
        write_secrets_file(&self.path, &out)?;
        // Keep the in-process cache warm with what we just wrote so a
        // subsequent `get` (e.g. the status probe right after a set) skips
        // the scrypt decrypt entirely.
        let new_mtime = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        store_cache(&self.path, new_mtime, map);
        Ok(())
    }
}

/// Process-global cache of decrypted secrets maps, keyed by file path. The
/// stored mtime lets [`AgeFileStore::decrypt_map`] detect external edits and
/// re-decrypt; a `None` mtime means "do not trust the cache for this path".
#[allow(clippy::type_complexity)]
fn secrets_cache() -> &'static std::sync::Mutex<
    std::collections::HashMap<
        PathBuf,
        (
            Option<std::time::SystemTime>,
            std::collections::HashMap<String, String>,
        ),
    >,
> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<
                PathBuf,
                (
                    Option<std::time::SystemTime>,
                    std::collections::HashMap<String, String>,
                ),
            >,
        >,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn store_cache(
    path: &Path,
    mtime: Option<std::time::SystemTime>,
    map: &std::collections::HashMap<String, String>,
) {
    if let Ok(mut cache) = secrets_cache().lock() {
        cache.insert(path.to_path_buf(), (mtime, map.clone()));
    }
}

impl std::fmt::Debug for AgeFileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgeFileStore")
            .field("path", &self.path)
            .finish()
    }
}

impl SecretStore for AgeFileStore {
    fn get(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        let map = self.decrypt_map()?;
        match map.get(provider) {
            Some(s) => Ok(Secret::new(s.clone())),
            None => Err(SecretStoreError::NotFound {
                provider: provider.to_string(),
            }),
        }
    }

    fn set(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        let mut map = self.decrypt_map().unwrap_or_default();
        map.insert(provider.to_string(), secret.expose().to_string());
        self.encrypt_map(&map)
    }

    /// Strict read: a secrets file that cannot even be inspected (for example
    /// in a config directory the process may not search) is an error, not an
    /// absent file. Only a missing file or a dangling symlink counts as absent.
    fn get_strict(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        match std::fs::metadata(&self.path) {
            Ok(_) => self.get(provider),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(SecretStoreError::NotFound {
                provider: provider.to_string(),
            }),
            Err(e) => Err(SecretStoreError::Io {
                backend: "age-file",
                source: e,
            }),
        }
    }

    fn remove(&self, provider: &str) -> Result<(), SecretStoreError> {
        let mut map = self.decrypt_map()?;
        // Absent key → nothing to rewrite; idempotent success.
        if map.remove(provider).is_none() {
            return Ok(());
        }
        // Re-encrypt and re-write the 0600 file with the entry gone.
        self.encrypt_map(&map)
    }

    fn backend_name(&self) -> &'static str {
        "age-file"
    }
}

fn default_secrets_path() -> Option<PathBuf> {
    secrets_path_under("anseo")
}

/// Pre-rebrand secrets path under the legacy config subdirectory.
///
/// Existing deployments wrote their age-encrypted provider keys here before the
/// Anseo rebrand. [`default_chain`] adds an [`AgeFileStore`] rooted at
/// this path as a READ fallback (when the file exists or cannot be inspected)
/// so those keys keep resolving. New writes reach it only if every earlier
/// backend refuses them, including the one at [`default_secrets_path`]
/// (`anseo/`).
fn legacy_secrets_path() -> Option<PathBuf> {
    secrets_path_under(legacy_compat::LEGACY_DIR_NAME)
}

/// Resolve `<config-dir>/<subdir>/secrets.age` for the current platform.
fn secrets_path_under(subdir: &str) -> Option<PathBuf> {
    // We intentionally do not pull in the `dirs` crate to keep dep footprint
    // small. XDG_CONFIG_HOME / HOME on Unix; %APPDATA% on Windows.
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join(subdir).join("secrets.age"))
    } else if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        Some(PathBuf::from(xdg).join(subdir).join("secrets.age"))
    } else {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join(subdir)
                .join("secrets.age")
        })
    }
}

#[cfg(unix)]
fn write_secrets_file(path: &PathBuf, bytes: &[u8]) -> Result<(), SecretStoreError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    create_secrets_parent(path)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| SecretStoreError::Io {
            backend: "age-file",
            source: e,
        })?;
    use std::io::Write as _;
    f.write_all(bytes).map_err(|e| SecretStoreError::Io {
        backend: "age-file",
        source: e,
    })?;
    Ok(())
}

#[cfg(not(unix))]
fn write_secrets_file(path: &PathBuf, bytes: &[u8]) -> Result<(), SecretStoreError> {
    create_secrets_parent(path)?;
    std::fs::write(path, bytes).map_err(|e| SecretStoreError::Io {
        backend: "age-file",
        source: e,
    })
}

/// Ensure the secrets file's parent directory exists. `default_secrets_path`
/// nests the file under a `anseo/` subdirectory that may not exist yet
/// (e.g. a fresh `$XDG_CONFIG_HOME` on a headless container) — without this
/// the open would fail with `ENOENT` and the chain would silently fall back
/// to the ephemeral in-memory leg.
fn create_secrets_parent(path: &Path) -> Result<(), SecretStoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SecretStoreError::Io {
            backend: "age-file",
            source: e,
        })?;
    }
    Ok(())
}

// ---------- ChainedStore ----------

/// Tries each leg in order on `get`; writes go to the first leg that
/// accepts them.
///
/// Construct via [`default_chain`] for the CLI's standard precedence:
/// keyring → age-file → in-memory.
pub struct ChainedStore {
    legs: Vec<Box<dyn SecretStore>>,
}

impl ChainedStore {
    pub fn new(legs: Vec<Box<dyn SecretStore>>) -> Self {
        Self { legs }
    }

    /// Backend names of the configured legs, in lookup order.
    pub fn leg_names(&self) -> Vec<&'static str> {
        self.legs.iter().map(|l| l.backend_name()).collect()
    }
}

impl std::fmt::Debug for ChainedStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.legs.iter().map(|l| l.backend_name()).collect();
        f.debug_struct("ChainedStore")
            .field("legs", &names)
            .finish()
    }
}

impl SecretStore for ChainedStore {
    /// A secret found by any leg is returned. Otherwise a leg that failed (for
    /// example a secrets file without its passphrase, or an OS keyring that is
    /// locked, denied or unavailable) is an error, because a secret it holds
    /// cannot be ruled out. On a host without a usable keyring, setting
    /// `ANSEO_DISABLE_KEYRING=1` keeps that leg out of [`default_chain`].
    fn get_strict(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        let mut unreadable = None;
        for leg in &self.legs {
            match leg.get_strict(provider) {
                Ok(secret) => return Ok(secret),
                Err(SecretStoreError::NotFound { .. }) => {}
                Err(e) => unreadable = Some(e),
            }
        }
        Err(unreadable.unwrap_or(SecretStoreError::NotFound {
            provider: provider.to_string(),
        }))
    }

    fn get(&self, provider: &str) -> Result<Secret, SecretStoreError> {
        let mut last_err: Option<SecretStoreError> = None;
        let mut saw_not_found = false;
        for leg in &self.legs {
            match leg.get(provider) {
                Ok(s) => return Ok(s),
                Err(SecretStoreError::NotFound { .. }) => {
                    saw_not_found = true;
                    continue;
                }
                Err(e) => last_err = Some(e),
            }
        }
        // An errored leg (e.g. an unavailable OS keyring on a headless
        // container) must not mask a genuine "absent everywhere" result: if
        // any reachable leg cleanly reported NotFound, surface NotFound so
        // callers like the provider registry skip the unkeyed provider
        // instead of aborting the whole build on the keyring's Backend error.
        if saw_not_found {
            return Err(SecretStoreError::NotFound {
                provider: provider.to_string(),
            });
        }
        Err(last_err.unwrap_or(SecretStoreError::NotFound {
            provider: provider.to_string(),
        }))
    }

    fn set(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        let mut last_err: Option<SecretStoreError> = None;
        for leg in &self.legs {
            match leg.set(provider, secret.clone()) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or(SecretStoreError::Backend {
            backend: "chained",
            message: "no legs configured".into(),
        }))
    }

    fn set_durable(&self, provider: &str, secret: Secret) -> Result<(), SecretStoreError> {
        // Write only to durable legs, in order, succeeding on the first that
        // accepts. The ephemeral in-memory leg is skipped entirely so this can
        // never silently persist irrecoverable key material to memory. If no
        // durable leg is present or all error, surface NoDurableBackend.
        let mut last_err: Option<SecretStoreError> = None;
        let mut saw_durable = false;
        for leg in &self.legs {
            if !leg.is_durable() {
                continue;
            }
            saw_durable = true;
            match leg.set(provider, secret.clone()) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            // A durable leg existed but every one errored (e.g. keyring
            // unreachable AND age-file passphrase missing): surface the real
            // backend error so the operator can fix it.
            Some(e) if saw_durable => Err(e),
            _ => Err(SecretStoreError::NoDurableBackend),
        }
    }

    fn remove(&self, provider: &str) -> Result<(), SecretStoreError> {
        // Remove from every leg so a subsequent `get` (which scans all legs)
        // can no longer find the secret. A leg with no such entry returns
        // `Ok(())` by the trait's idempotency contract. We attempt every leg
        // and, mirroring `get`/`set`, succeed if ANY leg removed cleanly —
        // a single unavailable backend (e.g. no Secret Service on a headless
        // host, where the writable age-file leg still removes) must not fail
        // the whole operation. Only when EVERY leg errors do we surface the
        // last error.
        let mut last_err: Option<SecretStoreError> = None;
        let mut any_ok = false;
        for leg in &self.legs {
            match leg.remove(provider) {
                Ok(()) => any_ok = true,
                Err(e) => last_err = Some(e),
            }
        }
        if any_ok {
            Ok(())
        } else {
            Err(last_err.unwrap_or(SecretStoreError::Backend {
                backend: "chained",
                message: "no legs configured".into(),
            }))
        }
    }

    fn backend_name(&self) -> &'static str {
        "chained"
    }

    fn is_durable(&self) -> bool {
        self.legs.iter().any(|l| l.is_durable())
    }
}

/// Environment variable that, when set to a truthy value (`1`/`true`/`yes`),
/// drops the [`KeyringStore`] leg from [`default_chain`]. Headless servers
/// (e.g. the Dockerized API) have no OS keychain; the `sync-secret-service`
/// backend can *block* trying to reach a non-existent D-Bus daemon, stalling
/// every `get`/`set` until an upstream timeout fires. Setting this makes the
/// chain go straight to the age-file (durable) and in-memory legs.
pub const DISABLE_KEYRING_ENV: &str = "ANSEO_DISABLE_KEYRING";

/// Deprecated alias for [`DISABLE_KEYRING_ENV`]. Accepted for one release;
/// will be removed in the next major version.
#[deprecated(since = "0.7.0", note = "use ANSEO_DISABLE_KEYRING instead")]
pub const DISABLE_KEYRING_ENV_LEGACY: &str = crate::legacy_compat::LEGACY_DISABLE_KEYRING_ENV[0];

fn keyring_disabled() -> bool {
    let val = legacy_compat::env_with_fallback(
        DISABLE_KEYRING_ENV,
        legacy_compat::LEGACY_DISABLE_KEYRING_ENV,
    );
    matches!(val.as_deref(), Some("1") | Some("true") | Some("yes"))
}

/// Default backend chain for the CLI: keyring → age-file (when default path
/// resolvable) → in-memory. On headless servers set [`DISABLE_KEYRING_ENV`]
/// to skip the keyring leg (see its docs for why).
pub fn default_chain() -> ChainedStore {
    let mut legs: Vec<Box<dyn SecretStore>> = Vec::new();
    if !keyring_disabled() && !KEYRING_FORBIDDEN.load(std::sync::atomic::Ordering::SeqCst) {
        legs.push(Box::new(KeyringStore::new()));
    }
    if let Some(file) = AgeFileStore::default_path() {
        legs.push(Box::new(file));
    }
    // Back-compat: pre-rebrand installs stored secrets under another
    // directory. Add that path as a READ fallback (when the file exists or
    // cannot be inspected) so existing provider keys keep resolving after the
    // rename. It sits AFTER the `anseo/` leg, so `set`/`set_durable` (first
    // accepting leg wins) write here only if every earlier leg refuses, while
    // `remove` (fans out to every leg) still clears the old file too. Mirrors
    // the legacy env-var and
    // legacy-provider-key fallbacks elsewhere in this module.
    if let Some(legacy) = legacy_secrets_path() {
        // Keep the leg when the path cannot be inspected, so a strict read
        // reports it instead of treating it as absent. A missing file reads
        // as empty.
        let absent = matches!(
            std::fs::metadata(&legacy),
            Err(ref e) if e.kind() == std::io::ErrorKind::NotFound
        );
        if !absent {
            legs.push(Box::new(AgeFileStore::at(legacy)));
        }
    }
    legs.push(Box::new(InMemoryStore::new()));
    ChainedStore::new(legs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The age-file tests mutate the process-global `ANSEO_KEYRING_PASSPHRASE`
    /// env var. Cargo runs tests in a binary in parallel by default, so without
    /// serialization two age tests can clobber each other's env and one sees
    /// `MissingPassphrase`. This mutex serializes any test that touches the
    /// passphrase env var.
    static AGE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn in_memory_round_trip() {
        let store = InMemoryStore::new();
        let result = store.get("openai");
        assert!(matches!(result, Err(SecretStoreError::NotFound { .. })));

        store.set("openai", Secret::new("sk-test")).unwrap();
        assert_eq!(store.get("openai").unwrap().expose(), "sk-test");
    }

    #[test]
    fn in_memory_remove_round_trip() {
        let store = InMemoryStore::new();
        store.set("openai", Secret::new("sk-test")).unwrap();
        assert_eq!(store.get("openai").unwrap().expose(), "sk-test");

        store.remove("openai").unwrap();
        assert!(matches!(
            store.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn in_memory_remove_absent_is_ok() {
        let store = InMemoryStore::new();
        // Removing something that was never set is a no-op success.
        store.remove("never-set").unwrap();
        assert!(matches!(
            store.get("never-set"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn chained_remove_clears_all_legs() {
        // A provider present in more than one leg must be gone from all of
        // them after `remove`, so the chained `get` returns NotFound.
        let leg_a = InMemoryStore::new();
        let leg_b = InMemoryStore::new();
        leg_a.set("openai", Secret::new("sk-a")).unwrap();
        leg_b.set("openai", Secret::new("sk-b")).unwrap();
        let chain = ChainedStore::new(vec![Box::new(leg_a), Box::new(leg_b)]);

        assert_eq!(chain.get("openai").unwrap().expose(), "sk-a");
        chain.remove("openai").unwrap();
        assert!(matches!(
            chain.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn chained_remove_absent_is_ok() {
        let chain = ChainedStore::new(vec![
            Box::new(InMemoryStore::new()),
            Box::new(InMemoryStore::new()),
        ]);
        chain.remove("never-set").unwrap();
        assert!(matches!(
            chain.get("never-set"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn chained_falls_through_not_found() {
        let inner_first = InMemoryStore::new();
        let inner_second = InMemoryStore::new();
        inner_second
            .set("anthropic", Secret::new("sk-anthropic"))
            .unwrap();
        let chain = ChainedStore::new(vec![Box::new(inner_first), Box::new(inner_second)]);
        assert_eq!(chain.get("anthropic").unwrap().expose(), "sk-anthropic");
    }

    #[test]
    fn strict_read_reports_an_unreadable_secrets_file_or_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let damaged = dir.path().join("secrets.age");
        std::fs::write(&damaged, b"not an age file").unwrap();
        let unreadable_keyring =
            ChainedStore::new(vec![Box::new(FailingLeg), Box::new(InMemoryStore::new())]);
        assert!(matches!(
            unreadable_keyring.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
        let strict = unreadable_keyring.get_strict("openai");
        assert!(matches!(
            strict,
            Err(SecretStoreError::Backend {
                backend: "keyring",
                ..
            })
        ));

        // A secret another leg holds is still returned.
        let memory = InMemoryStore::new();
        memory
            .set("openai", Secret::new("sk-openai".to_string()))
            .unwrap();
        let found = ChainedStore::new(vec![Box::new(FailingLeg), Box::new(memory)]);
        assert_eq!(found.get_strict("openai").unwrap().expose(), "sk-openai");

        let chain = ChainedStore::new(vec![
            Box::new(AgeFileStore::at(damaged)),
            Box::new(InMemoryStore::new()),
        ]);
        assert!(matches!(
            chain.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
        let strict = chain.get_strict("openai");
        assert!(strict.is_err());
        assert!(!matches!(strict, Err(SecretStoreError::NotFound { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn strict_read_reports_a_secrets_file_it_cannot_inspect() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("config");
        std::fs::create_dir(&parent).unwrap();
        let file = parent.join("secrets.age");
        std::fs::write(&file, b"ciphertext").unwrap();
        let store = AgeFileStore::at(file);
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root bypasses directory permissions; nothing to assert then.
        if std::fs::read_dir(&parent).is_ok() {
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }
        let plain = store.get("openai");
        let strict = store.get_strict("openai");
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(plain, Err(SecretStoreError::NotFound { .. })));
        assert!(matches!(strict, Err(SecretStoreError::Io { .. })));

        // A missing file is still absent for the strict read.
        let missing = AgeFileStore::at(dir.path().join("missing.age"));
        assert!(matches!(
            missing.get_strict("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn strict_read_reports_a_symlinked_secrets_file_it_cannot_inspect() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target_dir = dir.path().join("mounted");
        std::fs::create_dir(&target_dir).unwrap();
        let target = target_dir.join("secrets.age");
        std::fs::write(&target, b"ciphertext").unwrap();
        let link = dir.path().join("secrets.age");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let store = AgeFileStore::at(link.clone());
        std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&target_dir).is_ok() {
            std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }
        let plain = store.get("openai");
        let strict = store.get_strict("openai");
        std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(plain, Err(SecretStoreError::NotFound { .. })));
        assert!(matches!(strict, Err(SecretStoreError::Io { .. })));

        // A dangling symlink is still absent.
        let dangling = dir.path().join("dangling.age");
        std::os::unix::fs::symlink(dir.path().join("nowhere.age"), &dangling).unwrap();
        assert!(matches!(
            AgeFileStore::at(dangling).get_strict("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    /// Leg that always errors with a Backend failure — models an unavailable
    /// OS keyring on a headless host (DBus/Secret-Service absent).
    struct FailingLeg;
    impl SecretStore for FailingLeg {
        fn get(&self, _provider: &str) -> Result<Secret, SecretStoreError> {
            Err(SecretStoreError::Backend {
                backend: "keyring",
                message: "secure storage unavailable".into(),
            })
        }
        fn set(&self, _provider: &str, _secret: Secret) -> Result<(), SecretStoreError> {
            Err(SecretStoreError::Backend {
                backend: "keyring",
                message: "secure storage unavailable".into(),
            })
        }
        fn remove(&self, _provider: &str) -> Result<(), SecretStoreError> {
            Err(SecretStoreError::Backend {
                backend: "keyring",
                message: "secure storage unavailable".into(),
            })
        }
        fn backend_name(&self) -> &'static str {
            "keyring"
        }
    }

    #[derive(Default)]
    struct CountingKms {
        unwraps: AtomicUsize,
    }

    impl CountingKms {
        fn unwrap_count(&self) -> usize {
            self.unwraps.load(Ordering::SeqCst)
        }
    }

    impl KmsClient for CountingKms {
        fn generate_data_key(
            &self,
            _org_id: Uuid,
            cmk_id: &str,
        ) -> Result<WrappedDataKey, SecretStoreError> {
            let mut dek = [0u8; 32];
            getrandom::fill(&mut dek).map_err(|e| SecretStoreError::Kms(e.to_string()))?;
            let b64 = base64::engine::general_purpose::STANDARD;
            Ok(WrappedDataKey {
                cmk_id: cmk_id.to_string(),
                ciphertext: format!("{cmk_id}:{}", b64.encode(dek)).into_bytes(),
            })
        }

        fn unwrap_data_key(
            &self,
            wrapped_key: &WrappedDataKey,
        ) -> Result<Vec<u8>, SecretStoreError> {
            self.unwraps.fetch_add(1, Ordering::SeqCst);
            let raw = String::from_utf8(wrapped_key.ciphertext.clone())
                .map_err(|e| SecretStoreError::Kms(e.to_string()))?;
            let (_, encoded) = raw
                .split_once(':')
                .ok_or_else(|| SecretStoreError::Kms("malformed wrapped key".into()))?;
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|e| SecretStoreError::Kms(e.to_string()))
        }

        fn rewrap_data_key(
            &self,
            wrapped_key: &WrappedDataKey,
            new_cmk_id: &str,
        ) -> Result<WrappedDataKey, SecretStoreError> {
            let raw = String::from_utf8(wrapped_key.ciphertext.clone())
                .map_err(|e| SecretStoreError::Kms(e.to_string()))?;
            let (_, encoded) = raw
                .split_once(':')
                .ok_or_else(|| SecretStoreError::Kms("malformed wrapped key".into()))?;
            Ok(WrappedDataKey {
                cmk_id: new_cmk_id.to_string(),
                ciphertext: format!("{new_cmk_id}:{encoded}").into_bytes(),
            })
        }
    }

    #[test]
    fn in_memory_is_not_durable_by_default() {
        let store = InMemoryStore::new();
        assert!(!store.is_durable());
        assert!(matches!(
            store.set_durable("k", Secret::new("v")),
            Err(SecretStoreError::NoDurableBackend)
        ));
        // The opt-in test variant reports durable and accepts the write.
        let durable = InMemoryStore::durable_for_tests();
        assert!(durable.is_durable());
        durable.set_durable("k", Secret::new("v")).unwrap();
        assert_eq!(durable.get("k").unwrap().expose(), "v");
    }

    #[test]
    fn chained_set_durable_requires_a_durable_leg() {
        // Only an ephemeral in-memory leg: set_durable must refuse.
        let chain = ChainedStore::new(vec![Box::new(InMemoryStore::new())]);
        assert!(!chain.is_durable());
        assert!(matches!(
            chain.set_durable("k", Secret::new("v")),
            Err(SecretStoreError::NoDurableBackend)
        ));
        // A durable leg present: set_durable writes it and skips the ephemeral
        // leg.
        let durable = InMemoryStore::durable_for_tests();
        let ephemeral = InMemoryStore::new();
        let chain = ChainedStore::new(vec![Box::new(durable), Box::new(ephemeral)]);
        assert!(chain.is_durable());
        chain.set_durable("k", Secret::new("v")).unwrap();
        assert_eq!(chain.get("k").unwrap().expose(), "v");
    }

    #[test]
    fn chained_set_durable_surfaces_backend_error_when_durable_leg_fails() {
        // A durable-looking leg that errors: the failure must surface as the
        // real backend error, not be masked as NoDurableBackend.
        let chain = ChainedStore::new(vec![Box::new(FailingLeg)]);
        assert!(matches!(
            chain.set_durable("k", Secret::new("v")),
            Err(SecretStoreError::Backend { .. })
        ));
    }

    #[test]
    fn chained_unavailable_leg_does_not_mask_not_found() {
        // keyring leg errors, age-file/in-memory leg cleanly reports absence.
        // The chain must surface NotFound (so the registry skips the provider)
        // rather than the keyring Backend error (which would abort the build).
        let chain = ChainedStore::new(vec![Box::new(FailingLeg), Box::new(InMemoryStore::new())]);
        assert!(matches!(
            chain.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn chained_unavailable_leg_still_returns_secret_from_later_leg() {
        let inner = InMemoryStore::new();
        inner.set("openai", Secret::new("sk-openai")).unwrap();
        let chain = ChainedStore::new(vec![Box::new(FailingLeg), Box::new(inner)]);
        assert_eq!(chain.get("openai").unwrap().expose(), "sk-openai");
    }

    #[test]
    fn debug_redacts_secret_content() {
        let store = InMemoryStore::new();
        store.set("openai", Secret::new("sk-leak-canary")).unwrap();
        let formatted = format!("{store:?}");
        assert!(
            !formatted.contains("sk-leak-canary"),
            "InMemoryStore Debug leaked secret: {formatted}"
        );
    }

    #[test]
    fn errors_never_contain_secret_value() {
        // Sanity: surfacing a NotFound on a provider we never stored should
        // not embed any "secret" string.
        let store = InMemoryStore::new();
        let err = store.get("openai").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("openai"));
        assert!(!msg.contains("REDACTED"));
    }

    #[test]
    fn kms_org_store_write_only_metadata_and_runtime_decrypt() {
        let kms = Arc::new(CountingKms::default());
        let store = KmsOrgStore::new(Uuid::new_v4(), "cmk-a", kms.clone());
        let key = provider_secret_key("brand-a", "openai");
        store.put(&key, Secret::new("sk-kms-canary")).unwrap();

        assert!(store.exists(&key).unwrap());
        assert!(store.last_rotated(&key).unwrap().is_some());
        assert!(!format!("{store:?}").contains("sk-kms-canary"));

        let runtime = RuntimeSecretResolver::decrypt_for_runtime(&store, &key).unwrap();
        assert_eq!(runtime.expose(), "sk-kms-canary");
        assert_eq!(
            serde_json::to_string(&runtime).unwrap_err().to_string(),
            "Secret cannot be serialized; expose() and write to keychain instead"
        );
    }

    #[test]
    fn kms_org_store_caches_dek_after_first_runtime_decrypt() {
        let kms = Arc::new(CountingKms::default());
        let store = KmsOrgStore::new(Uuid::new_v4(), "cmk-a", kms.clone());
        let key = provider_secret_key("brand-a", "anthropic");
        let sibling_key = provider_secret_key("brand-a", "openai");
        store.put(&key, Secret::new("sk-anthropic")).unwrap();
        store.put(&sibling_key, Secret::new("sk-openai")).unwrap();
        assert_eq!(kms.unwrap_count(), 1, "put unwraps once to cache the DEK");

        assert_eq!(
            RuntimeSecretResolver::decrypt_for_runtime(&store, &key)
                .unwrap()
                .expose(),
            "sk-anthropic"
        );
        assert_eq!(
            RuntimeSecretResolver::decrypt_for_runtime(&store, &key)
                .unwrap()
                .expose(),
            "sk-anthropic"
        );
        assert_eq!(
            RuntimeSecretResolver::decrypt_for_runtime(&store, &sibling_key)
                .unwrap()
                .expose(),
            "sk-openai"
        );
        assert_eq!(
            kms.unwrap_count(),
            1,
            "runtime reads must not call KMS per run"
        );
    }

    #[test]
    fn kms_org_store_cmk_rotation_rewraps_without_secret_leak() {
        let kms = Arc::new(CountingKms::default());
        let store = KmsOrgStore::new(Uuid::new_v4(), "cmk-a", kms);
        let key = provider_secret_key("brand-a", "gemini");
        store.put(&key, Secret::new("sk-rotate-canary")).unwrap();
        let before = store.last_rotated(&key).unwrap().unwrap();

        store.rotate_cmk("cmk-b").unwrap();

        assert_eq!(store.current_cmk_id(), "cmk-b");
        assert!(store.last_rotated(&key).unwrap().unwrap() >= before);
        assert_eq!(
            RuntimeSecretResolver::decrypt_for_runtime(&store, &key)
                .unwrap()
                .expose(),
            "sk-rotate-canary"
        );
        assert!(!format!("{store:?}").contains("sk-rotate-canary"));
    }

    #[test]
    fn write_only_provider_key_error_surfaces_do_not_leak_canary() {
        let kms = Arc::new(CountingKms::default());
        let store = KmsOrgStore::new(Uuid::new_v4(), "cmk-a", kms);
        let missing = RuntimeSecretResolver::decrypt_for_runtime(&store, "sk-never-stored")
            .unwrap_err()
            .to_string();
        assert!(!missing.contains("sk-kms-canary"));
        assert!(!missing.contains("sk-never-stored-secret-value"));
    }

    #[test]
    fn age_file_round_trip() {
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::NamedTempFile::new().unwrap();
        // Use a unique passphrase env var for this test so we don't clash
        // with an ambient one — but the impl reads ANSEO_KEYRING_PASSPHRASE
        // by name, so we just set it for the duration.
        let prior = std::env::var_os(AGE_PASSPHRASE_ENV);
        std::env::set_var(AGE_PASSPHRASE_ENV, "test-passphrase");

        let store = AgeFileStore::at(tmp.path().to_path_buf());
        store.set("openai", Secret::new("sk-fixture")).unwrap();
        store
            .set("anthropic", Secret::new("anthropic-fixture"))
            .unwrap();

        assert_eq!(store.get("openai").unwrap().expose(), "sk-fixture");
        assert_eq!(
            store.get("anthropic").unwrap().expose(),
            "anthropic-fixture"
        );
        // Make sure the on-disk file is not plaintext.
        let on_disk = std::fs::read(tmp.path()).unwrap();
        assert!(
            !String::from_utf8_lossy(&on_disk).contains("sk-fixture"),
            "secret leaked in plaintext"
        );

        // remove() drops one entry, re-writes the file, and leaves the other
        // entry intact and still retrievable.
        store.remove("openai").unwrap();
        assert!(matches!(
            store.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
        assert_eq!(
            store.get("anthropic").unwrap().expose(),
            "anthropic-fixture"
        );

        // Removing an absent provider is idempotent (Ok), and the surviving
        // entry is untouched.
        store.remove("openai").unwrap();
        store.remove("never-set").unwrap();
        assert_eq!(
            store.get("anthropic").unwrap().expose(),
            "anthropic-fixture"
        );

        match prior {
            Some(v) => std::env::set_var(AGE_PASSPHRASE_ENV, v),
            None => std::env::remove_var(AGE_PASSPHRASE_ENV),
        }
    }

    #[test]
    fn age_file_remove_absent_on_missing_file_is_ok() {
        // No file on disk at all: remove must still be Ok (nothing to delete)
        // and must not create a file.
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.age");
        let prior = std::env::var_os(AGE_PASSPHRASE_ENV);
        std::env::set_var(AGE_PASSPHRASE_ENV, "test-passphrase");

        let store = AgeFileStore::at(path.clone());
        store.remove("openai").unwrap();
        assert!(!path.exists(), "remove should not create a secrets file");
        assert!(matches!(
            store.get("openai"),
            Err(SecretStoreError::NotFound { .. })
        ));

        match prior {
            Some(v) => std::env::set_var(AGE_PASSPHRASE_ENV, v),
            None => std::env::remove_var(AGE_PASSPHRASE_ENV),
        }
    }

    #[test]
    fn default_chain_skips_keyring_when_disabled() {
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prior = std::env::var_os(DISABLE_KEYRING_ENV);

        std::env::set_var(DISABLE_KEYRING_ENV, "1");
        let legs = format!("{:?}", default_chain());
        assert!(
            !legs.contains("keyring"),
            "keyring leg should be skipped: {legs}"
        );

        std::env::remove_var(DISABLE_KEYRING_ENV);
        let legs = format!("{:?}", default_chain());
        assert!(
            legs.contains("keyring"),
            "keyring leg should be present: {legs}"
        );

        match prior {
            Some(v) => std::env::set_var(DISABLE_KEYRING_ENV, v),
            None => std::env::remove_var(DISABLE_KEYRING_ENV),
        }
    }

    #[test]
    #[should_panic(expected = "OS keychain access is forbidden")]
    fn keyring_store_panics_instead_of_reaching_the_keychain_in_tests() {
        use crate::SecretStore as _;
        let _ = KeyringStore::with_service("anseo-guard-test").get("openai");
    }

    #[test]
    fn forbid_keyring_drops_the_keyring_leg() {
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prior = std::env::var_os(DISABLE_KEYRING_ENV);
        std::env::remove_var(DISABLE_KEYRING_ENV);
        forbid_keyring();
        let legs = format!("{:?}", default_chain());
        KEYRING_FORBIDDEN.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(v) = prior {
            std::env::set_var(DISABLE_KEYRING_ENV, v);
        }
        assert!(
            !legs.contains("keyring"),
            "keyring leg should be skipped once forbidden: {legs}"
        );
    }

    #[test]
    fn default_chain_round_trip_headless_via_xdg() {
        // Mirrors the Dockerized API: keyring disabled, age-file rooted under
        // XDG_CONFIG_HOME, passphrase from env. set then get must round-trip.
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let prior_xdg = std::env::var_os("XDG_CONFIG_HOME");
        let prior_pass = std::env::var_os(AGE_PASSPHRASE_ENV);
        let prior_dis = std::env::var_os(DISABLE_KEYRING_ENV);
        std::env::set_var("XDG_CONFIG_HOME", dir.path());
        std::env::set_var(AGE_PASSPHRASE_ENV, "test-passphrase");
        std::env::set_var(DISABLE_KEYRING_ENV, "1");

        use crate::SecretStore as _;
        default_chain()
            .set("openai", Secret::new("sk-headless"))
            .unwrap();
        let got = default_chain().get("openai").unwrap();
        assert_eq!(got.expose(), "sk-headless");

        let restore = |k: &str, v: Option<std::ffi::OsString>| match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        };
        restore("XDG_CONFIG_HOME", prior_xdg);
        restore(AGE_PASSPHRASE_ENV, prior_pass);
        restore(DISABLE_KEYRING_ENV, prior_dis);
    }

    #[test]
    fn legacy_env_and_secrets_path_still_resolve() {
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let legacy_pass = legacy_compat::LEGACY_KEYRING_PASSPHRASE_ENV[0];
        let legacy_disable = legacy_compat::LEGACY_DISABLE_KEYRING_ENV[0];
        let names = [
            "XDG_CONFIG_HOME",
            AGE_PASSPHRASE_ENV,
            DISABLE_KEYRING_ENV,
            legacy_pass,
            legacy_disable,
        ];
        let prior: Vec<_> = names.iter().map(std::env::var_os).collect();

        // A pre-rename install: only the old env names and the old file.
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.path());
        std::env::remove_var(AGE_PASSPHRASE_ENV);
        std::env::remove_var(DISABLE_KEYRING_ENV);
        std::env::set_var(legacy_pass, "old-passphrase");
        std::env::set_var(legacy_disable, "1");
        let old_file = dir
            .path()
            .join(legacy_compat::LEGACY_DIR_NAME)
            .join("secrets.age");
        AgeFileStore::at(&old_file)
            .set("openai", Secret::new("sk-old"))
            .unwrap();
        assert!(keyring_disabled());
        assert_eq!(default_chain().get("openai").unwrap().expose(), "sk-old");

        // The ANSEO_* names win when both are set.
        std::env::set_var(DISABLE_KEYRING_ENV, "0");
        assert!(!keyring_disabled());
        std::env::set_var(AGE_PASSPHRASE_ENV, "new-passphrase");
        use secrecy::ExposeSecret as _;
        assert_eq!(
            AgeFileStore::read_passphrase().unwrap().expose_secret(),
            "new-passphrase"
        );

        for (name, value) in names.iter().zip(prior) {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }

    #[test]
    fn age_file_set_creates_missing_parent_dirs() {
        // `default_secrets_path` nests the file under `<config>/anseo/`; on a
        // fresh config dir that subdirectory does not exist. `set` must create
        // it rather than erroring with ENOENT (which would silently fall the
        // chain through to the ephemeral in-memory leg).
        let _env_guard = AGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anseo").join("secrets.age");
        assert!(!path.parent().unwrap().exists());
        let prior = std::env::var_os(AGE_PASSPHRASE_ENV);
        std::env::set_var(AGE_PASSPHRASE_ENV, "test-passphrase");

        let store = AgeFileStore::at(path.clone());
        store.set("openai", Secret::new("sk-nested")).unwrap();
        assert!(path.exists(), "secrets file should have been created");
        assert_eq!(store.get("openai").unwrap().expose(), "sk-nested");

        match prior {
            Some(v) => std::env::set_var(AGE_PASSPHRASE_ENV, v),
            None => std::env::remove_var(AGE_PASSPHRASE_ENV),
        }
    }

    // ---------- Provider-secret keying (Story 36.7) ----------

    #[test]
    fn provider_secret_key_shape() {
        assert_eq!(provider_secret_key("proj-a", "openai"), "proj-a:openai");
    }

    #[test]
    fn provider_secret_project_scoped_isolation() {
        // Two projects store the same provider under their own namespaces; a
        // read for one project must never see the other's key.
        let store = InMemoryStore::new();
        set_provider_secret(&store, "proj-a", "openai", Secret::new("sk-a")).unwrap();
        set_provider_secret(&store, "proj-b", "openai", Secret::new("sk-b")).unwrap();

        assert_eq!(
            get_provider_secret(&store, "proj-a", "openai")
                .unwrap()
                .expose(),
            "sk-a"
        );
        assert_eq!(
            get_provider_secret(&store, "proj-b", "openai")
                .unwrap()
                .expose(),
            "sk-b"
        );
    }

    #[test]
    fn provider_secret_missing_for_unconfigured_project() {
        let store = InMemoryStore::new();
        set_provider_secret(&store, "proj-a", "openai", Secret::new("sk-a")).unwrap();
        assert!(matches!(
            get_provider_secret(&store, "proj-b", "openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn provider_secret_legacy_global_fallback() {
        // A key stored under the legacy bare-provider namespace (pre-36.7) must
        // still resolve for any project via the read fallback.
        let store = InMemoryStore::new();
        store.set("openai", Secret::new("sk-legacy")).unwrap();

        assert_eq!(
            get_provider_secret(&store, "any-project", "openai")
                .unwrap()
                .expose(),
            "sk-legacy"
        );
    }

    #[test]
    fn provider_secret_scoped_wins_over_legacy() {
        // When BOTH a project-scoped key and a legacy global key exist, the
        // project-scoped one takes precedence.
        let store = InMemoryStore::new();
        store.set("openai", Secret::new("sk-legacy")).unwrap();
        set_provider_secret(&store, "proj-a", "openai", Secret::new("sk-scoped")).unwrap();

        assert_eq!(
            get_provider_secret(&store, "proj-a", "openai")
                .unwrap()
                .expose(),
            "sk-scoped"
        );
    }

    #[test]
    fn provider_and_benchmark_kek_namespaces_do_not_collide() {
        // The benchmark KEK keys as `benchmark-kek:<project_id>`; provider
        // secrets key as `<project_id>:<provider>`. Even when the same project
        // id is used, the two keys are distinct strings and writing one must
        // not affect reads of the other.
        let store = InMemoryStore::new();
        let project_id = "proj-shared";

        // Provider secret write.
        set_provider_secret(&store, project_id, "openai", Secret::new("sk-provider")).unwrap();
        // Simulate a benchmark KEK write under its own namespace.
        let kek_key = format!("{BENCHMARK_KEK_KEY_PREFIX}:{project_id}");
        store.set(&kek_key, Secret::new("kek-material")).unwrap();

        // Provider read returns the provider secret, not the KEK.
        assert_eq!(
            get_provider_secret(&store, project_id, "openai")
                .unwrap()
                .expose(),
            "sk-provider"
        );
        // KEK read returns the KEK, not the provider secret.
        assert_eq!(store.get(&kek_key).unwrap().expose(), "kek-material");

        // And the two keys are genuinely different strings.
        assert_ne!(provider_secret_key(project_id, "openai"), kek_key);
    }

    #[test]
    fn remove_provider_secret_scoped_only() {
        // remove_provider_secret must delete the scoped key but leave any
        // legacy global key (bare provider name) untouched.
        let store = InMemoryStore::new();
        // Set both scoped and legacy keys.
        set_provider_secret(&store, "proj-a", "openai", Secret::new("sk-scoped")).unwrap();
        store.set("openai", Secret::new("sk-legacy")).unwrap();

        // Removing the scoped key…
        remove_provider_secret(&store, "proj-a", "openai").unwrap();
        // …means the scoped read now falls back to legacy.
        assert_eq!(
            get_provider_secret(&store, "proj-a", "openai")
                .unwrap()
                .expose(),
            "sk-legacy"
        );
    }

    #[test]
    fn remove_provider_secret_absent_is_ok() {
        // Removing a provider secret that was never set is idempotent.
        let store = InMemoryStore::new();
        remove_provider_secret(&store, "proj-a", "openai").unwrap();
        assert!(matches!(
            get_provider_secret(&store, "proj-a", "openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn remove_provider_secret_cross_project_isolation() {
        // Removing one project's key must not affect another project's key.
        let store = InMemoryStore::new();
        set_provider_secret(&store, "proj-a", "openai", Secret::new("sk-a")).unwrap();
        set_provider_secret(&store, "proj-b", "openai", Secret::new("sk-b")).unwrap();

        remove_provider_secret(&store, "proj-a", "openai").unwrap();

        // proj-a's key is gone.
        assert!(matches!(
            get_provider_secret(&store, "proj-a", "openai"),
            Err(SecretStoreError::NotFound { .. })
        ));
        // proj-b's key is unaffected.
        assert_eq!(
            get_provider_secret(&store, "proj-b", "openai")
                .unwrap()
                .expose(),
            "sk-b"
        );
    }
}
