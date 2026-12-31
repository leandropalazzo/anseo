//! Telemetry contract — structured-log field names, event names, and the
//! shared tracing initializer used by every Rust binary.
//!
//! All Prompt Run lifecycle events emit JSON to stdout through
//! `tracing-bunyan-formatter`. Field names are stable; renaming any of the
//! constants in [`fields`] is a breaking change.

use tracing::subscriber::SetGlobalDefaultError;
use tracing_bunyan_formatter::{BunyanFormattingLayer, JsonStorageLayer};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Registry};

/// Stable structured-log field names. NFR-Observability — these MUST appear
/// on every Prompt Run lifecycle event. Adding new fields is non-breaking;
/// renaming is breaking.
pub mod fields {
    pub const RUN_ID: &str = "run_id";
    pub const PROMPT_ID: &str = "prompt_id";
    pub const PROVIDER: &str = "provider";
    pub const MODEL: &str = "model";
    pub const EVENT: &str = "event";
    pub const DURATION_MS: &str = "duration_ms";
    pub const STATUS: &str = "status";
    /// Optional. Populated only on failure.
    pub const ERROR_KIND: &str = "error_kind";
    /// Per-request correlation ID (ULID). Threaded through every log line
    /// within a single API/MCP request.
    pub const REQUEST_ID: &str = "request_id";
}

/// Stable values for the `event` field. Reference only — emitters use the
/// constants directly so the wire-string can't drift.
pub mod events {
    pub const PROMPT_RUN_STARTED: &str = "prompt_run.started";
    pub const PROMPT_RUN_COMPLETED: &str = "prompt_run.completed";
    pub const PROMPT_RUN_FAILED: &str = "prompt_run.failed";
    pub const PROVIDER_REQUEST_STARTED: &str = "provider.request.started";
    pub const PROVIDER_REQUEST_COMPLETED: &str = "provider.request.completed";
    pub const CONFIG_LOADED: &str = "config.loaded";
}

/// The log target that is never emitted, whatever the log filter says.
///
/// The database driver logs every connection parameter it does not know with
/// its value (`sqlx-postgres`, `options/parse.rs`: `ignoring unrecognized
/// connect parameter`). That value can be a secret, such as `sslpassword`, or
/// the rest of a password that holds an unencoded `?`. The event is the only
/// one of this target.
const SUPPRESSED_LOG_TARGET: &str = "sqlx_postgres::options::parse";

/// The log target of the driver's password-file reader (`sqlx-postgres`,
/// `options/pgpass.rs`). Its events that have the field
/// [`PASSWORD_FILE_LINE_FIELD`] are never emitted, whatever the log filter
/// says.
///
/// When a line of the password file (`PGPASSFILE`, or `.pgpass` in the home
/// directory) has too few fields, the driver logs the whole line as a warning
/// (`Malformed line in pgpass file`, field `line`). Such a line usually still
/// holds a password. The other events of this target carry the path of the
/// file and no content of it, so they stay.
const PASSWORD_FILE_LOG_TARGET: &str = "sqlx_postgres::options::pgpass";

/// The field of the driver's event that holds a line of the password file.
const PASSWORD_FILE_LINE_FIELD: &str = "line";

/// Whether an event or span is one of the driver's that carry a secret and
/// are never emitted. See [`SUPPRESSED_LOG_TARGET`] and
/// [`PASSWORD_FILE_LOG_TARGET`].
fn carries_a_database_secret(metadata: &tracing::Metadata<'_>) -> bool {
    match metadata.target() {
        SUPPRESSED_LOG_TARGET => true,
        PASSWORD_FILE_LOG_TARGET => metadata.fields().field(PASSWORD_FILE_LINE_FIELD).is_some(),
        _ => false,
    }
}

/// Initialize the global tracing subscriber with a bunyan-formatted JSON layer.
///
/// Filter precedence: `ANSEO_LOG` env var > its pre-rename alias > `RUST_LOG` env var > `anseo=info`.
/// The driver events that carry a secret ([`carries_a_database_secret`]) are
/// dropped under every filter.
/// Output goes to stdout. Safe to call once per process; subsequent calls return
/// the underlying `SetGlobalDefaultError`.
pub fn init_tracing(service_name: &str) -> Result<(), SetGlobalDefaultError> {
    init_tracing_with_writer(service_name, std::io::stdout)
}

/// Like [`init_tracing`] but logs to **stderr** instead of stdout.
///
/// Required by the stdio MCP transport: stdout is the JSON-RPC protocol channel,
/// so any log frame written there corrupts the stream and prevents the client
/// from attaching. Use this in any binary that owns stdout for a wire protocol.
pub fn init_tracing_stderr(service_name: &str) -> Result<(), SetGlobalDefaultError> {
    init_tracing_with_writer(service_name, std::io::stderr)
}

/// Initialize the global tracing subscriber, sending bunyan JSON to `writer`.
fn init_tracing_with_writer<W>(service_name: &str, writer: W) -> Result<(), SetGlobalDefaultError>
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    tracing::subscriber::set_global_default(subscriber(service_name, writer, |name| {
        std::env::var(name).ok()
    }))
}

/// The log filter, from the first of these variables that is set to a valid
/// filter: `ANSEO_LOG`, its pre-rename alias, `RUST_LOG`. Without any of them
/// it is `anseo=info`. `variable` looks a variable up by name.
fn log_filter(variable: impl Fn(&str) -> Option<String>) -> EnvFilter {
    let from = |name: &str| variable(name).and_then(|value| EnvFilter::try_new(value).ok());
    from("ANSEO_LOG")
        .or_else(|| {
            crate::legacy_compat::LEGACY_LOG_ENV
                .iter()
                .find_map(|name| from(name))
        })
        .or_else(|| from(EnvFilter::DEFAULT_ENV))
        .unwrap_or_else(|| EnvFilter::new("anseo=info"))
}

/// The subscriber every binary installs: the log filter, then bunyan JSON to
/// `writer`. `variable` looks an environment variable up by name.
fn subscriber<W>(
    service_name: &str,
    writer: W,
    variable: impl Fn(&str) -> Option<String>,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    let formatting_layer = BunyanFormattingLayer::new(service_name.to_owned(), writer);
    Registry::default()
        .with(log_filter(variable))
        // Its own layer, not a directive of the filter above: a directive can
        // be overruled by one for the same target, or by one with a span.
        .with(filter_fn(|metadata| !carries_a_database_secret(metadata)))
        .with(JsonStorageLayer)
        .with(formatting_layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_constants_are_stable() {
        assert_eq!(fields::RUN_ID, "run_id");
        assert_eq!(fields::PROMPT_ID, "prompt_id");
        assert_eq!(fields::PROVIDER, "provider");
        assert_eq!(fields::MODEL, "model");
        assert_eq!(fields::EVENT, "event");
        assert_eq!(fields::DURATION_MS, "duration_ms");
        assert_eq!(fields::STATUS, "status");
        assert_eq!(fields::ERROR_KIND, "error_kind");
        assert_eq!(fields::REQUEST_ID, "request_id");
    }

    #[test]
    fn event_constants_are_stable() {
        assert_eq!(events::PROMPT_RUN_STARTED, "prompt_run.started");
        assert_eq!(events::PROMPT_RUN_COMPLETED, "prompt_run.completed");
        assert_eq!(events::PROMPT_RUN_FAILED, "prompt_run.failed");
        assert_eq!(events::PROVIDER_REQUEST_STARTED, "provider.request.started");
        assert_eq!(
            events::PROVIDER_REQUEST_COMPLETED,
            "provider.request.completed"
        );
        assert_eq!(events::CONFIG_LOADED, "config.loaded");
    }

    /// A made-up password. It must never show up in a log line.
    const MARKER: &str = "S3CRET-MARKER-telemetry";

    /// The target of the database driver's event that logs an unknown
    /// connection parameter with its value. Written out here, so that a change
    /// of the constant in the code cannot make these tests pass by accident.
    const DRIVER_TARGET: &str = "sqlx_postgres::options::parse";

    /// The control events: two real warnings of the driver that must stay
    /// logged. The first is of another module (`advisory_lock.rs`). The second
    /// is of the password-file module itself and carries the path of the file,
    /// not its content.
    const CONTROL: &str = "control event of another module";
    const PATH_CONTROL: &str = "control event with the path of the password file";

    /// Every way to set the log filter that the tests go through, and whether
    /// the filter lets [`CONTROL`] and [`PATH_CONTROL`] through. The last four
    /// are filters with a span, which switch on every event inside that span.
    const FILTERS: &[(&str, bool, bool)] = &[
        ("info", true, true),
        ("warn", true, true),
        ("debug", true, true),
        ("trace", true, true),
        ("sqlx_postgres=trace", true, true),
        ("sqlx_postgres::options=trace", false, true),
        ("sqlx_postgres::options::parse=trace", false, false),
        ("sqlx_postgres::options::parse", false, false),
        (
            "anseo=info,sqlx_postgres::options::parse=trace",
            false,
            false,
        ),
        ("sqlx_postgres::options::pgpass=trace", false, true),
        ("sqlx_postgres::options::pgpass", false, true),
        (
            "anseo=info,sqlx_postgres::options::pgpass=trace",
            false,
            true,
        ),
        (
            "warn,sqlx_postgres::options::parse[connect]=trace",
            true,
            true,
        ),
        (
            "warn,sqlx_postgres::options::pgpass[connect]=trace",
            true,
            true,
        ),
        ("[connect]=trace", true, true),
        ("[{attempt}]=trace", true, true),
    ];

    /// What is wrong with the control events in `out`, for the filter `row`.
    fn control_problems(what: &str, row: &(&str, bool, bool), out: &str) -> Vec<String> {
        let mut problems = Vec::new();
        if out.contains(CONTROL) != row.1 {
            problems.push(format!("{what}: `{CONTROL}`: {out}"));
        }
        if out.contains(PATH_CONTROL) != row.2 {
            problems.push(format!("{what}: `{PATH_CONTROL}`: {out}"));
        }
        problems
    }

    type Captured = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;

    struct CaptureWriter(Captured);

    impl std::io::Write for CaptureWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What the subscriber of the real code path writes while `emit` runs,
    /// with `value` in the environment variable `variable`.
    fn logged(variable: &str, value: &str, emit: impl FnOnce()) -> String {
        let captured = Captured::default();
        let writer = {
            let captured = captured.clone();
            move || CaptureWriter(captured.clone())
        };
        let subscriber = subscriber("test", writer, |name| {
            (name == variable).then(|| value.to_string())
        });
        tracing::subscriber::with_default(subscriber, emit);
        let bytes = captured.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    /// What a subscriber without the rules of this module writes while `emit`
    /// runs: only the log filter `filter`.
    fn logged_without_the_rules(filter: &str, emit: impl FnOnce()) -> String {
        let captured = Captured::default();
        let writer = {
            let captured = captured.clone();
            move || CaptureWriter(captured.clone())
        };
        let plain = Registry::default()
            .with(EnvFilter::new(filter))
            .with(JsonStorageLayer)
            .with(BunyanFormattingLayer::new("test".to_owned(), writer));
        tracing::subscriber::with_default(plain, emit);
        let bytes = captured.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    /// Run `emit` inside a span, then log the two control events.
    fn in_a_connect_span(emit: impl FnOnce()) {
        let span = tracing::error_span!("connect", attempt = 1);
        let _entered = span.enter();
        emit();
        // `advisory_lock.rs` warns at this target, with a `lock` field.
        tracing::warn!(target: "sqlx_postgres::advisory_lock", lock = 1, "{CONTROL}");
        // `options/pgpass.rs` warns at this target, with a `path` field, when
        // it cannot open the password file.
        tracing::warn!(
            target: "sqlx_postgres::options::pgpass",
            path = %"/home/me/.pgpass",
            "{PATH_CONTROL}"
        );
    }

    /// The same event as the driver's, by hand: same target, level and fields.
    fn emit_like_the_driver() {
        tracing::warn!(
            target: "sqlx_postgres::options::parse",
            key = %"sslpassword",
            value = %MARKER,
            "ignoring unrecognized connect parameter"
        );
    }

    /// The driver's password-file warning, by hand: same target, level and
    /// fields. The line is what a user leaves behind who forgot one field.
    fn emit_like_the_password_file_reader() {
        let whole_line = format!("*:*:{MARKER}");
        tracing::warn!(
            target: "sqlx_postgres::options::pgpass",
            line = whole_line.as_str(),
            "Malformed line in pgpass file"
        );
    }

    #[test]
    fn the_driver_event_with_the_parameter_value_is_never_logged() {
        assert_eq!(SUPPRESSED_LOG_TARGET, DRIVER_TARGET);
        let mut failures = Vec::new();
        for variable in ["ANSEO_LOG", "RUST_LOG"] {
            for row in FILTERS {
                let what = format!("{variable}={}", row.0);
                let out = logged(variable, row.0, || in_a_connect_span(emit_like_the_driver));
                if out.contains(MARKER) || out.contains("unrecognized connect parameter") {
                    failures.push(format!("{what} logged the event: {out}"));
                }
                // The other events of the driver are not touched.
                failures.extend(control_problems(&what, row, &out));
            }
        }
        // No variable at all: the default filter.
        let out = logged("UNUSED", "trace", || {
            in_a_connect_span(emit_like_the_driver)
        });
        if out.contains(MARKER) {
            failures.push(format!("the default filter logged the event: {out}"));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn the_driver_event_with_a_line_of_the_password_file_is_never_logged() {
        let mut failures = Vec::new();
        for variable in ["ANSEO_LOG", "RUST_LOG"] {
            for row in FILTERS {
                let what = format!("{variable}={}", row.0);
                let out = logged(variable, row.0, || {
                    in_a_connect_span(emit_like_the_password_file_reader)
                });
                if out.contains(MARKER) || out.contains("Malformed line") {
                    failures.push(format!("{what} logged the event: {out}"));
                }
                // The other events of the driver, also those of the same
                // module that carry no content of the file, are not touched.
                failures.extend(control_problems(&what, row, &out));
            }
        }
        // No variable at all: the default filter.
        let out = logged("UNUSED", "trace", || {
            in_a_connect_span(emit_like_the_password_file_reader)
        });
        if out.contains(MARKER) {
            failures.push(format!("the default filter logged the event: {out}"));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The control for the two tests above: without the rules the same events
    /// are written, so the tests above can see a leak.
    #[test]
    fn the_same_events_are_logged_by_a_subscriber_without_the_rules() {
        let out = logged_without_the_rules("info", || in_a_connect_span(emit_like_the_driver));
        assert!(out.contains(MARKER), "{out}");
        let out = logged_without_the_rules("info", || {
            in_a_connect_span(emit_like_the_password_file_reader)
        });
        assert!(out.contains(MARKER), "{out}");
    }

    /// The real event of the real driver. Only built when this crate has the
    /// `sqlx` feature; the test above covers the other builds.
    ///
    /// The URL has a password, so the driver does not look for a password
    /// file here.
    #[cfg(feature = "sqlx")]
    #[test]
    fn the_real_driver_event_is_never_logged() {
        use std::str::FromStr as _;

        // Only parsed, never connected.
        let url = format!("postgres://anseo:pw@127.0.0.1:1/none?sslpassword={MARKER}");
        let parse = || {
            sqlx::postgres::PgConnectOptions::from_str(&url).expect("the driver accepts the URL");
        };
        let mut failures = Vec::new();
        for row in FILTERS {
            let what = format!("RUST_LOG={}", row.0);
            let out = logged("RUST_LOG", row.0, || in_a_connect_span(parse));
            if out.contains(MARKER) {
                failures.push(format!("{what} logged the value: {out}"));
            }
            failures.extend(control_problems(&what, row, &out));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The driver still has the event at the target this module blocks. If a
    /// new driver version moves it, this test fails and the target must follow.
    #[cfg(feature = "sqlx")]
    #[test]
    fn the_driver_still_logs_the_value_at_the_blocked_target() {
        use std::str::FromStr as _;

        let url = format!("postgres://anseo:pw@127.0.0.1:1/none?sslpassword={MARKER}");
        let out = logged_without_the_rules("sqlx_postgres::options::parse=warn", || {
            sqlx::postgres::PgConnectOptions::from_str(&url).expect("the driver accepts the URL");
        });
        assert!(
            out.contains(MARKER),
            "the driver no longer logs the value at {DRIVER_TARGET}: {out}"
        );
    }

    // ── The real password-file warning of the real driver ────────────────────
    //
    // The driver finds the password file through the process environment
    // (`PGPASSFILE`, then `.pgpass` in the home directory). A test must not
    // change the environment of the test process. So the parent tests below
    // start this test binary once more, as a child process that runs only
    // `password_file_child`, and give the variables to that child alone.

    /// Tells the child which subscriber to use: `rules` or `plain`.
    #[cfg(feature = "sqlx")]
    const CHILD_MODE: &str = "ANSEO_TELEMETRY_TEST_CHILD";
    /// The log filter for the child.
    #[cfg(feature = "sqlx")]
    const CHILD_FILTER: &str = "ANSEO_TELEMETRY_TEST_FILTER";
    #[cfg(feature = "sqlx")]
    const CHILD_OUTPUT_START: &str = "<<<child log start>>>";
    #[cfg(feature = "sqlx")]
    const CHILD_OUTPUT_END: &str = "<<<child log end>>>";

    /// The child half. As a normal test it does nothing: it only works when a
    /// parent test started it with [`CHILD_MODE`] set. It lets the real driver
    /// read the password file of its own environment (parse only, no
    /// connection) and prints what was logged.
    #[cfg(feature = "sqlx")]
    #[test]
    fn password_file_child() {
        use std::str::FromStr as _;

        let Ok(mode) = std::env::var(CHILD_MODE) else {
            return;
        };
        let filter = std::env::var(CHILD_FILTER).expect("the parent sets the filter");
        // No password in the URL, so the driver looks into the password file.
        let read_the_password_file = || {
            in_a_connect_span(|| {
                sqlx::postgres::PgConnectOptions::from_str("postgres://anseo@127.0.0.1:1/none")
                    .expect("the driver accepts the URL");
            })
        };
        let out = match mode.as_str() {
            "rules" => logged("RUST_LOG", &filter, read_the_password_file),
            "plain" => logged_without_the_rules(&filter, read_the_password_file),
            other => panic!("unknown mode {other}"),
        };
        println!("{CHILD_OUTPUT_START}{out}{CHILD_OUTPUT_END}");
    }

    /// Start the child with a password file that has one malformed line with
    /// the marker in it, and return what the child logged.
    #[cfg(feature = "sqlx")]
    fn logged_by_the_child(mode: &str, filter: &str) -> String {
        let home = tempfile::tempdir().unwrap();
        let password_file = home.path().join("pgpass");
        // The first two fields match every host and port; the third field has
        // no end, which is what the driver calls malformed.
        std::fs::write(&password_file, format!("# made up\n*:*:{MARKER}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&password_file, mode).unwrap();
        }

        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "telemetry::tests::password_file_child",
                "--nocapture",
                "--test-threads=1",
            ])
            // The child's home has no `.pgpass`, so only the file above is read.
            .env("HOME", home.path())
            .env(CHILD_MODE, mode)
            .env(CHILD_FILTER, filter);
        // The driver reads `PG*` variables; with `PGPASSWORD` it would not
        // look into the file at all. Only the names are read here.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("PG") {
                child.env_remove(name);
            }
        }
        child.env("PGPASSFILE", &password_file);

        let output = child.output().expect("start the child test process");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "the child failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let start =
            stdout.find(CHILD_OUTPUT_START).expect("the child ran") + CHILD_OUTPUT_START.len();
        let end = stdout.find(CHILD_OUTPUT_END).expect("the child finished");
        stdout[start..end].to_string()
    }

    /// The real driver reads a password file with a malformed line. With the
    /// subscriber of the real code path the line is not logged, under any
    /// filter.
    #[cfg(feature = "sqlx")]
    #[test]
    fn the_real_password_file_line_is_never_logged() {
        let mut failures = Vec::new();
        for row in FILTERS {
            let what = format!("RUST_LOG={}", row.0);
            let out = logged_by_the_child("rules", row.0);
            if out.contains(MARKER) || out.contains("Malformed line") {
                failures.push(format!("{what} logged the line: {out}"));
            }
            failures.extend(control_problems(&what, row, &out));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The driver still logs the line at the target and with the field this
    /// module blocks. If a new driver version moves the event or renames the
    /// field, this test fails and the rule must follow.
    #[cfg(feature = "sqlx")]
    #[test]
    fn the_driver_still_logs_the_password_file_line_at_the_blocked_target() {
        let out = logged_by_the_child("plain", "sqlx_postgres::options::pgpass=warn");
        let event = out
            .lines()
            .find(|line| line.contains(MARKER))
            .unwrap_or_else(|| panic!("the driver no longer logs the line: {out}"));
        assert!(
            event.contains("\"target\":\"sqlx_postgres::options::pgpass\""),
            "{event}"
        );
        assert!(
            event.contains(&format!("\"line\":\"*:*:{MARKER}\"")),
            "{event}"
        );
    }
}
