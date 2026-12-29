//! Story 66.1 — `ANSEO_AUTH_PROVIDER` switch.

pub const AUTH_PROVIDER_ENV: &str = "ANSEO_AUTH_PROVIDER";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuthProvider {
    /// Project API keys plus the legacy signup and SSO stub routes.
    #[default]
    Legacy,
    /// WorkOS AuthKit access tokens; legacy signup and SSO stubs return 410.
    Workos,
}

impl AuthProvider {
    pub fn is_workos(self) -> bool {
        self == Self::Workos
    }

    /// Unset or empty means legacy. An unrecognised value is an error so a
    /// typo cannot leave the legacy signup enabled.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim) {
            None | Some("") | Some("legacy") => Ok(Self::Legacy),
            Some("workos") => Ok(Self::Workos),
            Some(other) => Err(format!(
                "{AUTH_PROVIDER_ENV} must be `legacy` or `workos`, got `{other}`"
            )),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        Self::parse(std::env::var(AUTH_PROVIDER_ENV).ok().as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_legacy_and_typos_are_errors() {
        assert_eq!(AuthProvider::parse(None), Ok(AuthProvider::Legacy));
        assert_eq!(AuthProvider::parse(Some("")), Ok(AuthProvider::Legacy));
        assert_eq!(
            AuthProvider::parse(Some("workos")),
            Ok(AuthProvider::Workos)
        );
        assert!(AuthProvider::parse(Some("WorkOS ")).is_err());
    }
}
