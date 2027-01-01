//! Story 66.6 — self-serve workspace provisioning for new WorkOS sign-ups.
//!
//! The switch is parsed in every build so a typo fails at boot. Everything else
//! exists only with the `workos` feature.

#[cfg(feature = "workos")]
mod client_ip;
#[cfg(feature = "workos")]
mod settings;
#[cfg(feature = "workos")]
pub(crate) mod turnstile;
#[cfg(feature = "workos")]
pub(crate) mod workos_api;

#[cfg(feature = "workos")]
pub use client_ip::ClientIpPolicy;
#[cfg(feature = "workos")]
pub(crate) use settings::Enabled;
#[cfg(feature = "workos")]
pub use settings::{
    Provisioning, ProvisioningConfig, DEFAULT_HTTP_TIMEOUT, DEFAULT_TURNSTILE_SITEVERIFY_URL,
};

pub const SELF_SERVE_ENV: &str = "ANSEO_SELF_SERVE_PROVISIONING";

/// `ANSEO_SELF_SERVE_PROVISIONING`. Off unless explicitly turned on, in every
/// environment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelfServeSwitch {
    #[default]
    Off,
    On,
}

impl SelfServeSwitch {
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim) {
            None | Some("") | Some("off") | Some("false") | Some("0") => Ok(Self::Off),
            Some("on") | Some("true") | Some("1") => Ok(Self::On),
            Some(other) => Err(format!(
                "{SELF_SERVE_ENV} must be `on`/`true`/`1` or `off`/`false`/`0`, got `{other}`"
            )),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var(SELF_SERVE_ENV) {
            Ok(value) => Self::parse(Some(&value)),
            Err(std::env::VarError::NotPresent) => Ok(Self::Off),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(format!("{SELF_SERVE_ENV} is not valid text"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_explicitly_on_and_typos_are_errors() {
        for off in [None, Some(""), Some("off"), Some("false"), Some("0")] {
            assert_eq!(SelfServeSwitch::parse(off), Ok(SelfServeSwitch::Off));
        }
        for on in ["on", "true", "1"] {
            assert_eq!(SelfServeSwitch::parse(Some(on)), Ok(SelfServeSwitch::On));
        }
        for bad in ["ON", "yes", "enabled", "2"] {
            assert!(SelfServeSwitch::parse(Some(bad)).is_err(), "{bad}");
        }
    }
}
