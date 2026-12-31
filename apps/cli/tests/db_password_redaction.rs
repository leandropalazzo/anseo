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

    /// An `anseo` process that sees only this sandbox and no `DATABASE_URL`.
    fn anseo(&self) -> Command {
        let mut cmd = Command::cargo_bin("anseo").expect("anseo binary built");
        cmd.current_dir(self.project.path())
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env(anseo_core::secret_store::DISABLE_KEYRING_ENV, "1")
            .env_remove("DATABASE_URL");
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

    /// The password is in neither stream, and the process did not panic.
    fn assert_no_password(&self, what: &str) {
        for stream in [&self.stdout, &self.stderr] {
            assert!(
                !stream.contains(MARKER_STEM),
                "`{what}` printed the database password\n{}",
                self.describe()
            );
        }
        assert!(
            !self.stderr.contains("panicked"),
            "`{what}` panicked\n{}",
            self.describe()
        );
    }

    /// The command failed in the normal way: an `error:` line and one of the
    /// CLI's own exit codes (64 = configuration, 65 = data, 70 = internal).
    fn assert_failed_cleanly(&self, what: &str) {
        assert!(
            matches!(self.code, Some(64 | 65 | 70)),
            "`{what}` must fail with exit code 64, 65 or 70\n{}",
            self.describe()
        );
        assert!(
            self.stderr.contains("error: "),
            "`{what}` must report an error\n{}",
            self.describe()
        );
    }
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

    for (index, args) in DATABASE_COMMANDS.iter().enumerate() {
        let what = args.join(" ");
        let sandbox = Sandbox::new();
        let marker = marker(&format!("table{index}"));

        let mut cmd = sandbox.anseo();
        cmd.args(*args).env("DATABASE_URL", server.url(&marker));
        let run = Finished::of(cmd);

        run.assert_no_password(&what);
        run.assert_failed_cleanly(&what);
        // The command really got as far as the database, and the server's own
        // message is still shown.
        assert!(
            run.stderr
                .contains("password authentication failed for user \"anseo\""),
            "`{what}` must fail at the database\n{}",
            run.describe()
        );
    }
}

/// The same commands with a URL where the database driver itself quotes a
/// piece of the password: an unencoded `?` in the password moves the rest of
/// the URL into the query, and the driver's error is `unknown value
/// "<rest of the password>@..." for ssl_mode`. The driver fails before it
/// opens a connection. Every command shows a fixed text in place of that
/// error.
#[test]
fn no_database_command_shows_a_driver_error_that_quotes_the_password() {
    for (index, args) in DATABASE_COMMANDS.iter().enumerate() {
        let what = args.join(" ");
        let sandbox = Sandbox::new();
        let marker = marker(&format!("driver{index}"));

        let mut cmd = sandbox.anseo();
        cmd.args(*args).env(
            "DATABASE_URL",
            format!("postgres://anseo:12?sslmode={marker}@127.0.0.1/none"),
        );
        let run = Finished::of(cmd);

        run.assert_no_password(&what);
        run.assert_failed_cleanly(&what);
        assert!(
            run.stderr
                .contains("the database URL could not be parsed, so the error details are hidden"),
            "`{what}` must say why it shows no details\n{}",
            run.describe()
        );
    }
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
