//! Safe-to-show forms of a database connection string.
//!
//! `DATABASE_URL` normally carries the database password
//! (`postgres://user:password@host:port/db`). Nothing the CLI prints, logs or
//! puts into an error may contain it. This module is the one place that knows
//! how to turn a connection string into a text that can be shown:
//!
//! - [`redact_database_url`] gives the text to show.
//! - [`DatabaseUrl`] holds a connection string so that `{}` and `{:?}` can only
//!   print the redacted form.
//! - [`redact_database_error`] gives the safe text of a connection error. The
//!   driver and the server can quote pieces of a malformed URL, so their error
//!   text is never shown as it is.
//! - [`scrub_database_secrets`] and [`scrub_tool_output`] mask the secrets of
//!   one connection string in text that came from somewhere else (the driver,
//!   or the error output of `pg_dump` / `psql`).
//!
//! # Rules of [`redact_database_url`]
//!
//! A URL (`scheme://...`) keeps scheme, user, host, port, database name, and
//! the query parameters in [`SAFE_PARAMETERS`]. The password becomes
//! [`REDACTED`]. Every other query parameter keeps its name and gets
//! [`REDACTED`] as its value (`password`, `sslpassword`, `sslkey`, `passfile`,
//! `options`, and any name this module does not know). A parameter name that is
//! not a plain identifier is masked too. The fragment is dropped.
//!
//! A key-value connection string (`host=... password=...`, the libpq form that
//! `anseo db backup` / `anseo db restore` hand to `pg_dump` / `psql`) follows
//! the same rule per keyword.
//!
//! Anything else is not echoed at all: the result is
//! [`UNPARSEABLE_DATABASE_URL`]. A malformed connection string can still
//! contain the password, so no part of it is shown. This includes a URL where
//! an `@` shows up after the host: there an unencoded `/`, `?` or `#` in the
//! password has moved the rest of the password into the path, query or
//! fragment.

use std::fmt;

use anseo_core::AnseoError;

/// What replaces a secret value.
pub const REDACTED: &str = "***";

/// What is shown in place of a connection string that cannot be parsed.
pub const UNPARSEABLE_DATABASE_URL: &str = "<unparseable database URL>";

/// What is shown in place of an error text that cannot be made safe.
pub const HIDDEN_ERROR_DETAIL: &str = "the database URL could not be parsed, so the error \
     details are hidden (its password cannot be masked in them); check DATABASE_URL";

/// Connection parameters whose value is safe to show. The names are the libpq
/// keywords, which are also the URL query parameter names; sqlx uses the same
/// names plus its own `statement-cache-capacity`.
pub const SAFE_PARAMETERS: &[&str] = &[
    "application_name",
    "channel_binding",
    "client_encoding",
    "connect_timeout",
    "dbname",
    "gssencmode",
    "host",
    "hostaddr",
    "port",
    "sslcert",
    "sslmode",
    "sslnegotiation",
    "sslrootcert",
    "statement-cache-capacity",
    "target_session_attrs",
    "user",
];

/// Turn a database connection string into a text that is safe to show.
///
/// See the module documentation for the exact rules.
pub fn redact_database_url(raw: &str) -> String {
    match Analysis::of(raw) {
        Some(analysis) => analysis.redacted,
        None => UNPARSEABLE_DATABASE_URL.to_string(),
    }
}

/// Mask the secrets of the connection string `raw_url` wherever they appear in
/// `text`.
///
/// The whole connection string is replaced by its redacted form. The password
/// and every masked parameter value are replaced by [`REDACTED`], both as
/// written and percent-decoded. A secret that is equal to a part the redacted
/// form shows anyway (user, host, port, database name, a safe parameter value)
/// is left alone: with `postgres://anseo:anseo@localhost/anseo` the server's
/// `database "anseo" does not exist` stays readable, and it tells nothing the
/// redacted URL does not tell.
///
/// Returns `None` when the connection string cannot be parsed. Its secrets are
/// then unknown, `text` cannot be made safe, and the caller must not show
/// `text` at all.
pub fn scrub_database_secrets(text: &str, raw_url: &str) -> Option<String> {
    let analysis = Analysis::of(raw_url)?;
    let mut out = text.replace(raw_url.trim(), &analysis.redacted);
    let mut secrets = analysis.secrets;
    secrets.retain(|secret| !secret.is_empty() && !analysis.shown_values.contains(secret));
    // Longest first, so a secret that contains another is masked as a whole.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
    for secret in &secrets {
        out = out.replace(secret.as_str(), REDACTED);
    }
    Some(out)
}

/// [`scrub_database_secrets`] for the output of another program that parsed
/// the connection string itself (`pg_dump`, `psql`).
///
/// Also returns `None` for a URL with more than one `@`. This module ends the
/// user and password part at the last `@`; libpq may cut at another one and
/// quote a piece of the password that is not the whole password.
pub fn scrub_tool_output(text: &str, raw_url: &str) -> Option<String> {
    if raw_url.contains("://") && raw_url.matches('@').count() > 1 {
        return None;
    }
    scrub_database_secrets(text, raw_url)
}

/// The text of a database connection error that is safe to show.
///
/// The database driver builds its errors from the URL it was given, and a
/// server quotes the names it was asked for. With a malformed URL a piece of
/// the password can land there: `DATABASE_URL=anseo:pw@host/db` (the scheme is
/// missing) makes the driver ask the default local server for the database
/// `pw@host/db`, and the server answers `database "pw@host/db" does not
/// exist`. So the error text of a connection attempt is never shown as it is.
/// The secrets of `raw_url` are masked in it; when `raw_url` cannot be parsed,
/// [`HIDDEN_ERROR_DETAIL`] is shown in its place.
pub fn redact_database_error(error: &dyn fmt::Display, raw_url: &str) -> String {
    scrub_database_secrets(&error.to_string(), raw_url)
        .unwrap_or_else(|| HIDDEN_ERROR_DETAIL.to_string())
}

/// The error for a failed database connection, with the text made safe by
/// [`redact_database_error`]. It maps to the same `internal error: ...`
/// message and exit code as the storage error it replaces.
pub fn database_connect_error(error: &dyn fmt::Display, raw_url: &str) -> AnseoError {
    AnseoError::Internal(anyhow::anyhow!(redact_database_error(error, raw_url)))
}

/// A database connection string that cannot be printed by accident.
///
/// `Display` and `Debug` both give the redacted form, so a struct that holds a
/// `DatabaseUrl` can derive `Debug` and be logged without showing the password.
/// The only way to the real value is [`DatabaseUrl::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseUrl(String);

impl DatabaseUrl {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// The real connection string, password included. Only for handing to the
    /// database driver or a database tool; never for a message.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The text that is safe to show.
    pub fn redacted(&self) -> String {
        redact_database_url(&self.0)
    }
}

impl From<String> for DatabaseUrl {
    fn from(raw: String) -> Self {
        Self(raw)
    }
}

impl fmt::Display for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

impl fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DatabaseUrl({})", self.redacted())
    }
}

/// The result of parsing a connection string: what to show, and which literal
/// texts in it are secret.
struct Analysis {
    redacted: String,
    /// Every secret text, as written and decoded.
    secrets: Vec<String>,
    /// The values the redacted form shows: user, host, port, database name and
    /// the values of safe parameters.
    shown_values: Vec<String>,
}

impl Analysis {
    fn of(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.contains("://") {
            Self::of_url(raw)
        } else if raw.contains('=') {
            Self::of_key_value(raw)
        } else {
            None
        }
    }

    fn of_url(raw: &str) -> Option<Self> {
        let url = reqwest::Url::parse(raw).ok()?;
        if !url.has_authority() {
            return None;
        }
        // An `@` after the host means the password held an unencoded `/`, `?`
        // or `#`, and its tail now sits in the path, query or fragment.
        let after_host = [Some(url.path()), url.query(), url.fragment()];
        if after_host.into_iter().flatten().any(|s| s.contains('@')) {
            return None;
        }

        let mut secrets = Vec::new();
        let mut shown_values = Vec::new();
        let database = url.path().trim_start_matches('/');
        for value in [url.username(), url.host_str().unwrap_or(""), database] {
            push_secret(&mut shown_values, value);
        }
        if let Some(port) = url.port() {
            shown_values.push(port.to_string());
        }

        let mut redacted = format!("{}://", url.scheme());
        redacted.push_str(url.username());
        if let Some(password) = url.password() {
            push_secret(&mut secrets, password);
            redacted.push(':');
            redacted.push_str(REDACTED);
        }
        if !url.username().is_empty() || url.password().is_some() {
            redacted.push('@');
        }
        redacted.push_str(url.host_str().unwrap_or(""));
        if let Some(port) = url.port() {
            redacted.push_str(&format!(":{port}"));
        }
        redacted.push_str(url.path());

        if let Some(query) = url.query() {
            let mut shown = Vec::new();
            for pair in query.split('&').filter(|pair| !pair.is_empty()) {
                let (name, value) = match pair.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (pair, None),
                };
                if is_safe_parameter(name) {
                    push_secret(&mut shown_values, value.unwrap_or(""));
                    shown.push(pair.to_string());
                    continue;
                }
                match value {
                    // An unknown name with a value: the name tells the operator
                    // which parameter it is, the value is masked.
                    Some(value) if is_plain_name(name) => {
                        push_secret(&mut secrets, value);
                        // A form-encoded value writes a space as `+`.
                        push_secret(&mut secrets, &value.replace('+', " "));
                        shown.push(format!("{name}={REDACTED}"));
                    }
                    // A bare word, or a name that is not an identifier: it can
                    // be anything, so none of it is shown.
                    _ => {
                        push_secret(&mut secrets, pair);
                        push_secret(&mut secrets, name);
                        if let Some(value) = value {
                            push_secret(&mut secrets, value);
                        }
                        shown.push(REDACTED.to_string());
                    }
                }
            }
            if !shown.is_empty() {
                redacted.push('?');
                redacted.push_str(&shown.join("&"));
            }
        }

        // The raw text of the password, as the user wrote it. The parser may
        // have re-encoded it (for example `@` to `%40`), and a tool that quotes
        // the connection string quotes what the user wrote.
        if let Some(written) = written_password(raw) {
            push_secret(&mut secrets, written);
        }

        Some(Self {
            redacted,
            secrets,
            shown_values,
        })
    }

    /// The libpq key-value form: `keyword = value` pairs separated by
    /// whitespace; a value may be single-quoted, and `\` escapes the next
    /// character.
    fn of_key_value(raw: &str) -> Option<Self> {
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0;
        let mut shown = Vec::new();
        let mut secrets = Vec::new();
        let mut shown_values = Vec::new();

        loop {
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i == chars.len() {
                break;
            }

            let name_start = i;
            while i < chars.len() && chars[i] != '=' && !chars[i].is_whitespace() {
                i += 1;
            }
            let name: String = chars[name_start..i].iter().collect();
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if name.is_empty() || i == chars.len() || chars[i] != '=' {
                return None;
            }
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }

            let value_start = i;
            let mut value = String::new();
            if i < chars.len() && chars[i] == '\'' {
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return None, // Unterminated quote.
                        Some('\'') => {
                            i += 1;
                            break;
                        }
                        Some('\\') => {
                            value.push(*chars.get(i + 1)?);
                            i += 2;
                        }
                        Some(c) => {
                            value.push(*c);
                            i += 1;
                        }
                    }
                }
            } else {
                while i < chars.len() && !chars[i].is_whitespace() {
                    if chars[i] == '\\' {
                        value.push(*chars.get(i + 1)?);
                        i += 2;
                    } else {
                        value.push(chars[i]);
                        i += 1;
                    }
                }
            }
            let written: String = chars[value_start..i].iter().collect();

            if is_safe_parameter(&name) {
                shown.push(format!("{name}={}", quote_key_value(&value)));
                shown_values.push(value);
            } else {
                secrets.push(value);
                secrets.push(written);
                if is_plain_name(&name) {
                    shown.push(format!("{name}={REDACTED}"));
                } else {
                    secrets.push(name);
                    shown.push(REDACTED.to_string());
                }
            }
        }

        if shown.is_empty() {
            return None;
        }
        Some(Self {
            redacted: shown.join(" "),
            secrets,
            shown_values,
        })
    }
}

fn is_safe_parameter(name: &str) -> bool {
    SAFE_PARAMETERS
        .iter()
        .any(|safe| safe.eq_ignore_ascii_case(name))
}

/// A parameter name that is safe to show next to a masked value.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '[' | ']'))
}

/// Record a secret as written and percent-decoded.
fn push_secret(secrets: &mut Vec<String>, written: &str) {
    secrets.push(written.to_string());
    secrets.push(percent_decode(written));
}

/// The password exactly as written in a URL: between the first `:` of the
/// user-info part and the last `@` of the authority.
fn written_password(raw: &str) -> Option<&str> {
    let after_scheme = &raw[raw.find("://")? + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let user_info = &authority[..authority.rfind('@')?];
    Some(user_info.split_once(':')?.1)
}

/// Percent-decode `text`. An escape that is not valid stays as written; bytes
/// that are not UTF-8 are replaced, because the result is only used to search
/// in text.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escape {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Write a key-value connection string value so that it reads back the same.
fn quote_key_value(value: &str) -> String {
    let plain = !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '\\');
    if plain {
        return value.to_string();
    }
    let mut out = String::from("'");
    for c in value.chars() {
        if c == '\'' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up password. It must never show up in any output.
    const MARKER: &str = "S3CRET-MARKER-unit";

    fn assert_no_marker(shown: &str) {
        assert!(!shown.contains(MARKER), "the password is shown: {shown}");
        assert!(!shown.contains("S3CRET"), "part of it is shown: {shown}");
    }

    #[test]
    fn the_password_is_replaced_and_the_rest_stays() {
        let shown = redact_database_url(&format!("postgres://anseo:{MARKER}@db.example:5432/app"));
        assert_eq!(shown, "postgres://anseo:***@db.example:5432/app");
    }

    #[test]
    fn the_postgresql_scheme_is_kept() {
        let shown = redact_database_url(&format!("postgresql://anseo:{MARKER}@db.example/app"));
        assert_eq!(shown, "postgresql://anseo:***@db.example/app");
    }

    #[test]
    fn a_url_without_password_is_shown_as_it_is() {
        assert_eq!(
            redact_database_url("postgres://anseo@db.example:5432/app"),
            "postgres://anseo@db.example:5432/app"
        );
        assert_eq!(
            redact_database_url("postgres://db.example/app"),
            "postgres://db.example/app"
        );
    }

    #[test]
    fn an_empty_password_has_nothing_to_hide() {
        // The URL parser drops the empty password with its `:`.
        assert_eq!(
            redact_database_url("postgres://anseo:@db.example/app"),
            "postgres://anseo@db.example/app"
        );
    }

    #[test]
    fn a_percent_encoded_password_is_replaced() {
        let shown = redact_database_url("postgres://anseo:S3CRET%2DMARKER%20x@db.example/app");
        assert_eq!(shown, "postgres://anseo:***@db.example/app");
    }

    #[test]
    fn an_encoded_at_colon_or_slash_in_the_password_is_replaced() {
        for password in [
            format!("{MARKER}%40tail"),
            format!("{MARKER}%3Atail"),
            format!("{MARKER}%2Ftail"),
            format!("a%40b%3A{MARKER}%2Fc"),
        ] {
            let shown = redact_database_url(&format!("postgres://anseo:{password}@db.example/app"));
            assert_eq!(shown, "postgres://anseo:***@db.example/app");
        }
    }

    #[test]
    fn an_unencoded_colon_or_at_in_the_password_is_replaced() {
        let shown = redact_database_url(&format!("postgres://anseo:a:{MARKER}@db.example/app"));
        assert_eq!(shown, "postgres://anseo:***@db.example/app");

        // The last `@` ends the user-info part, so the host is still right.
        let shown = redact_database_url(&format!("postgres://anseo:a@{MARKER}@db.example/app"));
        assert_eq!(shown, "postgres://anseo:***@db.example/app");
    }

    #[test]
    fn an_unencoded_slash_question_mark_or_hash_in_the_password_is_not_echoed() {
        // The parser ends the host at the first `/`, `?` or `#`, so the rest of
        // the password lands in the path, query or fragment. Nothing is shown.
        for raw in [
            format!("postgres://anseo:12/{MARKER}@db.example/app"),
            format!("postgres://anseo:12?{MARKER}@db.example/app"),
            format!("postgres://anseo:12#{MARKER}@db.example/app"),
            format!("postgres://anseo:{MARKER}/x@db.example/app"),
        ] {
            assert_eq!(redact_database_url(&raw), UNPARSEABLE_DATABASE_URL, "{raw}");
        }
    }

    #[test]
    fn a_socket_style_host_is_kept() {
        let shown = redact_database_url(&format!("postgres://anseo:{MARKER}@%2Ftmp%2Fdir/app"));
        assert_eq!(shown, "postgres://anseo:***@%2Ftmp%2Fdir/app");

        // The managed datastore URL: no password, socket directory as host.
        assert_eq!(
            redact_database_url("postgres://me@%2Fhome%2Fme%2F.local%2Fshare%2Fanseo%2Frun/anseo"),
            "postgres://me@%2Fhome%2Fme%2F.local%2Fshare%2Fanseo%2Frun/anseo"
        );
    }

    #[test]
    fn an_ipv6_host_is_kept() {
        let shown = redact_database_url(&format!("postgres://anseo:{MARKER}@[::1]:5433/app"));
        assert_eq!(shown, "postgres://anseo:***@[::1]:5433/app");
    }

    #[test]
    fn secret_query_parameters_are_masked_and_safe_ones_stay() {
        let shown = redact_database_url(&format!(
            "postgres://anseo@db.example/app?sslmode=require&password={MARKER}\
             &sslpassword={MARKER}&sslkey=/keys/{MARKER}.pem&passfile=/p/{MARKER}\
             &application_name=anseo&options=-c%20x%3D{MARKER}"
        ));
        assert_eq!(
            shown,
            "postgres://anseo@db.example/app?sslmode=require&password=***&sslpassword=***\
             &sslkey=***&passfile=***&application_name=anseo&options=***"
        );
    }

    #[test]
    fn an_unknown_query_parameter_is_masked() {
        let shown = redact_database_url(&format!(
            "postgres://anseo@db.example/app?token={MARKER}&{MARKER}&we%20ird={MARKER}"
        ));
        // A known-shape name keeps its name; a bare word and a name that is not
        // an identifier are masked as a whole.
        assert_eq!(shown, "postgres://anseo@db.example/app?token=***&***&***");
    }

    #[test]
    fn a_parameter_name_is_matched_without_regard_to_case() {
        let shown = redact_database_url(&format!(
            "postgres://anseo@db.example/app?SSLMODE=require&PASSWORD={MARKER}"
        ));
        assert_eq!(
            shown,
            "postgres://anseo@db.example/app?SSLMODE=require&PASSWORD=***"
        );
    }

    #[test]
    fn the_fragment_is_dropped() {
        let shown = redact_database_url(&format!("postgres://anseo:pw@db.example/app#{MARKER}"));
        assert_eq!(shown, "postgres://anseo:***@db.example/app");
    }

    #[test]
    fn a_string_that_is_not_a_url_is_not_echoed() {
        for raw in [
            String::new(),
            MARKER.to_string(),
            format!("postgres://anseo:{MARKER}@db.example:notaport/app"),
            format!("postgres://anseo:{MARKER}@[::1/app"),
            format!("postgres:anseo:{MARKER}@db.example/app"),
            format!("://anseo:{MARKER}@db.example/app"),
            format!("anseo:{MARKER}@db.example/app"),
        ] {
            assert_eq!(redact_database_url(&raw), UNPARSEABLE_DATABASE_URL, "{raw}");
        }
    }

    #[test]
    fn a_key_value_string_keeps_safe_keywords_and_masks_the_rest() {
        let shown = redact_database_url(&format!(
            "host=db.example port=5432 user=anseo password={MARKER} dbname=app sslkey=/k/{MARKER}"
        ));
        assert_eq!(
            shown,
            "host=db.example port=5432 user=anseo password=*** dbname=app sslkey=***"
        );
    }

    #[test]
    fn a_key_value_string_with_quotes_escapes_and_spaces_is_masked() {
        let shown = redact_database_url(&format!(
            "host = 'my host'  password = 'a b\\'{MARKER}'  application_name=it\\'s"
        ));
        assert_eq!(
            shown,
            "host='my host' password=*** application_name='it\\'s'"
        );
    }

    #[test]
    fn a_malformed_key_value_string_is_not_echoed() {
        for raw in [
            format!("host=db.example password='{MARKER}"),
            format!("host=db.example password={MARKER} bogus"),
            format!("={MARKER}"),
            format!("password={MARKER}\\"),
        ] {
            assert_eq!(redact_database_url(&raw), UNPARSEABLE_DATABASE_URL, "{raw}");
        }
    }

    #[test]
    fn display_and_debug_of_the_wrapper_show_only_the_redacted_form() {
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Options {
            database_url: Option<DatabaseUrl>,
        }
        let raw = format!("postgres://anseo:{MARKER}@db.example/app");
        let url = DatabaseUrl::from(raw.clone());
        assert_eq!(url.expose(), raw);
        assert_eq!(url.to_string(), "postgres://anseo:***@db.example/app");
        assert_eq!(
            format!("{url:?}"),
            "DatabaseUrl(postgres://anseo:***@db.example/app)"
        );
        let options = Options {
            database_url: Some(url),
        };
        assert_no_marker(&format!("{options:?} {options:#?}"));

        let broken = DatabaseUrl::new(format!("anseo:{MARKER}"));
        assert_no_marker(&format!("{broken} {broken:?}"));
    }

    #[test]
    fn scrub_masks_the_whole_url_and_the_bare_password() {
        let raw = format!("postgres://anseo:{MARKER}@db.example/app?sslkey=/k/key.pem");
        let text = format!("tool: bad string \"{raw}\"; password was {MARKER}; key /k/key.pem");
        assert_eq!(
            scrub_database_secrets(&text, &raw).unwrap(),
            "tool: bad string \"postgres://anseo:***@db.example/app?sslkey=***\"; \
             password was ***; key ***"
        );
    }

    #[test]
    fn scrub_masks_the_written_and_the_decoded_password() {
        let raw = "postgres://anseo:S3CRET%2DMARKER%zz@db.example/app";
        let text = "invalid percent-encoded token: \"S3CRET%2DMARKER%zz\" / S3CRET-MARKER%zz";
        assert_eq!(
            scrub_database_secrets(text, raw).unwrap(),
            "invalid percent-encoded token: \"***\" / ***"
        );
    }

    #[test]
    fn scrub_masks_key_value_secrets() {
        let raw = format!("host=db.example password='{MARKER} x' dbname=app");
        let text = format!("bad value \"{MARKER} x\" in '{MARKER} x' for host db.example");
        assert_eq!(
            scrub_database_secrets(&text, &raw).unwrap(),
            "bad value \"***\" in *** for host db.example"
        );
    }

    #[test]
    fn scrub_leaves_text_without_secrets_alone() {
        let raw = format!("postgres://anseo:{MARKER}@127.0.0.1:1/none");
        let text = "connection to server at \"127.0.0.1\", port 1 failed: Connection refused";
        assert_eq!(scrub_database_secrets(text, &raw).unwrap(), text);
        // No password at all: nothing to mask.
        assert_eq!(
            scrub_database_secrets(text, "postgres://anseo@127.0.0.1:1/none").unwrap(),
            text
        );
    }

    #[test]
    fn scrub_refuses_when_the_secrets_are_not_known() {
        // Not parseable: the password cannot be found, so nothing may be shown.
        let raw = format!("postgres://anseo:{MARKER}@[::1/app");
        assert_eq!(scrub_database_secrets("any text", &raw), None);
        assert_eq!(scrub_tool_output("any text", &raw), None);
        assert_eq!(
            redact_database_error(&format!("bad {MARKER}"), &raw),
            HIDDEN_ERROR_DETAIL
        );

        // Two `@`: this module knows the password, but another parser may cut
        // it at the first `@`, so the output of a tool is not shown.
        let raw = format!("postgres://anseo:a@{MARKER}@db.example/app");
        assert_eq!(
            scrub_database_secrets(&format!("bad a@{MARKER}"), &raw).unwrap(),
            "bad ***"
        );
        assert_eq!(scrub_tool_output("any text", &raw), None);
    }

    #[test]
    fn scrub_keeps_a_value_that_the_redacted_url_shows_anyway() {
        // User, password and database name are the same word, as in a local
        // development setup. The server's message must stay readable.
        let raw = "postgres://anseo:anseo@localhost:5432/anseo";
        let text = "password authentication failed for user \"anseo\"";
        assert_eq!(redact_database_error(&text, raw), text);
        assert_eq!(
            redact_database_error(&format!("cannot use {raw}"), raw),
            "cannot use postgres://anseo:***@localhost:5432/anseo"
        );
    }

    /// The lower layer, part 1: `sqlx` does quote pieces of the URL in its
    /// errors, so its error text cannot be shown as it is. Here an unencoded
    /// `?` in the password moves the rest of the URL into the query, and the
    /// driver quotes the value it cannot use. No connection is made.
    #[test]
    fn sqlx_quotes_a_piece_of_a_malformed_url_and_the_helper_hides_it() {
        use std::str::FromStr as _;

        let url = format!("postgres://anseo:12?sslmode={MARKER}@127.0.0.1/none");
        let e = sqlx::postgres::PgConnectOptions::from_str(&url).unwrap_err();
        assert!(
            e.to_string().contains(MARKER),
            "sqlx no longer quotes the value; this test can go: {e}"
        );
        assert_eq!(redact_database_error(&e, &url), HIDDEN_ERROR_DETAIL);
        assert_eq!(redact_database_url(&url), UNPARSEABLE_DATABASE_URL);
    }

    /// The lower layer, part 2: whatever `sqlx` answers for these URLs, the
    /// text the CLI shows has no password in it. `Storage::connect` passes the
    /// URL to `PgPoolOptions::connect`.
    ///
    /// The URLs in the first list are only parsed. Some of them have no usable
    /// host, and the driver would then try the default local server.
    #[tokio::test]
    async fn the_shown_text_of_an_sqlx_error_has_no_password() {
        use std::str::FromStr as _;

        let parsed_only = [
            format!("postgres://anseo:{MARKER}@127.0.0.1:notaport/none"),
            format!("postgres://anseo:{MARKER}@[::1/none"),
            format!("postgres://anseo:{MARKER}%zz@127.0.0.1/none"),
            format!("postgres://anseo:{MARKER}%FF@127.0.0.1/none"),
            format!("postgres://anseo:{MARKER}@/none"),
            format!("postgres://anseo:{MARKER}@127.0.0.1/none?sslmode=bogus"),
            format!("postgres://anseo:{MARKER}@127.0.0.1/none?port=abc"),
            format!("postgres://anseo:{MARKER}@127.0.0.1/none?statement-cache-capacity=x"),
            format!("postgres://anseo:{MARKER}/x@127.0.0.1/none"),
            format!("postgres://anseo:12/{MARKER}@127.0.0.1/none"),
            format!("postgres://anseo:12?sslmode={MARKER}@127.0.0.1/none"),
            format!("postgres://anseo:12?port={MARKER}@127.0.0.1/none"),
            format!("mysql://anseo:{MARKER}@127.0.0.1/none"),
            format!("anseo:{MARKER}@127.0.0.1/none"),
            format!("host=127.0.0.1 password={MARKER}"),
        ];
        for url in &parsed_only {
            if let Err(e) = sqlx::postgres::PgConnectOptions::from_str(url) {
                assert_no_marker(&redact_database_error(&e, url));
            }
        }

        // A real connection attempt that fails: nothing listens on this port,
        // which was open a moment ago and is closed now. The outcome is an
        // error either way (refused, or the short pool timeout).
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        for url in [
            format!("postgres://anseo:{MARKER}@127.0.0.1:{closed_port}/none"),
            format!("postgres://anseo@127.0.0.1:{closed_port}/none?password={MARKER}"),
        ] {
            let result = sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .acquire_timeout(std::time::Duration::from_millis(200))
                .connect(&url)
                .await;
            let e = result.expect_err("no server listens there");
            assert_no_marker(&redact_database_error(&e, &url));
            assert_no_marker(&format!("{e} {e:?}"));
        }
    }
}
