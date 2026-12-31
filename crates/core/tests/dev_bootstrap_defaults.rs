//! Story 71.1 — the shipped dev bootstrap key, and the standalone preflight
//! that refuses every published dev key on a public bind.

#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

use anseo_core::legacy_compat::{
    is_well_known_dev_bootstrap_default, DEV_BOOTSTRAP_DEFAULT, LEGACY_DEV_BOOTSTRAP_DEFAULT,
};

fn infra(path: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../infra")
        .join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn compose(path: &str) -> serde_yaml::Value {
    serde_yaml::from_str(&infra(path)).expect("compose yaml")
}

#[test]
fn shipped_defaults_are_the_new_dev_key() {
    let expected = format!("${{ANSEO_BOOTSTRAP_API_KEY:-{DEV_BOOTSTRAP_DEFAULT}}}");
    for file in ["docker/compose.yml", "standalone/compose.yml"] {
        let services = &compose(file)["services"];
        assert_eq!(
            services["api"]["environment"]["ANSEO_BOOTSTRAP_API_KEY"], *expected,
            "{file}"
        );
        assert_eq!(
            services["web"]["environment"]["ANSEO_API_KEY"], *expected,
            "{file}"
        );
    }
    let preflight = &compose("standalone/compose.yml")["services"]["preflight"];
    assert_eq!(
        preflight["environment"]["ANSEO_BOOTSTRAP_API_KEY"],
        *expected
    );
    assert!(infra("standalone/.env.example")
        .lines()
        .any(|line| line == format!("ANSEO_BOOTSTRAP_API_KEY={DEV_BOOTSTRAP_DEFAULT}")));
}

/// Run the preflight script from the compose file, exactly as shipped.
fn preflight(bind_host: &str, key: &str) -> bool {
    let compose = compose("standalone/compose.yml");
    let command = compose["services"]["preflight"]["command"]
        .as_sequence()
        .expect("command list");
    let args: Vec<String> = command
        .iter()
        // Compose turns `$$` into `$` before the container sees it.
        .map(|arg| arg.as_str().unwrap().replace("$$", "$"))
        .collect();
    Command::new(&args[0])
        .args(&args[1..])
        .env("ANSEO_BIND_HOST", bind_host)
        .env("ANSEO_BOOTSTRAP_API_KEY", key)
        .env("ANSEO_KEYRING_PASSPHRASE", "strong-passphrase")
        .env("POSTGRES_PASSWORD", "strong-password")
        .output()
        .expect("run preflight")
        .status
        .success()
}

#[test]
fn public_bind_refuses_both_published_dev_keys() {
    let own_key = "anseo_0123456789ABCDEFGHIJKLMNOPQRSTUV";
    assert!(!is_well_known_dev_bootstrap_default(own_key));
    for key in [DEV_BOOTSTRAP_DEFAULT, LEGACY_DEV_BOOTSTRAP_DEFAULT, ""] {
        assert!(!preflight("0.0.0.0", key), "public bind allowed `{key}`");
        assert!(preflight("127.0.0.1", key), "local bind refused `{key}`");
    }
    assert!(preflight("0.0.0.0", own_key));
}
