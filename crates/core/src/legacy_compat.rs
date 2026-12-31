//! Legacy-name compatibility. The only Rust module allowed to contain pre-rename names.
//!
//! Installs, API keys and clients from before the Anseo rename keep working
//! through the values below. Everything else in the workspace asks this module
//! instead of spelling an old name; `scripts/check-no-legacy-names.sh` enforces
//! that. The `ANSEO_*` / `anseo` spelling always wins when both are present.

use std::path::{Path, PathBuf};

use crate::api_key::{API_KEY_HEADER, KEY_PREFIX};

// ---------- API keys ----------

/// Prefix of API keys issued before the rename. Still accepted, never issued.
pub const LEGACY_KEY_PREFIX: &str = "ogeo_";

/// Every prefix an API key may carry, canonical first.
pub fn accepted_key_prefixes() -> [&'static str; 2] {
    [KEY_PREFIX, LEGACY_KEY_PREFIX]
}

/// The random portion of `key`, when it starts with an accepted prefix.
pub fn strip_key_prefix(key: &str) -> Option<&str> {
    accepted_key_prefixes()
        .into_iter()
        .find_map(|prefix| key.strip_prefix(prefix))
}

/// Bootstrap key shipped as the default in the compose files.
pub const DEV_BOOTSTRAP_DEFAULT: &str = "anseo_DevComposeBootstrapKeyDoNotUse01";

/// Bootstrap key the compose files shipped before the rename.
pub const LEGACY_DEV_BOOTSTRAP_DEFAULT: &str = "ogeo_DevComposeBootstrapKeyDoNotUse01";

/// Whether `key` is a published dev credential, current or pre-rename.
///
/// This is for refusing or warning about those values only. The two are
/// separate credentials with separate hashes: neither authenticates as the
/// other, and nothing here may be used to make them equivalent.
pub fn is_well_known_dev_bootstrap_default(key: &str) -> bool {
    [DEV_BOOTSTRAP_DEFAULT, LEGACY_DEV_BOOTSTRAP_DEFAULT].contains(&key)
}

// ---------- HTTP headers ----------

pub const LEGACY_API_KEY_HEADER: &str = "X-OpenGEO-API-Key";
pub const LEGACY_PROJECT_HEADER: &str = "X-OpenGEO-Project";
pub const LEGACY_WEBHOOK_SIGNATURE_HEADER: &str = "X-OpenGEO-Signature";

/// Pre-rename spellings of a canonical request header, still accepted from
/// clients. Empty when the header never had another name.
pub fn legacy_header_names(canonical: &str) -> &'static [&'static str] {
    if canonical.eq_ignore_ascii_case(API_KEY_HEADER) {
        &[LEGACY_API_KEY_HEADER]
    } else if canonical.eq_ignore_ascii_case("X-Anseo-Project") {
        &[LEGACY_PROJECT_HEADER]
    } else {
        &[]
    }
}

/// The value of `canonical`, else of the first legacy spelling present.
pub fn header_with_fallback<'a>(
    headers: &'a http::HeaderMap,
    canonical: &str,
) -> Option<&'a http::HeaderValue> {
    headers.get(canonical).or_else(|| {
        legacy_header_names(canonical)
            .iter()
            .find_map(|name| headers.get(*name))
    })
}

// ---------- Environment variables ----------

pub const LEGACY_API_BIND_ENV: &[&str] = &["OPENGEO_API_BIND", "OGEO_BIND_ADDR"];
pub const LEGACY_CONFIG_ENV: &[&str] = &["OPENGEO_CONFIG", "OGEO_CONFIG"];
pub const LEGACY_LOG_ENV: &[&str] = &["OPENGEO_LOG"];
pub const LEGACY_KEYRING_PASSPHRASE_ENV: &[&str] = &["OPENGEO_KEYRING_PASSPHRASE"];
pub const LEGACY_DISABLE_KEYRING_ENV: &[&str] = &["OPENGEO_DISABLE_KEYRING"];
pub const LEGACY_PLUGIN_REGISTRY_URL_ENV: &[&str] = &["OPENGEO_PLUGIN_REGISTRY_URL"];
pub const LEGACY_MCP_BIN_ENV: &[&str] = &["OPENGEO_MCP_BIN"];
pub const LEGACY_WIRE_SCHEMA_UPDATE_ENV: &[&str] = &["OPENGEO_WIRE_SCHEMA_UPDATE"];

/// Read `canonical`, else the first of `legacy` that is set.
pub fn env_with_fallback(canonical: &str, legacy: &[&str]) -> Option<String> {
    first_set(canonical, legacy, |name| std::env::var(name).ok())
}

fn first_set(
    canonical: &str,
    legacy: &[&str],
    get: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    get(canonical).or_else(|| legacy.iter().find_map(|name| get(name)))
}

/// Address the API binds: `ANSEO_API_BIND`, `ANSEO_BIND_ADDR`, then the
/// pre-rename names.
pub fn api_bind_env() -> Option<String> {
    env_with_fallback("ANSEO_API_BIND", &["ANSEO_BIND_ADDR"]).or_else(|| {
        LEGACY_API_BIND_ENV
            .iter()
            .find_map(|n| std::env::var(n).ok())
    })
}

/// Path of the project config named by the environment, if any.
pub fn config_path_env() -> Option<String> {
    env_with_fallback("ANSEO_CONFIG", LEGACY_CONFIG_ENV)
}

/// Root plugin-signing keys pinned when this crate was compiled.
pub fn root_pubkey_build_env() -> Option<&'static str> {
    option_env!("ANSEO_ROOT_PUBKEY").or(option_env!("OPENGEO_ROOT_PUBKEY"))
}

// ---------- Files and directories ----------

/// Project config filename used before `anseo.yaml`.
pub const LEGACY_CONFIG_FILENAME: &str = "opengeo.yaml";

/// Per-user config/data subdirectory used before `anseo`.
pub const LEGACY_DIR_NAME: &str = "opengeo";

/// Working-directory marker directory used before `.anseo`.
pub const LEGACY_MARKER_DIR: &str = ".opengeo";

/// Database name inside the managed Postgres cluster. Kept for every cluster,
/// new or existing: a second name would make an existing cluster look empty.
pub const MANAGED_DB_NAME: &str = "opengeo";

/// Pick the directory to read and write: `new_path`, unless only
/// `legacy_path` holds the data. Nothing is ever moved.
///
/// `contents` names entries (relative to either directory) that prove the data
/// is there. Directory existence alone is not enough: the `anseo` directories
/// are shared with other features (`secrets.age`, `sentinel.uuid`), so on an
/// existing install the new directory is usually present but unrelated.
pub fn resolve_dir(new_path: PathBuf, legacy_path: PathBuf, contents: &[&str]) -> PathBuf {
    let holds_data = |dir: &Path| contents.iter().any(|entry| dir.join(entry).exists());
    if !holds_data(&new_path) && holds_data(&legacy_path) {
        legacy_path
    } else {
        new_path
    }
}

/// Plugin home under a user config directory.
pub fn plugin_home_under(config_home: &Path) -> PathBuf {
    resolve_dir(
        config_home.join("anseo"),
        config_home.join(LEGACY_DIR_NAME),
        &["installed.toml", "trusted_keys.toml", "plugins"],
    )
}

/// Managed datastore root under a user data directory.
pub fn datastore_root_under(data_home: &Path) -> PathBuf {
    resolve_dir(
        data_home.join("anseo"),
        data_home.join(LEGACY_DIR_NAME),
        &["pgdata/PG_VERSION"],
    )
}

/// Directory holding the selected-project marker for `working_dir`.
pub fn marker_dir_under(working_dir: &Path, marker_file: &str) -> PathBuf {
    resolve_dir(
        working_dir.join(".anseo"),
        working_dir.join(LEGACY_MARKER_DIR),
        &[marker_file],
    )
}

// ---------- Stable values ----------
//
// These feed hashes that are already stored. Changing one changes every
// derived project/prompt ID or crawler visitor hash.

/// Hash input for a project ID.
pub fn project_id_input(brand_name: &str) -> String {
    format!("opengeo:v0.1:project:{}", brand_name.trim().to_lowercase())
}

/// Hash input for a prompt ID.
pub fn prompt_id_input(brand_name: &str, prompt_name: &str) -> String {
    format!(
        "opengeo:v0.1:prompt:{}::{}",
        brand_name.trim().to_lowercase(),
        prompt_name.trim().to_lowercase()
    )
}

/// Crawler privacy salt used when `ANSEO_CRAWLER_PRIVACY_SALT` is unset.
pub const DEFAULT_CRAWLER_PRIVACY_SALT: &str = "opengeo-crawler";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_key::{looks_like_key, sha256_hex, verify_token, KeyLookup, VerifyOutcome};
    use crate::{project_id_for_name, prompt_id_for, Config};
    use std::fs;

    fn legacy_key() -> String {
        format!("ogeo_{}", "A".repeat(32))
    }

    #[test]
    fn legacy_key_keeps_its_hash_and_authenticates() {
        let key = legacy_key();
        assert!(looks_like_key(&key));
        // Pinned: the hash already stored for a key of this shape.
        let stored = "dbe19df3056750e6452460fdfc8ead79b04828b64167631cbf5bf9c560e8f5d4";
        assert_eq!(sha256_hex(&key), stored);

        let project_id = uuid::Uuid::from_u128(7);
        let active: Box<KeyLookup> = Box::new(move |h| (h == stored).then_some(project_id));
        assert_eq!(
            verify_token(&key, &*active),
            VerifyOutcome::Authorized { project_id }
        );
        // The same random part under the new prefix is a different key.
        let renamed = format!("anseo_{}", "A".repeat(32));
        assert_eq!(
            verify_token(&renamed, &*active),
            VerifyOutcome::UnknownOrRevoked
        );
    }

    #[test]
    fn revoked_legacy_key_is_refused() {
        let revoked: Box<KeyLookup> = Box::new(|_| None);
        assert_eq!(
            verify_token(&legacy_key(), &*revoked),
            VerifyOutcome::UnknownOrRevoked
        );
    }

    #[test]
    fn malformed_legacy_keys_are_refused() {
        for bad in ["ogeo_", "ogeo_short", "OGEO_AAA"] {
            assert!(!looks_like_key(bad), "{bad}");
        }
        assert!(!looks_like_key(&format!("{}A", legacy_key())));
        assert!(!looks_like_key(&format!("anseo_{}", legacy_key())));
    }

    #[test]
    fn dev_defaults_are_both_refused_and_never_equivalent() {
        assert!(is_well_known_dev_bootstrap_default(DEV_BOOTSTRAP_DEFAULT));
        assert!(is_well_known_dev_bootstrap_default(
            LEGACY_DEV_BOOTSTRAP_DEFAULT
        ));
        assert!(!is_well_known_dev_bootstrap_default(&legacy_key()));

        for (stored, other) in [
            (DEV_BOOTSTRAP_DEFAULT, LEGACY_DEV_BOOTSTRAP_DEFAULT),
            (LEGACY_DEV_BOOTSTRAP_DEFAULT, DEV_BOOTSTRAP_DEFAULT),
        ] {
            assert!(looks_like_key(stored));
            let hash = sha256_hex(stored);
            let project_id = uuid::Uuid::from_u128(1);
            let lookup: Box<KeyLookup> = Box::new(move |h| (h == hash).then_some(project_id));
            assert_eq!(
                verify_token(stored, &*lookup),
                VerifyOutcome::Authorized { project_id }
            );
            assert_eq!(
                verify_token(other, &*lookup),
                VerifyOutcome::UnknownOrRevoked
            );
        }
    }

    #[test]
    fn legacy_headers_are_a_fallback_only() {
        for (canonical, legacy) in [
            ("X-Anseo-API-Key", "X-OpenGEO-API-Key"),
            ("X-Anseo-Project", "x-opengeo-project"),
        ] {
            let legacy: http::HeaderName = legacy.parse().unwrap();
            let mut headers = http::HeaderMap::new();
            assert!(header_with_fallback(&headers, canonical).is_none());
            headers.insert(legacy, "old".parse().unwrap());
            assert_eq!(header_with_fallback(&headers, canonical).unwrap(), "old");
            headers.insert(
                canonical.parse::<http::HeaderName>().unwrap(),
                "new".parse().unwrap(),
            );
            assert_eq!(header_with_fallback(&headers, canonical).unwrap(), "new");
        }
        assert!(legacy_header_names("X-Anseo-Operator-Actor").is_empty());
    }

    #[test]
    fn env_prefers_canonical_then_legacy_in_order() {
        let env = |set: &'static [(&str, &str)]| {
            move |name: &str| {
                set.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        let read = |set| first_set("ANSEO_CONFIG", LEGACY_CONFIG_ENV, env(set));
        assert_eq!(read(&[]), None);
        assert_eq!(read(&[("OGEO_CONFIG", "b")]).as_deref(), Some("b"));
        assert_eq!(
            read(&[("OGEO_CONFIG", "b"), ("OPENGEO_CONFIG", "a")]).as_deref(),
            Some("a")
        );
        assert_eq!(
            read(&[("OPENGEO_CONFIG", "a"), ("ANSEO_CONFIG", "new")]).as_deref(),
            Some("new")
        );
    }

    /// One test, because the process environment is shared between threads.
    #[test]
    fn api_bind_reads_every_name_with_anseo_first() {
        let names = [
            "ANSEO_API_BIND",
            "ANSEO_BIND_ADDR",
            "OPENGEO_API_BIND",
            "OGEO_BIND_ADDR",
        ];
        let prior: Vec<_> = names.iter().map(std::env::var_os).collect();
        for name in names {
            std::env::remove_var(name);
        }
        assert_eq!(api_bind_env(), None);
        // Set from the weakest to the strongest: each one must take over.
        for name in names.iter().rev() {
            std::env::set_var(name, *name);
            assert_eq!(api_bind_env().as_deref(), Some(*name));
        }
        for (name, value) in names.iter().zip(prior) {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }

    #[test]
    fn legacy_config_file_is_migrated_only_when_the_new_one_is_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let new = tmp.path().join("anseo.yaml");
        let old = tmp.path().join(LEGACY_CONFIG_FILENAME);
        fs::write(&old, "old").unwrap();
        assert_eq!(Config::auto_migrate_config_filename(&new, &old), new);
        assert_eq!(fs::read_to_string(&new).unwrap(), "old");
        assert!(!old.exists());

        fs::write(&old, "stale").unwrap();
        Config::auto_migrate_config_filename(&new, &old);
        assert_eq!(fs::read_to_string(&new).unwrap(), "old");
        assert!(old.exists());
    }

    fn touch(path: PathBuf) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    #[test]
    fn plugin_home_uses_legacy_until_the_new_one_has_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        assert_eq!(plugin_home_under(base), base.join("anseo"));
        touch(base.join("opengeo/installed.toml"));
        assert_eq!(plugin_home_under(base), base.join("opengeo"));
        // `anseo/` already exists on current installs for the secrets file.
        touch(base.join("anseo/secrets.age"));
        assert_eq!(plugin_home_under(base), base.join("opengeo"));
        touch(base.join("anseo/installed.toml"));
        assert_eq!(plugin_home_under(base), base.join("anseo"));
    }

    #[test]
    fn datastore_uses_legacy_cluster_until_the_new_one_is_initialised() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        assert_eq!(datastore_root_under(base), base.join("anseo"));
        touch(base.join("opengeo/pgdata/PG_VERSION"));
        // `anseo/` already exists on current installs for the sentinel file.
        touch(base.join("anseo/sentinel.uuid"));
        assert_eq!(datastore_root_under(base), base.join("opengeo"));
        assert!(base.join("opengeo/pgdata/PG_VERSION").exists());
        touch(base.join("anseo/pgdata/PG_VERSION"));
        assert_eq!(datastore_root_under(base), base.join("anseo"));
    }

    #[test]
    fn marker_uses_legacy_until_the_new_one_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let resolve = || marker_dir_under(base, "selected-project");
        assert_eq!(resolve(), base.join(".anseo"));
        touch(base.join(".opengeo/selected-project"));
        assert_eq!(resolve(), base.join(".opengeo"));
        touch(base.join(".anseo/selected-project"));
        assert_eq!(resolve(), base.join(".anseo"));
    }

    /// Golden values computed outside this codebase from the derivation inputs.
    #[test]
    fn stable_values_are_unchanged() {
        assert_eq!(
            project_id_for_name(" Acme ").to_string(),
            "14N8179XXNB2V67N1CBKF9YNAT"
        );
        assert_eq!(
            prompt_id_for("Acme", "AI-monitoring-tools").to_string(),
            "7V7BSSGTPC1PGSRSEGCB1MBRNW"
        );
        assert_eq!(DEFAULT_CRAWLER_PRIVACY_SALT, "opengeo-crawler");
        assert_eq!(MANAGED_DB_NAME, "opengeo");
    }
}
