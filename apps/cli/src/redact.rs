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
//! - [`scrub_database_secrets`] and [`scrub_tool_output`] decide whether a
//!   text that came from somewhere else (the driver, or the error output of
//!   `pg_dump` / `psql`) can be shown.
//!
//! # What may be shown from a connection string
//!
//! A piece of the connection string is shown only when it sits in a known
//! place **and** has the plain form of that place. A plain text is 1 to 255
//! characters out of ASCII letters, digits, `.`, `_` and `-`. So a shown piece
//! never holds `;`, `=`, `&`, `,`, `@`, `:`, `/`, `%`, a quote, a backslash,
//! white space or a control character, except where the list below adds one.
//!
//! In a URL (`scheme://user:password@host:port/database?name=value&...`):
//!
//! - the scheme, only `postgres` or `postgresql`;
//! - the user name: plain, or absent;
//! - the host: plain; or an IPv6 address in brackets; or a socket directory,
//!   percent-encoded, that decodes to `/` followed by plain text and `/`; or
//!   absent;
//! - the port: a number;
//! - the database name: one plain path segment, or absent;
//! - a query parameter in [`SAFE_PARAMETERS`]: its value must be plain after
//!   percent-decoding; `/` is also allowed for the names that hold a path
//!   (`host`, `sslcert`, `sslrootcert` and their driver aliases), and `:` for
//!   `hostaddr`;
//! - a query parameter in [`SECRET_PARAMETERS`]: the name, with [`REDACTED`]
//!   as its value;
//! - any other query parameter, and a bare word: [`REDACTED`] for the whole
//!   pair. Its name is not shown, because a piece of a password that holds an
//!   unencoded `&` lands there.
//!
//! The password is always [`REDACTED`]. The fragment is dropped.
//!
//! In a key-value connection string (`host=... password=...`, the libpq form
//! that `anseo db backup` / `anseo db restore` hand to `pg_dump` / `psql`) the
//! same three cases apply per keyword, and a safe value must be plain as it is
//! (no percent-decoding there).
//!
//! # When the fixed text is used
//!
//! When any of these rules is broken, no part of the connection string is
//! shown: the result is [`UNPARSEABLE_DATABASE_URL`]. This is the case for
//!
//! - a string that is neither a URL nor a key-value string, or does not parse;
//! - another scheme than `postgres` / `postgresql`;
//! - a user name, host or database name that is not plain;
//! - a safe parameter without a value, or with a value that is not plain
//!   (`sslmode=require;password=...`, `Host=db;Password=...`);
//! - an `@` after the host: there an unencoded `/`, `?` or `#` in the password
//!   has moved the rest of the password into the path, query or fragment;
//! - in a key-value string, a keyword that is not a plain word, or a `;`
//!   outside quotes: `;` is the separator of the connection strings of other
//!   drivers (`Server=db;Password=...`), which this module does not read;
//! - a control character anywhere in the string.
//!
//! # Error texts
//!
//! An error text from the driver, the server or a database tool is shown
//! unchanged, or not at all. See [`scrub_database_secrets`].

use std::fmt;

use anseo_core::AnseoError;

/// What replaces a secret value.
pub const REDACTED: &str = "***";

/// What is shown in place of a connection string that cannot be parsed.
pub const UNPARSEABLE_DATABASE_URL: &str = "<unparseable database URL>";

/// What is shown in place of an error text when the connection string cannot
/// be parsed: its secrets are not known, so the text cannot be checked.
pub const HIDDEN_ERROR_DETAIL: &str = "the database URL could not be parsed, so the error \
     details are hidden (its password cannot be masked in them); check DATABASE_URL";

/// What is shown in place of an error text that holds a secret of the
/// connection string.
pub const HIDDEN_SECRET_DETAIL: &str = "the error details are hidden, because they contain the \
     database password or another secret value of the database URL";

/// Connection parameters whose value is shown when it is plain. The names are
/// the libpq keywords, which are also the URL query parameter names, plus the
/// names only sqlx knows (`statement-cache-capacity` and the `ssl-*` aliases).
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
    "ssl-ca",
    "ssl-cert",
    "ssl-mode",
    "ssl-root-cert",
    "sslcert",
    "sslmode",
    "sslnegotiation",
    "sslrootcert",
    "statement-cache-capacity",
    "target_session_attrs",
    "user",
];

/// Connection parameters that are known to hold a secret, or to point at one.
/// Their name is shown, their value never.
pub const SECRET_PARAMETERS: &[&str] = &[
    "options",
    "passfile",
    "password",
    "service",
    "ssl-key",
    "sslkey",
    "sslpassword",
];

/// The safe parameters whose value is a path, so it may hold `/`.
const PATH_PARAMETERS: &[&str] = &[
    "host",
    "ssl-ca",
    "ssl-cert",
    "ssl-root-cert",
    "sslcert",
    "sslrootcert",
];

/// The longest text that is shown as one piece.
const MAX_SHOWN_LENGTH: usize = 255;

/// Turn a database connection string into a text that is safe to show.
///
/// See the module documentation for the exact rules.
pub fn redact_database_url(raw: &str) -> String {
    match Analysis::of(raw) {
        Some(analysis) => analysis.redacted,
        None => UNPARSEABLE_DATABASE_URL.to_string(),
    }
}

/// What [`scrub_database_secrets`] found out about a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scrubbed {
    /// The text holds no secret of the connection string. This is the text to
    /// show: the same text, with the whole connection string replaced by its
    /// redacted form wherever it was quoted.
    Clean(String),
    /// The text holds a secret of the connection string. No part of the text
    /// may be shown.
    HoldsSecret,
    /// The connection string cannot be parsed. Its secrets are not known, so
    /// no part of the text may be shown.
    NotParsed,
}

/// Check `text` for the secrets of the connection string `raw_url`.
///
/// The secrets are the password, the value of every parameter that is not
/// shown, the name of every parameter whose name is not shown, and the
/// fragment; each as written, percent-decoded, and as Rust or C code would
/// quote it. First the whole connection string is replaced by its redacted
/// form wherever `text` quotes it. If a secret is still there, the answer is
/// [`Scrubbed::HoldsSecret`].
///
/// A secret is never cut out of the text. A text with a gap shows where the
/// secret was, and that is enough to read a short or common password: with the
/// password `password`, `*** authentication failed` says it all.
///
/// A secret that is equal to a part the redacted form shows anyway (user,
/// host, port, database name, a safe parameter value) does not count: with
/// `postgres://anseo:anseo@localhost/anseo` the server's `database "anseo"
/// does not exist` is shown, and it is the same text for every password.
pub fn scrub_database_secrets(text: &str, raw_url: &str) -> Scrubbed {
    let Some(analysis) = Analysis::of(raw_url) else {
        return Scrubbed::NotParsed;
    };
    let shown = text.replace(raw_url.trim(), &analysis.redacted);
    let holds_secret = analysis
        .secrets
        .iter()
        .filter(|secret| !secret.is_empty() && !analysis.shown_values.contains(secret))
        .any(|secret| shown.contains(secret.as_str()));
    if holds_secret {
        Scrubbed::HoldsSecret
    } else {
        Scrubbed::Clean(shown)
    }
}

/// [`scrub_database_secrets`] for the output of another program that parsed
/// the connection string itself (`pg_dump`, `psql`).
///
/// Also answers [`Scrubbed::NotParsed`] for a URL with more than one `@`. This
/// module ends the user and password part at the last `@`; libpq may cut at
/// another one and quote a piece of the password that is not the whole
/// password.
pub fn scrub_tool_output(text: &str, raw_url: &str) -> Scrubbed {
    if raw_url.contains("://") && raw_url.matches('@').count() > 1 {
        return Scrubbed::NotParsed;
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
/// exist`. So the error text of a connection attempt is never shown unchecked:
///
/// - when `raw_url` cannot be parsed, the result is [`HIDDEN_ERROR_DETAIL`];
/// - when the text holds a secret of `raw_url`, the result is
///   [`HIDDEN_SECRET_DETAIL`];
/// - otherwise the result is the error text.
pub fn redact_database_error(error: &dyn fmt::Display, raw_url: &str) -> String {
    match scrub_database_secrets(&error.to_string(), raw_url) {
        Scrubbed::Clean(text) => text,
        Scrubbed::HoldsSecret => HIDDEN_SECRET_DETAIL.to_string(),
        Scrubbed::NotParsed => HIDDEN_ERROR_DETAIL.to_string(),
    }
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
    /// Every text that is not shown, in every form it can be quoted in.
    secrets: Vec<String>,
    /// The values the redacted form shows: user, host, port, database name and
    /// the values of safe parameters.
    shown_values: Vec<String>,
}

impl Analysis {
    fn of(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        // A URL parser drops tabs and line ends without a word, so what it
        // reads is not what another reader of the same string sees.
        if raw.chars().any(char::is_control) {
            return None;
        }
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
        if !matches!(url.scheme(), "postgres" | "postgresql") || !url.has_authority() {
            return None;
        }
        // An `@` after the host means the password held an unencoded `/`, `?`
        // or `#`, and its tail now sits in the path, query or fragment.
        let after_host = [Some(url.path()), url.query(), url.fragment()];
        if after_host.into_iter().flatten().any(|s| s.contains('@')) {
            return None;
        }

        let user = url.username();
        let host = url.host_str().unwrap_or("");
        let database = url.path().strip_prefix('/').unwrap_or(url.path());
        let shown_parts_are_plain = (user.is_empty() || is_plain(user, &[]))
            && is_shown_host(host)
            && (database.is_empty() || is_plain(database, &[]));
        if !shown_parts_are_plain {
            return None;
        }

        let mut secrets = Vec::new();
        let mut shown_values = Vec::new();
        for value in [user, host, database] {
            push_url_text(&mut shown_values, value);
        }
        if let Some(port) = url.port() {
            shown_values.push(port.to_string());
        }

        let mut redacted = format!("{}://", url.scheme());
        redacted.push_str(user);
        if let Some(password) = url.password() {
            push_url_text(&mut secrets, password);
            redacted.push(':');
            redacted.push_str(REDACTED);
        }
        if !user.is_empty() || url.password().is_some() {
            redacted.push('@');
        }
        redacted.push_str(host);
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
                if is_listed(SAFE_PARAMETERS, name) {
                    // A safe name without a plain value: refuse everything.
                    let value = value?;
                    if !is_plain(&percent_decode(value), extra_characters(name)) {
                        return None;
                    }
                    push_url_text(&mut shown_values, value);
                    shown.push(pair.to_string());
                    continue;
                }
                match value {
                    // A known secret keyword: the name tells the operator
                    // which parameter it is, the value is masked.
                    Some(value) if is_listed(SECRET_PARAMETERS, name) => {
                        push_url_text(&mut secrets, value);
                        shown.push(format!("{name}={REDACTED}"));
                    }
                    // A name this module does not know, or a bare word: it
                    // can be a piece of a password, so none of it is shown.
                    _ => {
                        push_url_text(&mut secrets, pair);
                        push_url_text(&mut secrets, name);
                        if let Some(value) = value {
                            push_url_text(&mut secrets, value);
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

        // The fragment is dropped from the shown form, so it is a secret.
        if let Some(fragment) = url.fragment() {
            push_url_text(&mut secrets, fragment);
        }
        if let Some((_, written)) = raw.split_once('#') {
            push_url_text(&mut secrets, written);
        }
        // The raw text of the password, as the user wrote it. The parser may
        // have re-encoded it (for example `@` to `%40`), and a tool that quotes
        // the connection string quotes what the user wrote.
        if let Some(written) = written_password(raw) {
            push_url_text(&mut secrets, written);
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
            // A keyword is a plain word. Anything else in its place means the
            // string is not of this form (`user:pass=word@host/db` is a URL
            // without its scheme), so its parts are not what they seem.
            if !is_plain(&name, &[]) {
                return None;
            }
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }

            let value_start = i;
            let mut value = String::new();
            let quoted = i < chars.len() && chars[i] == '\'';
            if quoted {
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
                    // `;` separates the pairs in the connection strings of
                    // other drivers (`Server=db;Password=...`). This module
                    // does not read those, so it cannot tell which part of
                    // such a string is the password.
                    if chars[i] == ';' {
                        return None;
                    }
                    if chars[i] == '\\' {
                        value.push(*chars.get(i + 1)?);
                        i += 2;
                    } else {
                        value.push(chars[i]);
                        i += 1;
                    }
                }
            }
            let written_value: String = chars[value_start..i].iter().collect();
            // What is between the quotes, with the escapes as written.
            let written_inside = match quoted {
                true => &written_value[1..written_value.len() - 1],
                false => written_value.as_str(),
            };

            if is_listed(SAFE_PARAMETERS, &name) {
                // A safe keyword with a value that is not plain: refuse
                // everything. `Host=db;Password=...` ends here, because `;`
                // is no separator in this form and the "host" runs on.
                if !is_plain(&value, extra_characters(&name)) {
                    return None;
                }
                shown.push(format!("{name}={value}"));
                shown_values.push(value);
                continue;
            }
            // The value as libpq reads it, and as written. A reader that does
            // not know the quotes and escapes of this form sees the written
            // text, cut at each space.
            push_url_text(&mut secrets, &value);
            push_text(&mut secrets, &written_value);
            push_text(&mut secrets, written_inside);
            for piece in written_inside.split_whitespace() {
                push_text(&mut secrets, piece);
            }
            if is_listed(SECRET_PARAMETERS, &name) {
                shown.push(format!("{name}={REDACTED}"));
            } else {
                // A keyword this module does not know: it can be a piece of a
                // password with a space in it, so the name is not shown.
                let written_pair: String = chars[name_start..i].iter().collect();
                push_text(&mut secrets, &written_pair);
                push_text(&mut secrets, &name);
                shown.push(REDACTED.to_string());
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

/// Whether `name` is in `list`, without regard to ASCII case.
fn is_listed(list: &[&str], name: &str) -> bool {
    list.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// The characters a value of the safe parameter `name` may hold on top of the
/// plain ones.
fn extra_characters(name: &str) -> &'static [char] {
    if is_listed(PATH_PARAMETERS, name) {
        &['/']
    } else if name.eq_ignore_ascii_case("hostaddr") {
        &[':']
    } else {
        &[]
    }
}

/// The form a piece of a connection string must have to be shown: 1 to
/// [`MAX_SHOWN_LENGTH`] characters out of ASCII letters, digits, `.`, `_`, `-`
/// and `extra`.
fn is_plain(text: &str, extra: &[char]) -> bool {
    !text.is_empty()
        && text.len() <= MAX_SHOWN_LENGTH
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || extra.contains(&c)
        })
}

/// The forms of the host part of a URL that are shown: none, a plain name or
/// IPv4 address, an IPv6 address in brackets, or a percent-encoded socket
/// directory.
fn is_shown_host(host: &str) -> bool {
    if host.is_empty() || is_plain(host, &[]) {
        return true;
    }
    if let Some(address) = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return address.len() <= MAX_SHOWN_LENGTH
            && address
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
    }
    let decoded = percent_decode(host);
    decoded.starts_with('/') && is_plain(&decoded, &['/'])
}

/// Record a text, as it is and as Rust's `{:?}` quotes it (the driver quotes
/// values that way; C code quotes `"` and `\` the same way).
fn push_text(texts: &mut Vec<String>, text: &str) {
    let quoted = format!("{text:?}");
    texts.push(text.to_string());
    texts.push(quoted[1..quoted.len() - 1].to_string());
}

/// Record a text out of a URL: as written, percent-decoded, and decoded as a
/// form value (where `+` is a space), each as [`push_text`] records it.
fn push_url_text(texts: &mut Vec<String>, written: &str) {
    push_text(texts, written);
    push_text(texts, &percent_decode(written));
    push_text(texts, &percent_decode(&written.replace('+', " ")));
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
/// in text and to check its form.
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
        // A name that is not a known keyword, a bare word and a name that is
        // not an identifier are all masked as a whole.
        assert_eq!(shown, "postgres://anseo@db.example/app?***&***&***");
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
        // Quotes, escapes and spaces in a secret value are read and masked. A
        // quoted safe value is shown when what is inside the quotes is plain.
        let shown = redact_database_url(&format!(
            "host = 'db.example'  password = 'a b\\'{MARKER}'  application_name=anseo"
        ));
        assert_eq!(shown, "host=db.example password=*** application_name=anseo");

        // A safe value with a space or a quote in it is not plain, so nothing
        // of the string is shown.
        for raw in [
            format!("host = 'my host'  password = 'a b\\'{MARKER}'  application_name=anseo"),
            format!("host = db.example  password = '{MARKER}'  application_name=it\\'s"),
        ] {
            assert_eq!(redact_database_url(&raw), UNPARSEABLE_DATABASE_URL, "{raw}");
        }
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
    fn scrub_replaces_the_whole_url_and_refuses_the_bare_password() {
        let raw = format!("postgres://anseo:{MARKER}@db.example/app?sslkey=/k/key.pem");
        // The whole connection string is replaced by its redacted form.
        assert_eq!(
            scrub_database_secrets(&format!("tool: bad string \"{raw}\"; try again"), &raw),
            Scrubbed::Clean(
                "tool: bad string \"postgres://anseo:***@db.example/app?sslkey=***\"; try again"
                    .to_string()
            )
        );
        // The bare password, or the value of a secret parameter, is not cut
        // out: the text is refused.
        for text in [
            format!("tool: bad string \"{raw}\"; password was {MARKER}"),
            format!("password was {MARKER}"),
            "cannot read key /k/key.pem".to_string(),
        ] {
            assert_eq!(
                scrub_database_secrets(&text, &raw),
                Scrubbed::HoldsSecret,
                "{text}"
            );
            assert_eq!(redact_database_error(&text, &raw), HIDDEN_SECRET_DETAIL);
        }
    }

    #[test]
    fn scrub_refuses_the_written_and_the_decoded_password() {
        let raw = "postgres://anseo:S3CRET%2DMARKER%zz@db.example/app";
        for text in [
            "invalid percent-encoded token: \"S3CRET%2DMARKER%zz\"",
            "invalid token: S3CRET-MARKER%zz",
        ] {
            assert_eq!(
                scrub_database_secrets(text, raw),
                Scrubbed::HoldsSecret,
                "{text}"
            );
        }
        // As Rust's `{:?}` quotes it, which is how the driver quotes a value.
        let raw = "postgres://anseo@db.example/app?password=S3CRET%22MARKER%5Cx";
        assert_eq!(
            scrub_database_secrets("unknown value \"S3CRET\\\"MARKER\\\\x\"", raw),
            Scrubbed::HoldsSecret
        );
    }

    #[test]
    fn scrub_refuses_key_value_secrets() {
        let raw = format!("host=db.example password='{MARKER} x' dbname=app");
        for text in [
            format!("bad value \"{MARKER} x\""),
            format!("bad value '{MARKER} x' for host db.example"),
        ] {
            assert_eq!(
                scrub_database_secrets(&text, &raw),
                Scrubbed::HoldsSecret,
                "{text}"
            );
        }
        // Each word of a secret value counts, so the `x` does too.
        assert_eq!(
            scrub_database_secrets("no route to host db.example", &raw),
            Scrubbed::HoldsSecret
        );
        let text = "could not connect to the server";
        assert_eq!(
            scrub_database_secrets(text, &raw),
            Scrubbed::Clean(text.to_string())
        );
    }

    #[test]
    fn scrub_leaves_text_without_secrets_alone() {
        let raw = format!("postgres://anseo:{MARKER}@127.0.0.1:1/none");
        let text = "connection to server at \"127.0.0.1\", port 1 failed: Connection refused";
        assert_eq!(
            scrub_database_secrets(text, &raw),
            Scrubbed::Clean(text.to_string())
        );
        // No password at all: nothing to hide.
        assert_eq!(
            scrub_database_secrets(text, "postgres://anseo@127.0.0.1:1/none"),
            Scrubbed::Clean(text.to_string())
        );
    }

    #[test]
    fn scrub_refuses_when_the_secrets_are_not_known() {
        // Not parseable: the password cannot be found, so nothing may be shown.
        let raw = format!("postgres://anseo:{MARKER}@[::1/app");
        assert_eq!(
            scrub_database_secrets("any text", &raw),
            Scrubbed::NotParsed
        );
        assert_eq!(scrub_tool_output("any text", &raw), Scrubbed::NotParsed);
        assert_eq!(
            redact_database_error(&format!("bad {MARKER}"), &raw),
            HIDDEN_ERROR_DETAIL
        );

        // Two `@`: this module knows the password, but another parser may cut
        // it at the first `@`, so the output of a tool is not shown.
        let raw = format!("postgres://anseo:a@{MARKER}@db.example/app");
        assert_eq!(
            scrub_database_secrets(&format!("bad a@{MARKER}"), &raw),
            Scrubbed::HoldsSecret
        );
        assert_eq!(scrub_tool_output("any text", &raw), Scrubbed::NotParsed);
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

    // ── D1: every shown part has a strict form ───────────────────────────────

    /// The value of a safe parameter is shown only when it is a plain value.
    /// With a wrong separator the password sits inside what reads as that
    /// value, so the whole string is refused.
    #[test]
    fn a_safe_parameter_value_that_is_not_plain_is_not_echoed() {
        for raw in [
            // The `Host=...;Password=...` form of other drivers.
            format!("Host=db;Username=u;Password={MARKER};Database=app"),
            format!("host=db;password={MARKER}"),
            format!("host=db,password={MARKER} dbname=app"),
            format!("host='db password={MARKER}' dbname=app"),
            format!("host=db\\ password={MARKER}"),
            format!("user=u&password={MARKER}"),
            format!("application_name='a {MARKER}' host=db"),
            // A URL query with a wrong separator, raw and percent-encoded.
            format!("postgres://u@db.example/app?sslmode=require;password={MARKER}"),
            format!("postgres://u@db.example/app?sslmode=require password={MARKER}"),
            format!("postgres://u@db.example/app?sslmode=require,password={MARKER}"),
            format!("postgres://u@db.example/app?sslmode=require%3Bpassword%3D{MARKER}"),
            format!("postgres://u@db.example/app?sslmode=require%26password%3D{MARKER}"),
            format!("postgres://u@db.example/app?application_name=a%20{MARKER}"),
            format!("postgres://u@db.example/app?application_name=a+{MARKER}"),
            format!("postgres://u@db.example/app?application_name='{MARKER}'"),
            format!("postgres://u@db.example/app?application_name=\"{MARKER}\""),
            format!("postgres://u@db.example/app?sslcert=x://{MARKER}"),
            format!("postgres://u@db.example/app?port=5432%09{MARKER}"),
            format!("postgres://u@db.example/app?sslmode=%2525{MARKER}"),
            // A safe name without a value, or with an empty one.
            format!("postgres://u:{MARKER}@db.example/app?sslmode"),
            format!("postgres://u:{MARKER}@db.example/app?sslmode="),
        ] {
            assert_eq!(redact_database_url(&raw), UNPARSEABLE_DATABASE_URL, "{raw}");
            let error = format!("unknown value \"require;password={MARKER}\" for `ssl_mode`");
            assert_eq!(
                redact_database_error(&error, &raw),
                HIDDEN_ERROR_DETAIL,
                "{raw}"
            );
        }
    }

    /// Scheme, user, host and database name are shown only in a plain form.
    #[test]
    fn a_url_part_that_is_not_plain_is_not_echoed() {
        for raw in [
            format!("postgres://us;er={MARKER}@db.example/app"),
            format!("postgres://u%20{MARKER}@db.example/app"),
            format!("postgres://u@db;password={MARKER}/app"),
            format!("postgres://Host=db;Password={MARKER};Database=app"),
            format!("postgres://u@db.example/app;password={MARKER}"),
            format!("postgres://u@db.example/app/{MARKER}"),
            format!("postgres://u@db.example/a%20{MARKER}"),
            format!("postgres://u@%2Ftmp%2F{MARKER}%3Bx/app"),
            format!("postgres://u@%2Ftmp%2F{MARKER}%20x/app"),
            format!("postgres://u@db%2F{MARKER}/app"),
            format!("mysql://u:{MARKER}@db.example/app"),
            format!("jdbc:postgresql://db.example/app?password={MARKER}"),
            format!("{MARKER}://u@db.example/app"),
        ] {
            assert_eq!(redact_database_url(&raw), UNPARSEABLE_DATABASE_URL, "{raw}");
        }
    }

    /// The plain forms that are shown.
    #[test]
    fn plain_parts_and_plain_values_are_shown() {
        for raw in [
            "postgres://anseo_ro-1.x@db-1.example.com:5432/app_db-1.x",
            "postgres://anseo@127.0.0.1/app",
            "postgres://anseo@[2001:db8::1]:5432/app",
            "postgres://anseo@%2Fvar%2Frun%2Fpostgresql/app",
            "postgres:///app?host=/var/run/postgresql&port=5433&user=anseo",
            "postgres://db.example?dbname=app&sslmode=verify-full\
             &sslrootcert=/etc/ssl/ca.pem&sslcert=%2Fetc%2Fssl%2Fme.pem",
            "postgres://db.example/app?hostaddr=::1&connect_timeout=10\
             &application_name=anseo-cli_1.0&statement-cache-capacity=0",
            "host=/var/run/postgresql port=5433 user=anseo dbname=app sslmode=require",
        ] {
            assert_eq!(redact_database_url(raw), raw);
        }
        // A quoted plain value is shown without its quotes.
        assert_eq!(
            redact_database_url(&format!("host = 'db.example' password = '{MARKER}'")),
            "host=db.example password=***"
        );
    }

    /// Many malformed strings with the password in every usual place, and many
    /// passwords that hold a character a parser stops at. Nothing shown, and
    /// no error text made from them, has the marker in it.
    #[test]
    fn no_malformed_string_shows_the_marker() {
        let passwords: Vec<String> = [
            "{M}",
            "a;{M}",
            "a={M}",
            "a&{M}",
            "a,{M}",
            "a {M}",
            "a\t{M}",
            "a\n{M}",
            "a'{M}",
            "a\"{M}",
            "a\\{M}",
            "a@{M}",
            "a:{M}",
            "a/{M}",
            "a?{M}",
            "a#{M}",
            "a%{M}",
            "a://{M}",
            "a%3B{M}",
            "a%3D{M}",
            "a%26{M}",
            "a%20{M}",
            "a%2F{M}",
            "12/{M}",
            "12?{M}",
            "12#{M}",
            "12?sslmode={M}",
            "12?x={M}",
            "12/x?y={M}",
            "a;x={M}",
            "a&x={M}",
            "a x={M}",
            "a;Password={M}",
            "{M};b=c",
            "{M}&b=c",
            "{M} b=c",
            "{M},b=c",
            "{M}@b",
            "{M}/b",
            "{M}?b",
            "{M}#b",
            "{M}%zz",
            "{M}'",
            "'{M}",
            "{M}\\",
            "\u{e9}{M}\u{1f511}",
        ]
        .iter()
        .map(|password| password.replace("{M}", MARKER))
        .collect();
        let templates = [
            "postgres://anseo:{pw}@127.0.0.1:5432/app",
            "postgresql://anseo:{pw}@db.example/app?sslmode=require",
            "postgres://anseo:{pw}@[::1]:5432/app",
            "postgres://anseo:{pw}@%2Ftmp%2Frun/app",
            "postgres://anseo:{pw}@db.example:5432/app?sslmode=require&application_name=x#frag",
            "postgres://anseo@db.example/app?sslmode=require&password={pw}",
            "postgres://anseo@db.example/app?password={pw}&sslmode=require",
            "postgres://anseo@db.example/app?sslmode=require&sslpassword={pw}",
            "postgres://anseo@db.example/app?sslmode=require;password={pw}",
            "postgres://anseo@db.example/app?sslmode=require password={pw}",
            "postgres://anseo@db.example/app?sslmode=require,password={pw}",
            "postgres://anseo@db.example/app?sslmode=require;password={pw}&port=5432",
            "postgres://anseo@db.example/app#{pw}",
            "host=db.example port=5432 user=anseo password={pw} dbname=app",
            "host=db.example user=anseo password={pw}",
            "host=db.example password='{pw}' dbname=app",
            "host=db.example,password={pw} dbname=app",
            "Host=db.example;Username=anseo;Password={pw};Database=app",
            "Host=db.example;Port=5432;Username=anseo;Password={pw}",
            "Server=db.example;Port=5432;User Id=anseo;Password={pw};Database=app",
            "Data Source=db.example;User ID=anseo;Pwd={pw}",
            "jdbc:postgresql://db.example:5432/app?user=anseo&password={pw}",
            "anseo:{pw}@db.example/app",
            "//anseo:{pw}@db.example/app",
            "postgres:/anseo:{pw}@db.example/app",
            "postgres//anseo:{pw}@db.example/app",
            "password={pw}",
            "{pw}",
        ];

        let mut failures = Vec::new();
        let mut checked = 0;
        for template in templates {
            for password in &passwords {
                let raw = template.replace("{pw}", password);
                let mut shown = vec![
                    redact_database_url(&raw),
                    format!("{:?}", DatabaseUrl::new(raw.clone())),
                ];
                // Error texts as a driver, a server or a tool would write them.
                for error in [
                    raw.clone(),
                    format!("invalid connection string: \"{raw}\""),
                    format!("unknown value {password:?} for `ssl_mode`"),
                    format!("database \"{password}@db.example/app\" does not exist"),
                    format!("bad value: {}", percent_decode(password)),
                    "pool timed out while waiting for an open connection".to_string(),
                ] {
                    shown.push(redact_database_error(&error, &raw));
                }
                for text in shown {
                    checked += 1;
                    if text.contains(MARKER) || text.contains("S3CRET") {
                        failures.push(format!("{raw:?} is shown as {text:?}"));
                    }
                }
            }
        }
        assert!(checked > 9_000, "only {checked} texts were checked");
        assert!(
            failures.is_empty(),
            "{} of {checked} texts show the marker:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    // ── D3: a parameter name that is not a known keyword ─────────────────────

    #[test]
    fn a_parameter_name_that_is_not_a_known_keyword_is_not_shown() {
        // An unencoded `&` or space in the password: its tail reads as a name.
        assert_eq!(
            redact_database_url(&format!(
                "postgres://u@db.example/app?password=abc&{MARKER}=ghi"
            )),
            "postgres://u@db.example/app?password=***&***"
        );
        assert_eq!(
            redact_database_url(&format!("host=db.example password=abc {MARKER}=ghi")),
            "host=db.example password=*** ***"
        );
        // The name is a secret in an error text too.
        assert_eq!(
            redact_database_error(
                &format!("unknown parameter {MARKER}"),
                &format!("postgres://u@db.example/app?password=abc&{MARKER}=ghi")
            ),
            HIDDEN_SECRET_DETAIL
        );
        // The known secret keywords keep their name.
        assert_eq!(
            redact_database_url(&format!(
                "postgres://u@db.example/app?password={MARKER}&sslpassword={MARKER}\
                 &sslkey={MARKER}&ssl-key={MARKER}&passfile={MARKER}&service={MARKER}\
                 &options={MARKER}&PassWord={MARKER}"
            )),
            "postgres://u@db.example/app?password=***&sslpassword=***&sslkey=***&ssl-key=***\
             &passfile=***&service=***&options=***&PassWord=***"
        );
    }

    // ── CF1: a short or common password ──────────────────────────────────────

    #[test]
    fn an_error_that_holds_the_password_is_replaced_by_a_fixed_text() {
        let text = "error returned from database: password authentication failed \
                    for user \"postgres\"";
        for password in ["password", "a", "on", "post", "%70assword", "f"] {
            let raw = format!("postgres://postgres:{password}@127.0.0.1:5432/app");
            assert_eq!(
                redact_database_error(&text, &raw),
                HIDDEN_SECRET_DETAIL,
                "{raw}"
            );
        }
        // A secret parameter value counts in the same way.
        assert_eq!(
            redact_database_error(
                &text,
                "postgres://postgres@127.0.0.1/app?sslpassword=failed"
            ),
            HIDDEN_SECRET_DETAIL
        );
    }

    #[test]
    fn an_error_without_the_password_is_shown_as_it_is() {
        let raw = "postgres://postgres:password@127.0.0.1:5432/app";
        for text in [
            "pool timed out while waiting for an open connection",
            "error communicating with database: Connection refused (os error 61)",
            "error returned from database: database \"app\" does not exist",
        ] {
            assert_eq!(redact_database_error(&text, raw), text);
        }
    }

    #[test]
    fn an_error_is_kept_when_the_password_equals_a_shown_value() {
        // Equal to the user name.
        let text = "error returned from database: password authentication failed \
                    for user \"anseo\"";
        assert_eq!(
            redact_database_error(&text, "postgres://anseo:anseo@127.0.0.1:5432/app"),
            text
        );
        // Equal to the database name.
        let text = "error returned from database: database \"app\" does not exist";
        assert_eq!(
            redact_database_error(&text, "postgres://anseo:app@127.0.0.1:5432/app"),
            text
        );
        // The whole connection string in a text is replaced by the shown form.
        let raw = "postgres://anseo:anseo@127.0.0.1:5432/anseo";
        assert_eq!(
            redact_database_error(&format!("cannot use \"{raw}\""), raw),
            "cannot use \"postgres://anseo:***@127.0.0.1:5432/anseo\""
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
