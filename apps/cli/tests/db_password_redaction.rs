//! The `anseo` binary never prints the database password.
//!
//! Every test spawns the real binary with a `DATABASE_URL` (or
//! `--database-url`) that carries a made-up password marker, makes the command
//! fail at the database, and checks that the marker is in neither stdout nor
//! stderr, while the message still names the host and the database.
//!
//! No real database is needed. The commands talk to one of:
//! - a tiny fake Postgres server in this process (127.0.0.1, a port the OS
//!   picks) that answers every connection with "password authentication
//!   failed", so the command fails at once with a real server error;
//! - a local port where nothing listens;
//! - a URL that does not parse.
//!
//! Each test has its own home, data, config and project directory, and only
//! the spawned process sees the URL. The environment of the test process is
//! never changed, so the tests can run in parallel and be repeated.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

/// What must never be printed. `S3CRET` alone is checked too, so a partly
/// printed or re-encoded password is caught as well.
const MARKER_STEM: &str = "S3CRET";

fn marker(test: &str) -> String {
    format!("{MARKER_STEM}-MARKER-{test}")
}

/// One isolated `anseo` installation without a usable database.
struct Sandbox {
    home: TempDir,
    project: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        std::fs::create_dir(home.path().join("data")).unwrap();
        std::fs::create_dir(home.path().join("config")).unwrap();
        std::fs::create_dir(home.path().join("bin")).unwrap();
        let project = TempDir::new().unwrap();
        std::fs::write(
            project.path().join("anseo.yaml"),
            r#"schema_version: '0.1'
brand:
  name: Acme
  variants: [acme]
prompts:
  - name: example-prompt
    text: What are the best vector databases?
providers:
  - name: openai
    model: mock-model
"#,
        )
        .unwrap();
        Self { home, project }
    }

    /// An `anseo` process that sees only this sandbox: no `DATABASE_URL`, no
    /// log filter and no `PG*` variable of the developer's shell (the driver
    /// reads those, so `PGSSLMODE` or `PGUSER` would change what a test sees).
    fn anseo(&self) -> Command {
        let mut cmd = Command::cargo_bin("anseo").expect("anseo binary built");
        cmd.current_dir(self.project.path())
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1")
            .env_remove("DATABASE_URL")
            .env_remove("ANSEO_LOG")
            .env_remove("RUST_LOG");
        for name in anseo_core::legacy_compat::LEGACY_LOG_ENV {
            cmd.env_remove(name);
        }
        // Only the names are read here; nothing is printed.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("PG") {
                cmd.env_remove(name);
            }
        }
        cmd
    }

    /// Directory for fake database tools; see [`Sandbox::with_fake_tools`].
    fn bin(&self) -> std::path::PathBuf {
        self.home.path().join("bin")
    }

    /// Put fake `pg_dump` and `psql` first on the `PATH` of `cmd`. Like the
    /// real tools on a malformed connection string, they quote the connection
    /// string they were given on stderr, and then fail.
    fn with_fake_tools(&self, mut cmd: Command) -> Command {
        for tool in ["pg_dump", "psql"] {
            write_executable(
                &self.bin().join(tool),
                &format!(
                    "#!/bin/sh\n\
                     for arg in \"$@\"; do last=$arg; done\n\
                     echo \"{tool}: error: invalid connection string: \\\"$last\\\"\" >&2\n\
                     echo \"{tool}: error: connection to server at 127.0.0.1 failed\" >&2\n\
                     exit 1\n"
                ),
            );
        }
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{}:{path}", self.bin().display()));
        cmd
    }

    /// Fake `pg_dump` and `psql` that quote only one piece of the connection
    /// string, as libpq does for a value it cannot decode. The piece comes
    /// from a variable that only the spawned process gets. The tools live in
    /// `directory`, which is first on the `PATH` of `cmd`.
    fn with_tools_that_quote(&self, directory: &Path, mut cmd: Command, piece: &str) -> Command {
        for tool in ["pg_dump", "psql"] {
            write_executable(
                &directory.join(tool),
                &format!(
                    "#!/bin/sh\n\
                     echo \"{tool}: error: invalid percent-encoded token: \
                     \\\"$ANSEO_TEST_QUOTED_PIECE\\\"\" >&2\n\
                     echo \"{tool}: error: connection to server at 127.0.0.1 failed\" >&2\n\
                     exit 1\n"
                ),
            );
        }
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{}:{path}", directory.display()))
            .env("ANSEO_TEST_QUOTED_PIECE", piece);
        cmd
    }
}

/// Write an executable script through a child process.
///
/// This process never holds the file open for writing. If it did, a test on
/// another thread that spawns a process at that moment would inherit the open
/// file, and running the script could then fail with "text file busy".
fn write_executable(path: &Path, body: &str) {
    Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .write_stdin(body)
        .assert()
        .success();
}

/// A finished `anseo` process.
struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Finished {
    fn of(mut cmd: Command) -> Self {
        let out = cmd.output().expect("spawn anseo");
        Self {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn describe(&self) -> String {
        format!(
            "exit code {:?}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            self.code, self.stdout, self.stderr
        )
    }

    /// `Some(report)` when `ok` is false: `what` broke the rule `rule`.
    fn problem(&self, ok: bool, what: &str, rule: &str) -> Option<String> {
        (!ok).then(|| format!("`{what}` {rule}\n{}", self.describe()))
    }

    /// The password is in neither stream, and the process did not panic.
    fn password_problems(&self, what: &str) -> Vec<String> {
        let printed = [&self.stdout, &self.stderr]
            .iter()
            .any(|stream| stream.contains(MARKER_STEM));
        [
            self.problem(!printed, what, "printed the database password"),
            self.problem(!self.stderr.contains("panicked"), what, "panicked"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The command failed in the normal way: an `error:` line and one of the
    /// CLI's own exit codes (64 = configuration, 65 = data, 70 = internal).
    fn clean_failure_problems(&self, what: &str) -> Vec<String> {
        [
            self.problem(
                matches!(self.code, Some(64 | 65 | 70)),
                what,
                "must fail with exit code 64, 65 or 70",
            ),
            self.problem(
                self.stderr.contains("error: "),
                what,
                "must report an error",
            ),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn assert_no_password(&self, what: &str) {
        let problems = self.password_problems(what);
        assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    }

    fn assert_failed_cleanly(&self, what: &str) {
        let problems = self.clean_failure_problems(what);
        assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    }
}

/// Run `check` for every row of [`DATABASE_COMMANDS`] and report the failures
/// of all rows together, so one run shows the state of every command family.
/// `check` gets the row number, the arguments and the command as text, and
/// returns what is wrong.
fn for_every_database_command(check: impl Fn(usize, &[&str], &str) -> Vec<String>) {
    let mut failures = Vec::new();
    let mut failed_commands = Vec::new();
    for (index, args) in DATABASE_COMMANDS.iter().enumerate() {
        let what = args.join(" ");
        let problems = check(index, args, &what);
        if !problems.is_empty() {
            failed_commands.push(what);
            failures.extend(problems);
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} commands failed: {}\n\n{}",
        failed_commands.len(),
        DATABASE_COMMANDS.len(),
        failed_commands.join(" | "),
        failures.join("\n\n")
    );
}

/// A fake Postgres server: every connection gets the error a real server
/// sends for a wrong password, and is then closed.
///
/// A client fails at once on this error. A closed port is different: the
/// connection pool keeps retrying a refused connection until its timeout.
struct FakePostgres {
    port: u16,
}

impl FakePostgres {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let port = listener.local_addr().unwrap().port();
        // The thread ends with the test process.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = refuse_login(stream);
                });
            }
        });
        Self { port }
    }

    fn url(&self, password: &str) -> String {
        format!("postgres://anseo:{password}@127.0.0.1:{}/none", self.port)
    }
}

/// Speak just enough of the Postgres protocol to refuse the login.
fn refuse_login(mut stream: TcpStream) -> std::io::Result<()> {
    const SSL_REQUEST: u32 = 80_877_103;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;

    let mut head = [0u8; 8];
    stream.read_exact(&mut head)?;
    let mut length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let code = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
    if code == SSL_REQUEST {
        // "No TLS here"; the client then sends the startup message in clear.
        stream.write_all(b"N")?;
        stream.read_exact(&mut head)?;
        length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    }
    let mut rest = vec![0u8; length.saturating_sub(8).min(64 * 1024)];
    stream.read_exact(&mut rest)?;

    let mut fields = Vec::new();
    for (kind, text) in [
        (b'S', "FATAL"),
        (b'V', "FATAL"),
        (b'C', "28P01"),
        (b'M', "password authentication failed for user \"anseo\""),
    ] {
        fields.push(kind);
        fields.extend_from_slice(text.as_bytes());
        fields.push(0);
    }
    fields.push(0);
    let mut message = vec![b'E'];
    message.extend_from_slice(&(fields.len() as u32 + 4).to_be_bytes());
    message.extend_from_slice(&fields);
    stream.write_all(&message)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    // Wait for the client to close, so it reads the error before the reset.
    let _ = stream.read_to_end(&mut Vec::new());
    Ok(())
}

/// A local port where nothing listens: it was open a moment ago and is closed
/// now.
fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
    listener.local_addr().unwrap().port()
}

// ── `anseo prompt run`: the known fault ──────────────────────────────────────

/// `run.rs` put the whole `DATABASE_URL` into its error. The message must
/// still say which host and database failed.
#[test]
fn prompt_run_shows_host_and_database_but_not_the_password() {
    let sandbox = Sandbox::new();
    let server = FakePostgres::start();
    let marker = marker("run");

    let mut cmd = sandbox.anseo();
    cmd.args(["prompt", "run", "--use-mock-provider"])
        .env("DATABASE_URL", server.url(&marker));
    let run = Finished::of(cmd);

    run.assert_no_password("prompt run");
    assert_eq!(run.code, Some(70), "{}", run.describe());
    let shown = format!(
        "error: internal error: connecting to postgres://anseo:***@127.0.0.1:{}/none: ",
        server.port
    );
    assert!(run.stderr.contains(&shown), "{}", run.describe());
    assert!(
        run.stderr.contains("password authentication failed"),
        "{}",
        run.describe()
    );
}

/// The same with a port where nothing listens. The pool retries a refused
/// connection until its own timeout, so this test takes that long.
#[test]
fn prompt_run_against_a_closed_port_does_not_print_the_password() {
    let sandbox = Sandbox::new();
    let port = closed_port();
    let marker = marker("closed");

    let mut cmd = sandbox.anseo();
    cmd.args(["prompt", "run", "--use-mock-provider"]).env(
        "DATABASE_URL",
        format!("postgres://anseo:{marker}@127.0.0.1:{port}/none"),
    );
    let run = Finished::of(cmd);

    run.assert_no_password("prompt run");
    assert_eq!(run.code, Some(70), "{}", run.describe());
    let shown = format!("connecting to postgres://anseo:***@127.0.0.1:{port}/none: ");
    assert!(run.stderr.contains(&shown), "{}", run.describe());
}

/// A URL that does not parse may still contain the password, so no part of it
/// is echoed.
#[test]
fn prompt_run_does_not_echo_a_url_it_cannot_parse() {
    let sandbox = Sandbox::new();
    let marker = marker("unparseable");

    // The driver rejects each of these before it opens any connection. In the
    // last one an unencoded `?` in the password moves the rest of the URL into
    // the query, and the driver quotes that value in its own error; the CLI
    // must hide that text too.
    for url in [
        format!("postgres://anseo:{marker}@127.0.0.1:notaport/none"),
        format!("postgres://anseo:{marker}@[::1/none"),
        format!("postgres://anseo:12?sslmode={marker}@127.0.0.1/none"),
    ] {
        let mut cmd = sandbox.anseo();
        cmd.args(["prompt", "run", "--use-mock-provider"])
            .env("DATABASE_URL", &url);
        let run = Finished::of(cmd);

        run.assert_no_password("prompt run");
        assert_eq!(run.code, Some(70), "{}", run.describe());
        assert!(
            run.stderr.contains(
                "error: internal error: connecting to <unparseable database URL>: \
                 the database URL could not be parsed"
            ),
            "{}",
            run.describe()
        );
    }
}

// ── Every command that connects to the database ──────────────────────────────

/// One command of each family that opens a database connection.
const DATABASE_COMMANDS: &[&[&str]] = &[
    &["prompt", "run", "--use-mock-provider"],
    &["report", "generate"],
    &["crawlers"],
    &["api", "key", "list"],
    &["api", "key", "create", "--name", "ci"],
    &["webhook", "list"],
    &["project", "list"],
    &["recommend", "list"],
    &["benchmark", "status"],
    &["analytics", "migrate-to-clickhouse"],
    &["plugin", "remove", "acme/example"],
    &["export", "bundle"],
    &["init", "--yes"],
    &["serve", "--port", "0"],
];

/// Each command family that opens a database connection, with the server
/// refusing the login. None may print the password, on either stream, in an
/// error or in a log line.
#[test]
fn no_database_command_prints_the_password() {
    let server = FakePostgres::start();

    for_every_database_command(|index, args, what| {
        let sandbox = Sandbox::new();
        let marker = marker(&format!("table{index}"));

        let mut cmd = sandbox.anseo();
        cmd.args(args).env("DATABASE_URL", server.url(&marker));
        let run = Finished::of(cmd);

        let mut problems = run.password_problems(what);
        problems.extend(run.clean_failure_problems(what));
        // The command really got as far as the database, and the server's own
        // message is still shown.
        problems.extend(
            run.problem(
                run.stderr
                    .contains("password authentication failed for user \"anseo\""),
                what,
                "must fail at the database",
            ),
        );
        problems
    });
}

/// The same commands with a URL where the database driver itself quotes a
/// piece of the password: an unencoded `?` in the password moves the rest of
/// the URL into the query, and the driver's error is `unknown value
/// "<rest of the password>@..." for ssl_mode`. The driver fails before it
/// opens a connection. Every command shows a fixed text in place of that
/// error.
#[test]
fn no_database_command_shows_a_driver_error_that_quotes_the_password() {
    for_every_database_command(|index, args, what| {
        let sandbox = Sandbox::new();
        let marker = marker(&format!("driver{index}"));

        let mut cmd = sandbox.anseo();
        cmd.args(args).env(
            "DATABASE_URL",
            format!("postgres://anseo:12?sslmode={marker}@127.0.0.1/none"),
        );
        let run = Finished::of(cmd);

        let mut problems = run.password_problems(what);
        problems.extend(run.clean_failure_problems(what));
        problems.extend(run.problem(
            run.stderr.contains(DETAILS_HIDDEN_NOT_PARSED),
            what,
            "must say why it shows no details",
        ));
        problems
    });
}

/// The fixed text for an error whose connection string cannot be parsed.
const DETAILS_HIDDEN_NOT_PARSED: &str =
    "the database URL could not be parsed, so the error details are hidden";

/// The fixed text for an error text that holds a secret of the connection
/// string.
const DETAILS_HIDDEN_SECRET: &str = "the error details are hidden, because they contain the \
     database password or another secret value of the database URL";

// ── D1: a "safe" parameter value that holds the password ─────────────────────

/// A connection string in the `Host=...;Password=...` form of other drivers.
/// It has `=` signs, so it looks like the key-value form, but `;` is not a
/// separator there: everything after `Host=` would be the host. No part of it
/// is shown. The driver rejects it before it opens a connection.
#[test]
fn prompt_run_does_not_echo_a_semicolon_separated_connection_string() {
    let sandbox = Sandbox::new();
    let marker = marker("dotnet");

    let mut cmd = sandbox.anseo();
    cmd.args(["prompt", "run", "--use-mock-provider"]).env(
        "DATABASE_URL",
        format!("Host=127.0.0.1;Username=anseo;Password={marker};Database=none"),
    );
    let run = Finished::of(cmd);

    run.assert_no_password("prompt run");
    assert_eq!(run.code, Some(70), "{}", run.describe());
    assert!(
        run.stderr.contains(&format!(
            "error: internal error: connecting to <unparseable database URL>: \
             {DETAILS_HIDDEN_NOT_PARSED}"
        )),
        "{}",
        run.describe()
    );
}

/// A URL where the password follows a safe parameter after a wrong separator.
/// The driver reads `require;password=...` as the value of `sslmode` and
/// quotes it in its error, before it opens a connection.
#[test]
fn prompt_run_does_not_echo_a_url_with_a_wrong_parameter_separator() {
    let sandbox = Sandbox::new();
    let marker = marker("separator");

    let mut cmd = sandbox.anseo();
    cmd.args(["prompt", "run", "--use-mock-provider"]).env(
        "DATABASE_URL",
        format!("postgres://anseo@127.0.0.1:1/none?sslmode=require;password={marker}"),
    );
    let run = Finished::of(cmd);

    run.assert_no_password("prompt run");
    assert_eq!(run.code, Some(70), "{}", run.describe());
    assert!(
        run.stderr.contains(&format!(
            "error: internal error: connecting to <unparseable database URL>: \
             {DETAILS_HIDDEN_NOT_PARSED}"
        )),
        "{}",
        run.describe()
    );
}

/// The same URL for every command family: each one printed the driver's error
/// with the quoted value.
#[test]
fn no_database_command_shows_a_safe_parameter_value_that_holds_the_password() {
    for_every_database_command(|index, args, what| {
        let sandbox = Sandbox::new();
        let marker = marker(&format!("safe{index}"));

        let mut cmd = sandbox.anseo();
        cmd.args(args).env(
            "DATABASE_URL",
            format!("postgres://anseo@127.0.0.1:1/none?sslmode=require;password={marker}"),
        );
        let run = Finished::of(cmd);

        let mut problems = run.password_problems(what);
        problems.extend(run.clean_failure_problems(what));
        problems.extend(run.problem(
            run.stderr.contains(DETAILS_HIDDEN_NOT_PARSED),
            what,
            "must say why it shows no details",
        ));
        problems
    });
}

// ── D2: the driver's own log line ────────────────────────────────────────────

/// The log filters an operator can set. `RUST_LOG=info` is what the shipped
/// compose files set. The last one names the driver's module itself.
const LOG_FILTERS: &[(&str, &str)] = &[
    ("RUST_LOG", "info"),
    ("ANSEO_LOG", "trace"),
    ("RUST_LOG", "sqlx_postgres::options::parse=trace"),
];

/// The driver logs a connection parameter it does not know, with its value,
/// as a warning. `sslpassword` is such a parameter. With a log filter that
/// lets warnings of the driver through, no command may print that line.
///
/// The URL is well formed, so the server's answer is still shown.
#[test]
fn no_database_command_logs_the_value_of_an_unknown_parameter() {
    let server = FakePostgres::start();

    for_every_database_command(|index, args, what| {
        let mut problems = Vec::new();
        for (variable, filter) in LOG_FILTERS {
            let what = format!("{variable}={filter} {what}");
            let sandbox = Sandbox::new();
            let marker = marker(&format!("log{index}"));

            let mut cmd = sandbox.anseo();
            cmd.args(args).env(variable, filter).env(
                "DATABASE_URL",
                format!(
                    "postgres://anseo@127.0.0.1:{}/none?sslpassword={marker}",
                    server.port
                ),
            );
            let run = Finished::of(cmd);

            problems.extend(run.password_problems(&what));
            problems.extend(run.clean_failure_problems(&what));
            problems.extend(
                run.problem(
                    run.stderr
                        .contains("password authentication failed for user \"anseo\""),
                    &what,
                    "must fail at the database",
                ),
            );
        }
        problems
    });
}

/// A password with an unencoded `?`: the URL parser ends the host there, and
/// the rest of the password becomes a query parameter that the driver does
/// not know and logs.
///
/// The text before the `?` is what the driver takes as host and port. Here it
/// is the fake server (`<user>:<password start>` reads as `127.0.0.1:<port>`),
/// so the driver uses an address this test owns and looks up no name.
#[test]
fn no_database_command_logs_the_rest_of_a_password_with_a_question_mark() {
    let server = FakePostgres::start();

    for_every_database_command(|index, args, what| {
        let mut problems = Vec::new();
        for (variable, filter) in LOG_FILTERS {
            let what = format!("{variable}={filter} {what}");
            let sandbox = Sandbox::new();
            let marker = marker(&format!("question{index}"));

            let mut cmd = sandbox.anseo();
            cmd.args(args).env(variable, filter).env(
                "DATABASE_URL",
                format!(
                    "postgres://127.0.0.1:{}?x={marker}@127.0.0.1:1/none",
                    server.port
                ),
            );
            let run = Finished::of(cmd);

            problems.extend(run.password_problems(&what));
            problems.extend(run.clean_failure_problems(&what));
            problems.extend(run.problem(
                run.stderr.contains(DETAILS_HIDDEN_NOT_PARSED),
                &what,
                "must say why it shows no details",
            ));
        }
        problems
    });
}

/// The driver looks for a password in the password file (`PGPASSFILE`) when
/// the URL has none. A line of that file with too few fields makes it log the
/// whole line as a warning, and such a line usually still holds a password.
/// No command may print it.
///
/// The file is made up, has mode 0600, and only the spawned process gets its
/// path. The sandbox home has no `.pgpass`.
#[test]
fn no_database_command_logs_a_line_of_the_password_file() {
    let server = FakePostgres::start();

    for_every_database_command(|index, args, what| {
        let mut problems = Vec::new();
        for (variable, filter) in [
            ("RUST_LOG", "info"),
            ("ANSEO_LOG", "trace"),
            ("RUST_LOG", "sqlx_postgres::options::pgpass=trace"),
        ] {
            let what = format!("{variable}={filter} {what}");
            let sandbox = Sandbox::new();
            let marker = marker(&format!("passfile{index}"));
            let password_file = sandbox.home.path().join("made-up-pgpass");
            // The first two fields match every host and port; the line ends
            // inside the third field.
            std::fs::write(&password_file, format!("# made up\n*:*:{marker}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::Permissions::from_mode(0o600);
                std::fs::set_permissions(&password_file, mode).unwrap();
            }

            let mut cmd = sandbox.anseo();
            cmd.args(args)
                .env(variable, filter)
                .env("PGPASSFILE", &password_file)
                .env(
                    "DATABASE_URL",
                    format!("postgres://anseo@127.0.0.1:{}/none", server.port),
                );
            let run = Finished::of(cmd);

            problems.extend(run.password_problems(&what));
            problems.extend(run.clean_failure_problems(&what));
            problems.extend(
                run.problem(
                    run.stderr
                        .contains("password authentication failed for user \"anseo\""),
                    &what,
                    "must fail at the database",
                ),
            );
        }
        problems
    });
}

// ── D3: a piece of the password as a parameter name ──────────────────────────

/// An unencoded `&` in a `password=` parameter: what follows reads as one more
/// parameter, and its name is a piece of the password. A name that is not a
/// known keyword is not shown.
#[test]
fn prompt_run_does_not_show_a_parameter_name_it_does_not_know() {
    let sandbox = Sandbox::new();
    let server = FakePostgres::start();
    let marker = marker("name");

    let mut cmd = sandbox.anseo();
    cmd.args(["prompt", "run", "--use-mock-provider"]).env(
        "DATABASE_URL",
        format!(
            "postgres://anseo@127.0.0.1:{}/none?password=abc&{marker}=ghi",
            server.port
        ),
    );
    let run = Finished::of(cmd);

    run.assert_no_password("prompt run");
    assert_eq!(run.code, Some(70), "{}", run.describe());
    let shown = format!(
        "error: internal error: connecting to \
         postgres://anseo@127.0.0.1:{}/none?password=***&***: ",
        server.port
    );
    assert!(run.stderr.contains(&shown), "{}", run.describe());
}

// ── CF1: a short or common password ──────────────────────────────────────────

/// The server's text is `password authentication failed for user "anseo"`.
/// With the password `password`, or with a one-letter password, cutting the
/// password out of that text would show where it was. The whole detail is
/// replaced by a fixed text; the host and the port are still shown.
#[test]
fn prompt_run_shows_a_fixed_text_when_the_error_holds_the_password() {
    let server = FakePostgres::start();

    for password in ["password", "a"] {
        let sandbox = Sandbox::new();
        let mut cmd = sandbox.anseo();
        cmd.args(["prompt", "run", "--use-mock-provider"])
            .env("DATABASE_URL", server.url(password));
        let run = Finished::of(cmd);

        assert_eq!(run.code, Some(70), "{}", run.describe());
        let line = format!(
            "error: internal error: connecting to postgres://anseo:***@127.0.0.1:{}/none: \
             {DETAILS_HIDDEN_SECRET}\n",
            server.port
        );
        assert!(run.stderr.contains(&line), "{}", run.describe());
        // The one `***` is the password in the URL; no text with gaps.
        assert_eq!(run.stderr.matches("***").count(), 1, "{}", run.describe());
        assert!(!run.stderr.contains("authentic"), "{}", run.describe());
    }
}

/// A password equal to the user name: the server's text names the user, which
/// the shown URL names too. The text is shown whole, and it is the same text
/// as for any other password.
#[test]
fn prompt_run_keeps_the_error_when_the_password_equals_the_user_name() {
    let sandbox = Sandbox::new();
    let server = FakePostgres::start();

    let mut cmd = sandbox.anseo();
    cmd.args(["prompt", "run", "--use-mock-provider"])
        .env("DATABASE_URL", server.url("anseo"));
    let run = Finished::of(cmd);

    assert_eq!(run.code, Some(70), "{}", run.describe());
    let line = format!(
        "error: internal error: connecting to postgres://anseo:***@127.0.0.1:{}/none: \
         error returned from database: password authentication failed for user \"anseo\"\n",
        server.port
    );
    assert!(run.stderr.contains(&line), "{}", run.describe());
    assert_eq!(run.stderr.matches("***").count(), 1, "{}", run.describe());
}

/// `anseo init` runs the preflight against `DATABASE_URL` with its own pool.
#[test]
fn init_preflight_does_not_print_the_password() {
    let sandbox = Sandbox::new();
    let server = FakePostgres::start();
    let marker = marker("init");

    let mut cmd = sandbox.anseo();
    cmd.args(["init", "--yes"])
        .env("DATABASE_URL", server.url(&marker));
    let run = Finished::of(cmd);

    run.assert_no_password("init");
    assert_eq!(run.code, Some(64), "{}", run.describe());
    assert!(
        run.stderr
            .contains("preflight: cannot connect to database: "),
        "{}",
        run.describe()
    );
}

// ── `--database-url` and `--help` ────────────────────────────────────────────

/// `export bundle` takes the URL from `--database-url` or from the
/// environment. `--help` must not show the value of the environment variable.
#[test]
fn export_bundle_help_does_not_show_the_environment_value() {
    let sandbox = Sandbox::new();
    let marker = marker("help");

    let mut cmd = sandbox.anseo();
    cmd.args(["export", "bundle", "--help"]).env(
        "DATABASE_URL",
        format!("postgres://anseo:{marker}@127.0.0.1:1/none"),
    );
    let run = Finished::of(cmd);

    run.assert_no_password("export bundle --help");
    assert_eq!(run.code, Some(0), "{}", run.describe());
    // The option and the name of the variable are still documented.
    assert!(run.stdout.contains("--database-url"), "{}", run.describe());
    assert!(run.stdout.contains("DATABASE_URL"), "{}", run.describe());
}

#[test]
fn export_bundle_with_the_flag_does_not_print_the_password() {
    let sandbox = Sandbox::new();
    let server = FakePostgres::start();
    let marker = marker("flag");

    let mut cmd = sandbox.anseo();
    cmd.args(["export", "bundle", "--database-url"])
        .arg(server.url(&marker));
    let run = Finished::of(cmd);

    run.assert_no_password("export bundle --database-url");
    run.assert_failed_cleanly("export bundle --database-url");
}

/// A usage error next to `--database-url` must not echo the URL.
#[test]
fn a_usage_error_does_not_echo_the_database_url_flag() {
    let sandbox = Sandbox::new();
    let marker = marker("usage");
    let url = format!("postgres://anseo:{marker}@127.0.0.1:1/none");

    for args in [
        vec!["export", "bundle", "--database-url", &url, "--no-such-flag"],
        vec!["db", "backup", "--database-url", &url, "--no-such-flag"],
        vec!["db", "restore", "--database-url", &url],
    ] {
        let what = args[..2].join(" ");
        let mut cmd = sandbox.anseo();
        cmd.args(&args);
        let run = Finished::of(cmd);

        run.assert_no_password(&what);
        assert_eq!(run.code, Some(2), "{}", run.describe());
    }
}

// ── `anseo db backup` / `anseo db restore` ───────────────────────────────────

/// `pg_dump` and `psql` quote a connection string they cannot use. Their
/// error output goes through the CLI, which masks the password in it and keeps
/// the rest.
#[cfg(unix)]
#[test]
fn db_backup_masks_the_password_in_the_output_of_pg_dump() {
    let sandbox = Sandbox::new();
    let marker = marker("backup");
    let url = format!("postgres://anseo:{marker}@127.0.0.1:1/none");
    let output = sandbox.project.path().join("backup.sql.gz");

    // Once with the flag, once with the environment variable.
    for from_flag in [true, false] {
        let mut cmd = sandbox.with_fake_tools(sandbox.anseo());
        cmd.args(["db", "backup", "--output"]).arg(&output);
        if from_flag {
            cmd.args(["--database-url", &url]);
        } else {
            cmd.env("DATABASE_URL", &url);
        }
        let run = Finished::of(cmd);

        run.assert_no_password("db backup");
        assert!(
            run.stderr.contains(
                "pg_dump: error: invalid connection string: \
                 \"postgres://anseo:***@127.0.0.1:1/none\""
            ),
            "{}",
            run.describe()
        );
        assert!(
            run.stderr
                .contains("pg_dump: error: connection to server at 127.0.0.1 failed"),
            "{}",
            run.describe()
        );
    }
}

#[cfg(unix)]
#[test]
fn db_restore_masks_the_password_in_the_output_of_psql() {
    let sandbox = Sandbox::new();
    let marker = marker("restore");
    let url = format!("postgres://anseo:{marker}@127.0.0.1:1/none");
    let input = sandbox.project.path().join("backup.sql.gz");
    std::fs::write(&input, b"").unwrap();

    for from_flag in [true, false] {
        let mut cmd = sandbox.with_fake_tools(sandbox.anseo());
        cmd.args(["db", "restore"]).arg(&input);
        if from_flag {
            cmd.args(["--database-url", &url]);
        } else {
            cmd.env("DATABASE_URL", &url);
        }
        let run = Finished::of(cmd);

        run.assert_no_password("db restore");
        assert_eq!(run.code, Some(65), "{}", run.describe());
        assert!(
            run.stderr.contains(
                "psql: error: invalid connection string: \
                 \"postgres://anseo:***@127.0.0.1:1/none\""
            ),
            "{}",
            run.describe()
        );
        assert!(
            run.stderr.contains("error: data error: restore failed"),
            "{}",
            run.describe()
        );
    }
}

/// When the connection string cannot be parsed, the CLI cannot know which
/// part of the tool's output is the password. It shows none of that output.
#[cfg(unix)]
#[test]
fn db_commands_hide_the_tool_output_for_a_connection_string_they_cannot_parse() {
    let sandbox = Sandbox::new();
    let marker = marker("hidden");
    let input = sandbox.project.path().join("backup.sql.gz");
    std::fs::write(&input, b"").unwrap();
    let output = sandbox.project.path().join("backup-out.sql.gz");

    for url in [
        format!("postgres://anseo:{marker}@[::1/none"),
        format!("postgres://anseo:12/{marker}@127.0.0.1/none"),
        format!("postgres://anseo:a@{marker}@127.0.0.1/none"),
        format!("host=127.0.0.1 password='{marker}"),
        // D1: the password sits in what reads as the value of a safe keyword.
        format!("Host=127.0.0.1;Username=anseo;Password={marker};Database=none"),
        format!("postgres://anseo@127.0.0.1:1/none?sslmode=require;password={marker}"),
        format!("host=127.0.0.1,password={marker} dbname=none"),
    ] {
        let mut backup = sandbox.with_fake_tools(sandbox.anseo());
        backup
            .args(["db", "backup", "--output"])
            .arg(&output)
            .env("DATABASE_URL", &url);
        let mut restore = sandbox.with_fake_tools(sandbox.anseo());
        restore
            .args(["db", "restore"])
            .arg(&input)
            .env("DATABASE_URL", &url);

        for (tool, cmd) in [("pg_dump", backup), ("psql", restore)] {
            let run = Finished::of(cmd);
            run.assert_no_password(tool);
            assert!(
                run.stderr.contains(&format!("{tool}: error output hidden")),
                "{}",
                run.describe()
            );
        }
    }
}

/// CF1: a one-letter password is in almost every line a tool prints. Cutting
/// it out would leave a text with gaps that shows the password. Each such
/// line is replaced as a whole by one fixed line.
#[cfg(unix)]
#[test]
fn db_commands_replace_a_tool_line_that_holds_the_password() {
    let sandbox = Sandbox::new();
    let url = "postgres://anseo:a@127.0.0.1:1/none";
    let input = sandbox.project.path().join("backup.sql.gz");
    std::fs::write(&input, b"").unwrap();
    let output = sandbox.project.path().join("backup-out.sql.gz");

    let mut backup = sandbox.with_fake_tools(sandbox.anseo());
    backup
        .args(["db", "backup", "--output"])
        .arg(&output)
        .env("DATABASE_URL", url);
    let mut restore = sandbox.with_fake_tools(sandbox.anseo());
    restore
        .args(["db", "restore"])
        .arg(&input)
        .env("DATABASE_URL", url);

    for (tool, cmd) in [("pg_dump", backup), ("psql", restore)] {
        let run = Finished::of(cmd);
        let hidden = format!(
            "{tool}: error output line hidden: it contains the database password or \
             another secret value of the connection string\n"
        );
        // The fake tool prints two lines; both hold the letter.
        assert_eq!(run.stderr.matches(&hidden).count(), 2, "{}", run.describe());
        assert!(!run.stderr.contains("***"), "{}", run.describe());
        assert!(!run.stderr.contains("to server"), "{}", run.describe());
    }
}

/// A key-value connection string is what `pg_dump` and `psql` also accept.
#[cfg(unix)]
#[test]
fn db_restore_masks_the_password_of_a_key_value_connection_string() {
    let sandbox = Sandbox::new();
    let marker = marker("keyvalue");
    let url = format!("host=127.0.0.1 port=1 user=anseo password={marker} dbname=none");
    let input = sandbox.project.path().join("backup.sql.gz");
    std::fs::write(&input, b"").unwrap();

    let mut cmd = sandbox.with_fake_tools(sandbox.anseo());
    cmd.args(["db", "restore"])
        .arg(&input)
        .env("DATABASE_URL", &url);
    let run = Finished::of(cmd);

    run.assert_no_password("db restore");
    assert_eq!(run.code, Some(65), "{}", run.describe());
    assert!(
        run.stderr.contains(
            "psql: error: invalid connection string: \
             \"host=127.0.0.1 port=1 user=anseo password=*** dbname=none\""
        ),
        "{}",
        run.describe()
    );
}

// ── Round 3, D1: a secret that a tool quotes as the user wrote it ────────────

/// `pg_dump` and `psql` quote a value they cannot decode exactly as it was
/// written. The value mixes characters that a URL parser re-encodes (`"`,
/// `<`, a space) with percent escapes, so the written text is neither the
/// parser's text nor its decoded form. No such line may be shown.
#[cfg(unix)]
#[test]
fn db_commands_hide_a_secret_that_a_tool_quotes_as_written() {
    let sandbox = Sandbox::new();
    let marker = marker("written");
    let input = sandbox.project.path().join("backup.sql.gz");
    std::fs::write(&input, b"").unwrap();
    let output = sandbox.project.path().join("backup-out.sql.gz");
    let tools = sandbox.home.path().join("quoting-bin");
    std::fs::create_dir(&tools).unwrap();

    // The audit's example, then the same value in the other secret places.
    let mixed = format!("a%20\"{marker}%zz");
    let bare = format!("cd<%41{marker}");
    let rows = [
        (
            format!("postgres://anseo@127.0.0.1:1/none?password={mixed}"),
            mixed.clone(),
        ),
        (
            format!("postgres://anseo@127.0.0.1:1/none?sslpassword={mixed}"),
            mixed.clone(),
        ),
        (
            format!("postgres://anseo:{mixed}@127.0.0.1:1/none"),
            mixed.clone(),
        ),
        (
            format!("host=127.0.0.1 port=1 password='{mixed}' dbname=none"),
            mixed.clone(),
        ),
        // An unencoded `&` in the password: the rest is a bare word.
        (
            format!("postgres://anseo@127.0.0.1:1/none?password=ab&{bare}"),
            bare.clone(),
        ),
        // A valid escape for a line end: the decoded value has two lines.
        (
            format!("postgres://anseo@127.0.0.1:1/none?password=a%0A{marker}"),
            format!("a\n{marker}"),
        ),
    ];

    let mut failures = Vec::new();
    for (url, piece) in &rows {
        let mut backup = sandbox.with_tools_that_quote(&tools, sandbox.anseo(), piece);
        backup
            .args(["db", "backup", "--output"])
            .arg(&output)
            .env("DATABASE_URL", url);
        let mut restore = sandbox.with_tools_that_quote(&tools, sandbox.anseo(), piece);
        restore
            .args(["db", "restore"])
            .arg(&input)
            .env("DATABASE_URL", url);

        for (tool, cmd) in [("pg_dump", backup), ("psql", restore)] {
            let run = Finished::of(cmd);
            let what = format!("{tool} with {}", url.replace(&marker, "<marker>"));
            failures.extend(run.password_problems(&what));
            failures.extend(run.problem(
                run.stderr.contains(&format!("{tool}: error output")),
                &what,
                "must say that error output was hidden",
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} problems:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

// ── Round 3, D2: a connection string given as a plain argument ───────────────

/// `pg_dump` and `psql` take the connection string as a plain argument, so
/// `anseo db backup "$DATABASE_URL"` is an easy mistake. The usage error names
/// the argument. A connection string is named in its redacted form, and the
/// exit code stays 2.
#[test]
fn a_usage_error_does_not_echo_a_connection_string_argument() {
    let sandbox = Sandbox::new();
    let marker = marker("argument");
    let url = format!("postgres://anseo:{marker}@127.0.0.1:1/none");
    let upper = format!("POSTGRESQL://anseo:{marker}@127.0.0.1:1/none");
    let key_value = format!("host=127.0.0.1 password={marker}");
    let other_form = format!("Host=127.0.0.1;Password={marker}");
    let broken = format!("postgres://anseo:{marker}@[::1/none");
    let port_equals = format!("--port={url}");
    let unknown_equals = format!("--no-such-option={url}");

    // (arguments, what the error must still say)
    let rows: Vec<(Vec<&str>, &str)> = vec![
        (
            vec!["db", "backup", &url],
            "unexpected argument 'postgres://anseo:***@127.0.0.1:1/none'",
        ),
        (
            vec!["db", "backup", &upper],
            "unexpected argument 'postgresql://anseo:***@127.0.0.1:1/none'",
        ),
        (
            vec!["db", "backup", &key_value],
            "unexpected argument 'host=127.0.0.1 password=***'",
        ),
        (
            vec!["db", "backup", &other_form],
            "unexpected argument '<unparseable database URL>'",
        ),
        (
            vec!["db", "backup", &broken],
            "unexpected argument '<unparseable database URL>'",
        ),
        (
            vec!["crawlers", &url],
            "unexpected argument 'postgres://anseo:***@127.0.0.1:1/none'",
        ),
        (
            vec![&url],
            "unrecognized subcommand 'postgres://anseo:***@127.0.0.1:1/none'",
        ),
        (
            vec!["serve", "--port", &url],
            "invalid value 'postgres://anseo:***@127.0.0.1:1/none' for '--port",
        ),
        (
            vec!["serve", &port_equals],
            "invalid value 'postgres://anseo:***@127.0.0.1:1/none' for '--port",
        ),
        (vec!["crawlers", &unknown_equals], "--no-such-option"),
        (
            vec!["db", "backup", "--database-url", &url, &url],
            "unexpected argument 'postgres://anseo:***@127.0.0.1:1/none'",
        ),
    ];

    let mut failures = Vec::new();
    for (args, expected) in &rows {
        for log_filter in [None, Some("info"), Some("trace")] {
            let mut cmd = sandbox.anseo();
            cmd.args(args);
            if let Some(filter) = log_filter {
                cmd.env("RUST_LOG", filter);
            }
            let run = Finished::of(cmd);
            let what = format!(
                "{} (RUST_LOG {log_filter:?})",
                args.join(" ").replace(&marker, "<marker>")
            );
            failures.extend(run.password_problems(&what));
            failures.extend(run.problem(run.code == Some(2), &what, "must exit with code 2"));
            failures.extend(run.problem(
                run.stderr.contains(expected),
                &what,
                &format!("must say: {expected}"),
            ));
            failures.extend(run.problem(
                run.stderr.contains("For more information, try '--help'."),
                &what,
                "must point to --help, as every usage error does",
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} problems:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// `--help` and `--version` next to a connection string do not echo it.
#[test]
fn help_and_version_do_not_echo_a_connection_string_argument() {
    let sandbox = Sandbox::new();
    let marker = marker("helpargument");
    let url = format!("postgres://anseo:{marker}@127.0.0.1:1/none");

    for args in [
        vec!["db", "backup", "--database-url", &url, "--help"],
        vec!["db", "backup", &url, "--help"],
        vec!["--help", &url],
        vec!["--version", &url],
        vec!["db", "restore", &url, "--version"],
    ] {
        let mut cmd = sandbox.anseo();
        cmd.args(&args).env("RUST_LOG", "info");
        let run = Finished::of(cmd);
        run.assert_no_password(&args.join(" ").replace(&marker, "<marker>"));
        assert!(
            matches!(run.code, Some(0 | 2)),
            "exit code 0 or 2 expected\n{}",
            run.describe()
        );
    }
}

/// `anseo db restore "$DATABASE_URL"`: the connection string sits where the
/// backup file belongs, and the error about the file names it. The same for
/// `--output` of `db backup`. The exit codes are the ones of a wrong path.
#[cfg(unix)]
#[test]
fn db_commands_do_not_echo_a_connection_string_given_as_a_path() {
    let sandbox = Sandbox::new();
    let marker = marker("path");
    let harmless = "postgres://anseo@127.0.0.1:1/none";
    let url = format!("postgres://anseo:{marker}@127.0.0.1:1/none");
    let key_value = format!("host=127.0.0.1 password={marker}");
    let broken = format!("postgres://anseo:{marker}@[::1/none");

    // An argument that cannot be parsed has secrets that are not known, so
    // the whole error text of the command is replaced.
    for (argument, expected) in [
        (
            &url,
            "error: data error: failed to open backup `postgres://anseo:***@127.0.0.1:1/none`",
        ),
        (
            &key_value,
            "error: data error: failed to open backup `host=127.0.0.1 password=***`",
        ),
        (&broken, DETAILS_HIDDEN_NOT_PARSED),
    ] {
        // All `restore` runs first: `backup --output` creates the file.
        for log_filter in [None, Some("info")] {
            let mut restore = sandbox.with_fake_tools(sandbox.anseo());
            restore
                .args(["db", "restore", argument])
                .env("DATABASE_URL", harmless);
            if let Some(filter) = log_filter {
                restore.env("RUST_LOG", filter);
            }
            let run = Finished::of(restore);
            run.assert_no_password("db restore <connection string>");
            assert_eq!(run.code, Some(65), "{}", run.describe());
            assert!(run.stderr.contains(expected), "{}", run.describe());
        }
        for log_filter in [None, Some("info")] {
            let mut backup = sandbox.with_fake_tools(sandbox.anseo());
            backup
                .args(["db", "backup", "--output", argument])
                .env("DATABASE_URL", harmless);
            if let Some(filter) = log_filter {
                backup.env("RUST_LOG", filter);
            }
            let run = Finished::of(backup);
            run.assert_no_password("db backup --output <connection string>");
            assert!(matches!(run.code, Some(0 | 65 | 70)), "{}", run.describe());
        }
    }
}

/// Many commands name an argument in their own error: as it is, quoted,
/// split at a `@`, joined with a file name, or parsed as a URL and written
/// again. A connection string put in such a place is not shown, whatever the
/// command does with it.
#[test]
fn no_command_error_echoes_a_connection_string_argument() {
    let sandbox = Sandbox::new();
    let marker = marker("commanderror");
    // The fake server refuses a login at once. A closed port would cost each
    // command that connects the 30 s of the pool timeout.
    let server = FakePostgres::start();
    let harmless = format!("postgres://anseo@127.0.0.1:{}/none", server.port);
    let values = [
        format!("postgres://anseo:{marker}@127.0.0.1:1/none"),
        format!("postgres://anseo:a \"{marker}@127.0.0.1:1/none?sslmode=disable"),
        format!("host=127.0.0.1 password={marker}"),
        format!("postgres://anseo:{marker}@[::1/none"),
    ];
    // `{}` stands for the connection string.
    let commands: &[&[&str]] = &[
        &["plugin", "install", "{}"],
        &["plugin", "validate", "{}"],
        &["plugin", "remove", "{}"],
        &["plugin", "upgrade", "{}"],
        &["plugin", "search", "x", "--registry", "{}"],
        &["plugin", "sign", "{}", "--key-file", "{}"],
        &["audit", "{}"],
        &["mcp", "install-config", "{}"],
        &["mcp", "tools", "--api-url", "{}"],
        &["suite", "check", "{}"],
        &["login", "{}"],
        &["login", "openai", "--config", "{}"],
        &["prompt", "add", "--name", "{}", "--text", "x"],
        &["prompt", "list", "--config", "{}"],
        &["prompt", "run", "--provider", "{}"],
        &["report", "generate", "--since", "{}"],
        &[
            "schedule", "add", "--name", "{}", "--cron", "{}", "--prompt", "{}",
        ],
        &["schedule", "remove", "--name", "{}"],
        &["recommend", "show", "--id", "{}"],
        &[
            "webhook",
            "add",
            "--name",
            "x",
            "--target-url",
            "{}",
            "--event-kinds",
            "{}",
        ],
        &["project", "use", "{}"],
        &["export", "bundle", "--output", "{}"],
        &["db", "restore", "{}"],
        &["serve", "--bind", "{}"],
    ];

    let mut failures = Vec::new();
    let mut runs = 0;
    for command in commands {
        for value in &values {
            for log_filter in [None, Some("info")] {
                let args: Vec<&str> = command
                    .iter()
                    .map(|arg| if *arg == "{}" { value.as_str() } else { arg })
                    .collect();
                let mut cmd = sandbox.anseo();
                cmd.args(&args)
                    .env("DATABASE_URL", &harmless)
                    .timeout(std::time::Duration::from_secs(60));
                if let Some(filter) = log_filter {
                    cmd.env("RUST_LOG", filter);
                }
                let run = Finished::of(cmd);
                runs += 1;
                let what = format!(
                    "{} (RUST_LOG {log_filter:?})",
                    args.join(" ").replace(&marker, "<marker>")
                );
                failures.extend(run.password_problems(&what));
                failures.extend(run.problem(
                    !matches!(run.code, Some(0 | 101) | None),
                    &what,
                    "must fail with an exit code of the CLI",
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} problems in {runs} runs:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// `report generate --since` cut its value before the last byte. With a
/// last character that is longer than one byte this was a panic, and the
/// panic message quotes the whole value.
#[test]
fn report_since_does_not_panic_with_a_connection_string() {
    let sandbox = Sandbox::new();
    let marker = marker("since");
    let value = format!("postgres://anseo:{marker}@127.0.0.1:1/caf\u{e9}");

    let mut cmd = sandbox.anseo();
    cmd.args(["report", "generate", "--since", &value])
        .env("DATABASE_URL", "postgres://anseo@127.0.0.1:1/none");
    let run = Finished::of(cmd);

    // The database name of this value is not plain, so the value cannot be
    // parsed and the error text is the fixed one. The exit code is the one of
    // a wrong `--since`.
    run.assert_no_password("report generate --since");
    assert_eq!(run.code, Some(64), "{}", run.describe());
    assert!(
        run.stderr
            .contains(&format!("error: {DETAILS_HIDDEN_NOT_PARSED}")),
        "{}",
        run.describe()
    );
}

/// A normal mistake is reported as before: the wrong argument is named.
#[test]
fn a_normal_wrong_argument_is_still_shown() {
    let sandbox = Sandbox::new();

    for (args, code, expected) in [
        (
            vec!["db", "backup", "extra-argument"],
            2,
            "error: unexpected argument 'extra-argument' found",
        ),
        (
            vec!["db", "backup", "--no-such-flag"],
            2,
            "error: unexpected argument '--no-such-flag' found",
        ),
        (
            vec!["serve", "--port", "not-a-port"],
            2,
            "error: invalid value 'not-a-port' for '--port",
        ),
        (
            vec!["no-such-command"],
            2,
            "error: unrecognized subcommand 'no-such-command'",
        ),
        (
            vec!["db", "restore", "no-such-backup.sql.gz"],
            65,
            "error: data error: failed to open backup `no-such-backup.sql.gz`",
        ),
        // A URL of another kind is not a database connection string.
        (
            vec!["db", "backup", "https://example.invalid/a?b=c"],
            2,
            "error: unexpected argument 'https://example.invalid/a?b=c' found",
        ),
    ] {
        let mut cmd = sandbox.anseo();
        cmd.args(&args)
            .env("DATABASE_URL", "postgres://anseo@127.0.0.1:1/none");
        let run = Finished::of(cmd);
        assert_eq!(run.code, Some(code), "{}", run.describe());
        assert!(run.stderr.contains(expected), "{}", run.describe());
    }
}
