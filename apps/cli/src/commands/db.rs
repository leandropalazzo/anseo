//! `anseo db backup` / `anseo db restore` — FR-21 / architecture I-7.
//!
//! Thin wrappers around `pg_dump` / `psql`. The CLI does not embed Postgres
//! itself; it expects the binaries to be on `$PATH`. `DATABASE_URL` is read
//! from the environment or from `--database-url`.
//!
//! The connection string carries the database password. `pg_dump` and `psql`
//! quote it in their error output when they cannot use it, so that output is
//! not passed through as it is: it goes through [`forward_tool_errors`], which
//! shows no line that holds the password.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anseo_core::AnseoError;
use clap::{Args, Subcommand};

use crate::redact::{scrub_tool_output, shown_argument, DatabaseUrl, Scrubbed};

#[derive(Debug, Subcommand)]
pub enum DbSub {
    /// Produce a portable `pg_dump` archive of the local Postgres instance.
    Backup(BackupArgs),
    /// Restore a backup written by `anseo db backup`.
    Restore(RestoreArgs),
}

#[derive(Debug, Args)]
pub struct BackupArgs {
    /// Output path. Defaults to `anseo-backup-<ISO date>.sql.gz` in the
    /// current working directory.
    #[arg(long, value_name = "PATH")]
    pub output: Option<PathBuf>,

    /// Override `DATABASE_URL`.
    #[arg(long, value_name = "URL")]
    pub database_url: Option<DatabaseUrl>,
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// Backup file produced by `anseo db backup`.
    pub input: PathBuf,

    /// Override `DATABASE_URL`.
    #[arg(long, value_name = "URL")]
    pub database_url: Option<DatabaseUrl>,
}

pub fn run_backup(args: BackupArgs) -> Result<(), AnseoError> {
    let database_url = resolve_database_url(args.database_url.clone())?;
    let output = args.output.clone().unwrap_or_else(default_output_path);

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| {
                AnseoError::Internal(anyhow::anyhow!(
                    "failed to create output dir `{}`: {e}",
                    shown_path(parent)
                ))
            })?;
        }
    }

    // pg_dump | gzip > output  (shell pipeline kept inside Rust so we can
    // detect both halves' exit status).
    let mut pg_dump = std::process::Command::new("pg_dump")
        .arg("--format=plain")
        .arg("--no-owner")
        .arg("--no-acl")
        .arg(database_url.expose())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| AnseoError::Data(format!("pg_dump not on PATH or failed to start: {e}")))?;

    let pg_errors = spawn_error_forwarder("pg_dump", pg_dump.stderr.take(), &database_url);
    let pg_stdout = pg_dump.stdout.take().expect("piped stdout");
    let mut gzip = std::process::Command::new("gzip")
        .arg("-c")
        .stdin(std::process::Stdio::from(pg_stdout))
        .stdout(std::process::Stdio::from(
            std::fs::File::create(&output).map_err(|e| {
                AnseoError::Internal(anyhow::anyhow!(
                    "failed to create `{}`: {e}",
                    shown_path(&output)
                ))
            })?,
        ))
        .spawn()
        .map_err(|e| AnseoError::Data(format!("gzip not on PATH or failed to start: {e}")))?;

    let status = gzip
        .wait()
        .map_err(|e| AnseoError::Internal(anyhow::anyhow!("waiting on gzip failed: {e}")))?;
    // gzip ends when pg_dump closes its output. Show all of pg_dump's error
    // output before the result line.
    let _ = pg_errors.join();
    if !status.success() {
        return Err(AnseoError::Data(format!(
            "backup failed (gzip exit {})",
            status.code().unwrap_or(-1)
        )));
    }
    eprintln!("Wrote {}", shown_path(&output));
    Ok(())
}

pub fn run_restore(args: RestoreArgs) -> Result<(), AnseoError> {
    let database_url = resolve_database_url(args.database_url.clone())?;
    let input = std::fs::File::open(&args.input).map_err(|e| {
        AnseoError::Data(format!(
            "failed to open backup `{}`: {e}",
            shown_path(&args.input)
        ))
    })?;
    let gunzip = std::process::Command::new("gunzip")
        .arg("-c")
        .stdin(std::process::Stdio::from(input))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| AnseoError::Data(format!("gunzip not on PATH or failed: {e}")))?;
    let psql_stdin = gunzip.stdout.expect("piped");
    let mut psql = std::process::Command::new("psql")
        .arg(database_url.expose())
        .stdin(std::process::Stdio::from(psql_stdin))
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| AnseoError::Data(format!("psql not on PATH or failed: {e}")))?;
    let psql_errors = spawn_error_forwarder("psql", psql.stderr.take(), &database_url);
    let status = psql
        .wait()
        .map_err(|e| AnseoError::Internal(anyhow::anyhow!("waiting on psql failed: {e}")))?;
    let _ = psql_errors.join();
    if !status.success() {
        return Err(AnseoError::Data(format!(
            "restore failed (psql exit {})",
            status.code().unwrap_or(-1)
        )));
    }
    eprintln!("Restored from {}", shown_path(&args.input));
    Ok(())
}

fn resolve_database_url(arg: Option<DatabaseUrl>) -> Result<DatabaseUrl, AnseoError> {
    if let Some(u) = arg {
        return Ok(u);
    }
    std::env::var("DATABASE_URL")
        .map(DatabaseUrl::from)
        .map_err(|_| {
            AnseoError::Config(
                "DATABASE_URL not set; pass --database-url or export DATABASE_URL".into(),
            )
        })
}

/// A path the user gave, for a message. `pg_dump` and `psql` take the
/// connection string as a plain argument, so `anseo db restore
/// "$DATABASE_URL"` is an easy mistake: then the "path" is a connection string
/// and is shown in its redacted form.
fn shown_path(path: &Path) -> String {
    shown_argument(&path.display().to_string())
}

fn default_output_path() -> PathBuf {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    PathBuf::from(format!("anseo-backup-{stamp}.sql.gz"))
}

/// Forward the error output of a database tool to our stderr on a thread, so
/// the tool never blocks on a full pipe. See [`forward_tool_errors`].
fn spawn_error_forwarder(
    tool: &'static str,
    stderr: Option<std::process::ChildStderr>,
    database_url: &DatabaseUrl,
) -> std::thread::JoinHandle<()> {
    let database_url = database_url.clone();
    std::thread::spawn(move || {
        if let Some(stderr) = stderr {
            forward_tool_errors(
                tool,
                std::io::BufReader::new(stderr),
                &mut std::io::stderr(),
                &database_url,
            );
        }
    })
}

/// Copy the error output of `tool` line by line to `out`, without the
/// password and the other secrets of `database_url`.
///
/// A line that quotes the whole connection string gets its redacted form. A
/// line that holds a secret in any other way is replaced as a whole by one
/// fixed line; the secret is not cut out of it, because a line with a gap
/// shows where a short or common password was.
///
/// When the connection string cannot be parsed, its secrets are not known and
/// no line can be made safe. Then one fixed line is written in place of all of
/// the tool's output.
fn forward_tool_errors(
    tool: &str,
    mut from: impl BufRead,
    out: &mut impl Write,
    database_url: &DatabaseUrl,
) {
    let mut hidden = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        match scrub_tool_output(&text, database_url.expose()) {
            Scrubbed::Clean(safe) => {
                let _ = out.write_all(safe.as_bytes());
            }
            Scrubbed::HoldsSecret => {
                let _ = writeln!(
                    out,
                    "{tool}: error output line hidden: it contains the database password \
                     or another secret value of the connection string"
                );
            }
            Scrubbed::NotParsed if !hidden => {
                hidden = true;
                let _ = writeln!(
                    out,
                    "{tool}: error output hidden: the database connection string could not \
                     be parsed, so its password cannot be masked in the output"
                );
            }
            Scrubbed::NotParsed => {}
        }
    }
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up password.
    const MARKER: &str = "S3CRET-MARKER-db";

    fn forwarded(tool_output: &str, database_url: &str) -> String {
        let mut out = Vec::new();
        forward_tool_errors(
            "pg_dump",
            tool_output.as_bytes(),
            &mut out,
            &DatabaseUrl::new(database_url),
        );
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn tool_errors_keep_their_text_and_lose_the_password() {
        let url = format!("postgres://anseo:a%20{MARKER}@127.0.0.1:1/none");
        // A line that holds the password as written and one that holds it
        // decoded (each is replaced as a whole), then a line without any
        // secret, then a last line without a line end that quotes the whole
        // connection string.
        let output = format!(
            "pg_dump: error: could not use \"a%20{MARKER}\"\n\
             pg_dump: error: password \"a {MARKER}\" was refused\n\
             pg_dump: error: connection to server at \"127.0.0.1\", port 1 failed\n\
             pg_dump: detail: {url}"
        );
        let hidden = "pg_dump: error output line hidden: it contains the database password or \
                      another secret value of the connection string\n";
        assert_eq!(
            forwarded(&output, &url),
            format!(
                "{hidden}{hidden}\
                 pg_dump: error: connection to server at \"127.0.0.1\", port 1 failed\n\
                 pg_dump: detail: postgres://anseo:***@127.0.0.1:1/none"
            )
        );
    }

    /// Round 3: a password with an escape that is not valid. What libpq
    /// prints for it (the line holds the password) is hidden, and so is every
    /// other line: the forms of such a password are not a known set.
    #[test]
    fn tool_errors_are_replaced_by_one_line_when_a_secret_does_not_decode() {
        let url = format!("postgres://anseo:{MARKER}%zz@127.0.0.1:1/none");
        let output = format!(
            "pg_dump: error: invalid percent-encoded token: \"{MARKER}%zz\"\n\
             pg_dump: error: connection to server at \"127.0.0.1\", port 1 failed\n\
             pg_dump: detail: {url}"
        );
        assert_eq!(
            forwarded(&output, &url),
            "pg_dump: error output hidden: the database connection string could not be \
             parsed, so its password cannot be masked in the output\n"
        );
    }

    #[test]
    fn tool_errors_are_replaced_by_one_line_when_the_url_cannot_be_parsed() {
        for url in [
            format!("postgres://anseo:{MARKER}@[::1/none"),
            format!("postgres://anseo:a@{MARKER}@127.0.0.1/none"),
            format!("host=127.0.0.1 password='{MARKER}"),
        ] {
            let output = format!("pg_dump: error: bad \"{url}\"\npg_dump: {MARKER}\n");
            assert_eq!(
                forwarded(&output, &url),
                "pg_dump: error output hidden: the database connection string could not be \
                 parsed, so its password cannot be masked in the output\n"
            );
        }
    }

    /// D1: the password sits in what reads as the value of a safe keyword.
    #[test]
    fn tool_errors_are_hidden_for_a_string_with_other_separators() {
        for url in [
            format!("Host=127.0.0.1;Username=anseo;Password={MARKER};Database=none"),
            format!("postgres://anseo@127.0.0.1:1/none?sslmode=require;password={MARKER}"),
            format!("host=127.0.0.1,password={MARKER} dbname=none"),
        ] {
            let output = format!(
                "pg_dump: error: could not translate host name \
                 \"127.0.0.1;Username=anseo;Password={MARKER};Database=none\" to address\n\
                 pg_dump: error: invalid sslmode value: \"require;password={MARKER}\"\n\
                 pg_dump: error: bad \"{url}\"\n"
            );
            assert_eq!(
                forwarded(&output, &url),
                "pg_dump: error output hidden: the database connection string could not be \
                 parsed, so its password cannot be masked in the output\n",
                "{url}"
            );
        }
    }

    /// CF1: a line that holds the password is replaced as a whole. Cutting a
    /// short or common password out of it would show where it was.
    #[test]
    fn a_tool_line_that_holds_the_password_is_replaced_as_a_whole() {
        let hidden = "pg_dump: error output line hidden: it contains the database password \
                      or another secret value of the connection string\n";
        for password in ["password", "a", "FATAL", "S3CRET%2DMARKER"] {
            let url = format!("postgres://postgres:{password}@127.0.0.1:1/none");
            let output = format!(
                "pg_dump: error: connection to server at \"127.0.0.1\", port 1 failed: \
                 FATAL:  password authentication failed for user \"postgres\" S3CRET-MARKER\n\
                 pg_dump: hint: 12 > 7\n\
                 pg_dump: {url}\n\
                 pg_dump: FATAL: password a S3CRET-MARKER"
            );
            assert_eq!(
                forwarded(&output, &url),
                format!(
                    "{hidden}pg_dump: hint: 12 > 7\n\
                     pg_dump: postgres://postgres:***@127.0.0.1:1/none\n\
                     {hidden}"
                ),
                "{url}"
            );
        }
    }

    /// A password equal to a part that is shown anyway is no reason to hide
    /// a line.
    #[test]
    fn a_tool_line_is_kept_when_the_password_equals_a_shown_value() {
        let url = "postgres://postgres:postgres@127.0.0.1:1/none";
        let output = "pg_dump: error: password authentication failed for user \"postgres\"\n";
        assert_eq!(forwarded(output, url), output);
    }

    /// No line that a tool prints for these strings shows the marker. Each
    /// row is a connection string and the piece of it that a tool quotes when
    /// it reads the string in the same way as this CLI.
    #[test]
    fn no_tool_line_shows_the_marker() {
        let rows = [
            (
                format!("postgres://anseo:{MARKER}@127.0.0.1:1/none"),
                MARKER.to_string(),
            ),
            (
                format!("postgres://anseo:a%20{MARKER}@127.0.0.1:1/none"),
                format!("a {MARKER}"),
            ),
            (
                format!("postgres://anseo:12?x={MARKER}@127.0.0.1:1/none"),
                format!("{MARKER}@127.0.0.1:1/none"),
            ),
            (
                format!("postgres://anseo@127.0.0.1:1/none?sslpassword={MARKER}"),
                MARKER.to_string(),
            ),
            (
                format!("postgres://anseo@127.0.0.1:1/none?password=abc&{MARKER}=ghi"),
                MARKER.to_string(),
            ),
            (
                format!("postgres://anseo@127.0.0.1:1/none?sslmode=require;password={MARKER}"),
                format!("require;password={MARKER}"),
            ),
            (
                format!("postgres://anseo@127.0.0.1:1/none#{MARKER}"),
                MARKER.to_string(),
            ),
            (
                format!("host=127.0.0.1 password={MARKER} dbname=none"),
                MARKER.to_string(),
            ),
            (
                format!("host=127.0.0.1 password=abc {MARKER}=ghi"),
                MARKER.to_string(),
            ),
            (
                format!("host=127.0.0.1 password='a \\'{MARKER}' dbname=none"),
                format!("a '{MARKER}"),
            ),
            (
                format!("Host=127.0.0.1;Password={MARKER}"),
                format!("127.0.0.1;Password={MARKER}"),
            ),
            (
                format!("anseo:{MARKER}@127.0.0.1/none"),
                format!("{MARKER}@127.0.0.1/none"),
            ),
        ];
        for (url, piece) in &rows {
            let output = format!(
                "pg_dump: error: invalid connection string: \"{url}\"\n\
                 pg_dump: error: invalid value \"{piece}\"\n\
                 pg_dump: error: {piece}\n\
                 pg_dump: error: connection to server at \"127.0.0.1\", port 1 failed\n"
            );
            let shown = forwarded(&output, url);
            assert!(!shown.contains("S3CRET"), "{url} gives {shown}");
            assert!(!shown.is_empty(), "{url}");
        }
    }

    /// Decode the first `count` valid percent escapes of `text` and leave the
    /// rest as written: what a decoder has in hand when it stops half way.
    fn partly_decoded(text: &str, count: usize) -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut done = 0;
        let mut i = 0;
        while i < bytes.len() {
            let escape = (bytes[i] == b'%' && done < count)
                .then(|| bytes.get(i + 1..i + 3))
                .flatten()
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            match escape {
                Some(byte) => {
                    out.push(byte);
                    done += 1;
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

    /// Round 3, D1: a secret that mixes percent escapes (valid or not) with
    /// characters a URL parser re-encodes. A tool quotes it as written, fully
    /// decoded, or decoded up to the place where it gave up. No line with the
    /// marker is shown, for every secret place of the connection string.
    #[test]
    fn no_tool_line_shows_a_secret_with_mixed_escapes() {
        let starts = [
            "", "a%20", "a%41", "a%2", "a%", "a%zz", "%0A", "a%0d", "a%00", "a%FF", "a%C3%A9",
            "a+", "a%2B",
        ];
        let characters = [
            "", "\"", "<", ">", " ", "`", "{", "}", "|", "^", "\u{e9}", "'", "\\", "[",
        ];
        let ends = ["", "%zz", "%41", "%2", "%", "%0a", "%20x"];
        let templates = [
            "postgres://anseo:{v}@127.0.0.1:1/none",
            "postgres://anseo@127.0.0.1:1/none?password={v}",
            "postgres://anseo@127.0.0.1:1/none?sslmode=disable&sslpassword={v}",
            "postgres://anseo@127.0.0.1:1/none?options={v}&sslmode=disable",
            "postgres://anseo@127.0.0.1:1/none?no_such_name={v}",
            "postgres://anseo@127.0.0.1:1/none?{v}=x",
            "postgres://anseo@127.0.0.1:1/none?password=ab&{v}",
            "postgres://anseo@127.0.0.1:1/none#{v}",
            "host=127.0.0.1 password='{v}' dbname=none",
            "host=127.0.0.1 password={v}",
        ];

        let mut failures = Vec::new();
        let mut checked = 0;
        for template in templates {
            for start in starts {
                for character in characters {
                    for end in ends {
                        let value = format!("{start}{character}{MARKER}{end}");
                        let key_value = !template.contains("://");
                        if key_value && !template.contains('\'') && value.contains([' ', '\'']) {
                            continue; // Not one value in the unquoted form.
                        }
                        let written = match key_value {
                            true => value.replace('\\', "\\\\").replace('\'', "\\'"),
                            false => value.clone(),
                        };
                        let url = template.replace("{v}", &written);

                        let mut pieces = vec![value.clone(), written.clone()];
                        // Only a URL is percent-decoded. In the key-value
                        // form a `%` is a character like any other.
                        if !key_value {
                            for count in 1..=value.matches('%').count() {
                                pieces.push(partly_decoded(&value, count));
                            }
                        }
                        let mut output = format!("pg_dump: error: bad \"{url}\"\n");
                        for piece in &pieces {
                            output.push_str(&format!(
                                "pg_dump: error: invalid percent-encoded token: \"{piece}\"\n\
                                 pg_dump: error: {piece}\n"
                            ));
                        }
                        let shown = forwarded(&output, &url);
                        checked += 1;
                        if shown.contains("S3CRET") {
                            failures.push(format!("{url:?} gives {shown:?}"));
                        }
                        if shown.is_empty() {
                            failures.push(format!("{url:?} gives no line at all"));
                        }
                    }
                }
            }
        }
        assert!(checked > 10_000, "only {checked} strings were checked");
        assert!(
            failures.is_empty(),
            "{} of {checked} strings fail; the first 20:\n{}",
            failures.len(),
            failures[..failures.len().min(20)].join("\n")
        );
    }

    #[test]
    fn no_tool_output_means_no_line_at_all() {
        assert_eq!(forwarded("", "not a url"), "");
    }

    #[test]
    fn the_debug_text_of_the_arguments_has_no_password() {
        let url = format!("postgres://anseo:{MARKER}@127.0.0.1:1/none");
        let backup = BackupArgs {
            output: None,
            database_url: Some(DatabaseUrl::new(url.clone())),
        };
        let restore = RestoreArgs {
            input: PathBuf::from("backup.sql.gz"),
            database_url: Some(DatabaseUrl::new(url)),
        };
        for shown in [format!("{backup:?}"), format!("{restore:?}")] {
            assert!(!shown.contains(MARKER), "{shown}");
            assert!(
                shown.contains("postgres://anseo:***@127.0.0.1:1/none"),
                "{shown}"
            );
        }
    }
}
