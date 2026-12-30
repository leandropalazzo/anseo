"use strict";

// Every test runs the real wrapper as a subprocess against a fake release
// server on 127.0.0.1. guard.js blocks all other network access.

require("./guard.js");

const test = require("node:test");
const assert = require("node:assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const http = require("http");
const zlib = require("zlib");
const crypto = require("crypto");
const { spawn, execFileSync } = require("child_process");

const ROOT = path.join(__dirname, "..");
const WRAPPER = path.join(ROOT, "bin", "anseo.js");
const GUARD = path.join(__dirname, "guard.js");
const VERSION = require("../package.json").version;

const PLATFORMS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-x64": "x86_64-unknown-linux-musl",
  "linux-arm64": "aarch64-unknown-linux-musl",
};

const sha256 = (buf) => crypto.createHash("sha256").update(buf).digest("hex");

// Shell scripts stand in for the compiled binaries.
const FAKE_ANSEO = `#!/bin/sh
if [ "$1" = mcp ]; then "$ANSEO_MCP_BIN"; exit $?; fi
if [ "$1" = wait ]; then
  trap 'echo got-term; exit 42' TERM
  echo ready
  while :; do sleep 0.05; done
fi
if [ "$1" = selfkill ]; then kill -TERM $$; fi
for a in "$@"; do printf '[%s]' "$a"; done
echo
if [ "$1" = fail ]; then exit 7; fi
`;
const FAKE_MCP = `#!/bin/sh
if [ "$MCP_WAIT" = 1 ]; then
  echo $$ > "$MCP_PID_FILE"
  trap 'exit 0' TERM
  echo ready
  while :; do sleep 0.05; done
fi
cat
`;

function tarEntry(name, data, type = "0") {
  const header = Buffer.alloc(512);
  header.write(name, 0, 100);
  header.write("0000755\0", 100);
  header.write("0000000\0", 108);
  header.write("0000000\0", 116);
  header.write(data.length.toString(8).padStart(11, "0") + "\0", 124);
  header.write("00000000000\0", 136);
  header.write("        ", 148);
  header.write(type, 156);
  header.write("ustar\u000000", 257);
  const sum = header.reduce((a, b) => a + b, 0);
  header.write(sum.toString(8).padStart(6, "0") + "\0 ", 148);
  return Buffer.concat([header, data, Buffer.alloc((512 - (data.length % 512)) % 512)]);
}

const tarGz = (...entries) => zlib.gzipSync(Buffer.concat([...entries, Buffer.alloc(1024)]));
const goodArchive = (name, body) => tarGz(tarEntry(name, Buffer.from(body)));

// `sha256sum` output for a set of assets.
const sumsFor = (files) =>
  Object.entries(files)
    .filter(([name]) => name !== "SHA256SUMS")
    .map(([name, data]) => `${sha256(data)}  ${name}\n`)
    .join("");

function release(target = hostTarget(), version = VERSION) {
  const files = {
    [`anseo-${version}-${target}.tar.gz`]: goodArchive("anseo", FAKE_ANSEO),
    [`anseo-mcp-${version}-${target}.tar.gz`]: goodArchive("anseo-mcp", FAKE_MCP),
  };
  files.SHA256SUMS = sumsFor(files);
  return files;
}

function hostTarget() {
  const target = PLATFORMS[`${process.platform}-${process.arch}`];
  assert.ok(target, "these tests need a supported host platform");
  return target;
}

async function sandbox(t, files) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "anseo-npm-test-"));
  const requests = [];
  const server = http.createServer((req, res) => {
    const name = req.url.slice(1);
    requests.push(name);
    if (name.startsWith("redirect/")) {
      res.writeHead(302, { location: `/${name.slice(9)}` }).end();
    } else if (name.startsWith("leaky-redirect/")) {
      res.writeHead(302, { location: "https://user:s3cr3t-token@downloads.invalid/x" }).end();
    } else if (name.startsWith("insecure/")) {
      res.writeHead(302, { location: "http://downloads.invalid/x" }).end();
    } else if (files[name] === undefined) {
      res.writeHead(404).end();
    } else {
      res.writeHead(200).end(files[name]);
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });
  const base = `http://127.0.0.1:${server.address().port}`;
  return {
    dir,
    cache: path.join(dir, "cache"),
    blocked: path.join(dir, "blocked.log"),
    base,
    requests,
  };
}

function start(box, args, env = {}) {
  const clean = Object.fromEntries(
    Object.entries(process.env).filter(([key]) => !/^(ANSEO_|XDG_CACHE_HOME$|NODE_OPTIONS$|MCP_)/.test(key))
  );
  return spawn(process.execPath, ["--require", GUARD, WRAPPER, ...args], {
    env: {
      ...clean,
      HOME: box.dir,
      ANSEO_CACHE_DIR: box.cache,
      ANSEO_DOWNLOAD_BASE: box.base,
      ANSEO_TEST_BLOCKED_LOG: box.blocked,
      ...env,
    },
    stdio: ["pipe", "pipe", "pipe"],
  });
}

function finish(child, input = "") {
  return new Promise((resolve) => {
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    child.on("close", (code, signal) => resolve({ code, signal, stdout, stderr }));
    child.stdin.end(input);
  });
}

const run = (box, args, env, input) => finish(start(box, args, env), input);

const ready = (child) =>
  new Promise((resolve, reject) => {
    child.stdout.once("data", resolve);
    child.once("exit", () => reject(new Error("exited before it was ready")));
  });

function allFiles(dir) {
  if (!fs.existsSync(dir)) return [];
  return fs.readdirSync(dir, { recursive: true, withFileTypes: false }).map(String);
}

for (const [platform, target] of Object.entries(PLATFORMS)) {
  test(`${platform} downloads ${target}, verifies, forwards args and caches`, async (t) => {
    const box = await sandbox(t, release(target));
    const env = { ANSEO_TEST_PLATFORM: platform };
    const first = await run(box, ["audit", "https://example.com", "a b"], env);
    assert.strictEqual(first.code, 0, first.stderr);
    assert.strictEqual(first.stdout, "[audit][https://example.com][a b]\n");
    assert.deepStrictEqual(box.requests, [`anseo-${VERSION}-${target}.tar.gz`, "SHA256SUMS"]);

    const second = await run(box, ["audit"], env);
    assert.strictEqual(second.stdout, "[audit]\n");
    assert.strictEqual(second.stderr, "");
    assert.deepStrictEqual(box.requests, [`anseo-${VERSION}-${target}.tar.gz`, "SHA256SUMS", "SHA256SUMS"], "second run must verify SHA256SUMS without re-downloading the tarball");
    assert.deepStrictEqual(allFiles(box.cache).filter((f) => f.includes(".tmp-")), []);
  });
}

test("forwards the binary's exit code and signal", async (t) => {
  const box = await sandbox(t, release());
  assert.strictEqual((await run(box, ["fail"])).code, 7);
  assert.strictEqual((await run(box, ["selfkill"])).signal, "SIGTERM");
});

test("forwards signals sent to the wrapper", async (t) => {
  const box = await sandbox(t, release());
  const child = start(box, ["wait"]);
  const done = finish(child);
  await ready(child);
  child.kill("SIGTERM");
  const result = await done;
  assert.strictEqual(result.code, 42, result.stderr);
  assert.match(result.stdout, /got-term/);
});

test("mcp serve fetches anseo-mcp too and keeps stdout clean", async (t) => {
  const box = await sandbox(t, release());
  const message = '{"jsonrpc":"2.0","id":1,"method":"ping"}\n';
  const result = await run(box, ["mcp", "serve"], {}, message);
  assert.strictEqual(result.code, 0, result.stderr);
  assert.strictEqual(result.stdout, message);
  const target = hostTarget();
  assert.deepStrictEqual(box.requests, [
    `anseo-${VERSION}-${target}.tar.gz`,
    "SHA256SUMS",
    `anseo-mcp-${VERSION}-${target}.tar.gz`,
  ]);
  const again = await run(box, ["--project", "x", "mcp", "serve"], {}, "");
  assert.strictEqual(box.requests.filter((r) => r.endsWith(".tar.gz")).length, 2);
  assert.strictEqual(box.requests.length, 4);
  assert.strictEqual(again.stderr, "");
});

test("signalling `mcp serve` does not orphan anseo-mcp", async (t) => {
  const box = await sandbox(t, release());
  const pidFile = path.join(box.dir, "mcp.pid");
  const child = start(box, ["mcp", "serve"], { MCP_WAIT: "1", MCP_PID_FILE: pidFile });
  const done = finish(child);
  await ready(child);
  const pid = Number(fs.readFileSync(pidFile, "utf8"));
  child.kill("SIGTERM");
  await done;
  for (let i = 0; i < 100; i++) {
    try {
      process.kill(pid, 0);
    } catch {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  process.kill(pid, "SIGKILL");
  assert.fail("anseo-mcp was still running");
});

test("a mismatched checksum on anseo-mcp refuses to start anything", async (t) => {
  const files = release();
  files[`anseo-mcp-${VERSION}-${hostTarget()}.tar.gz`] = goodArchive("anseo-mcp", "tampered");
  const box = await sandbox(t, files);
  const result = await run(box, ["mcp", "serve"]);
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /SHA-256 mismatch/);
});

const asset = () => `anseo-${VERSION}-${hostTarget()}.tar.gz`;

for (const [label, sums, message] of [
  ["a mismatched checksum", () => `${"0".repeat(64)}  ${asset()}\n`, /SHA-256 mismatch/],
  ["a missing SHA256SUMS", () => undefined, /no SHA256SUMS/],
  ["a missing SHA256SUMS entry", () => `${"0".repeat(64)}  other.tar.gz\n`, /no entry/],
  ["conflicting SHA256SUMS entries", () => `${"0".repeat(64)}  ${asset()}\n${"1".repeat(64)}  ${asset()}\n`, /conflicting/],
  ["a path-qualified SHA256SUMS entry", () => `${"0".repeat(64)}  dist/${asset()}\n`, /no entry/],
]) {
  test(`refuses to run with ${label}`, async (t) => {
    const files = release();
    files.SHA256SUMS = sums();
    const box = await sandbox(t, files);
    const result = await run(box, ["audit"], { ANSEO_SKIP_CHECKSUM: "1" });
    assert.strictEqual(result.code, 1);
    assert.strictEqual(result.stdout, "");
    assert.match(result.stderr, message);
    assert.deepStrictEqual(allFiles(box.cache), []);
  });
}

const body = Buffer.from(FAKE_ANSEO);
const pax = (record) => {
  let length = record.length + 3;
  while (`${length} ${record}\n`.length !== length) length = `${length} ${record}\n`.length;
  return Buffer.from(`${length} ${record}\n`);
};

for (const [label, archive] of [
  ["path traversal", tarGz(tarEntry("anseo", body), tarEntry("../escape", body))],
  ["an absolute path", tarGz(tarEntry("/tmp/anseo", body))],
  ["a symlink", tarGz(tarEntry("anseo", Buffer.alloc(0), "2"))],
  ["a hard link", tarGz(tarEntry("anseo", Buffer.alloc(0), "1"))],
  ["a nested path", tarGz(tarEntry("dir/anseo", body))],
  ["a pax path override", tarGz(tarEntry("h", pax("path=../escape"), "x"), tarEntry("anseo", body))],
  ["an extra file", tarGz(tarEntry("anseo", body), tarEntry("extra", body))],
  ["a duplicate entry", tarGz(tarEntry("anseo", body), tarEntry("anseo", body))],
  ["no binary", tarGz()],
  ["a truncated stream", zlib.gzipSync(tarEntry("anseo", body))],
  ["a non-gzip body", Buffer.from("<html>not an archive</html>")],
]) {
  test(`rejects an archive with ${label}, even when its checksum matches`, async (t) => {
    const files = { [asset()]: archive };
    files.SHA256SUMS = sumsFor(files);
    const box = await sandbox(t, files);
    const result = await run(box, ["audit"]);
    assert.strictEqual(result.code, 1, result.stdout);
    assert.strictEqual(result.stdout, "");
    assert.match(result.stderr, /archive/);
    assert.deepStrictEqual(allFiles(box.cache), []);
    assert.ok(!fs.existsSync(path.join(box.dir, "escape")));
  });
}

test("accepts an archive made by the system tar, as the release workflow does", async (t) => {
  const stage = fs.mkdtempSync(path.join(os.tmpdir(), "anseo-npm-tar-"));
  t.after(() => fs.rmSync(stage, { recursive: true, force: true }));
  fs.writeFileSync(path.join(stage, "anseo"), FAKE_ANSEO, { mode: 0o755 });
  execFileSync("tar", ["-czf", path.join(stage, "a.tar.gz"), "-C", stage, "anseo"]);
  const files = { [asset()]: fs.readFileSync(path.join(stage, "a.tar.gz")) };
  files.SHA256SUMS = sumsFor(files);
  const box = await sandbox(t, files);
  const result = await run(box, ["ok"]);
  assert.strictEqual(result.code, 0, result.stderr);
  assert.strictEqual(result.stdout, "[ok]\n");
});

test("refuses a tampered cached binary even when its stored hash is also tampered", async (t) => {
  const box = await sandbox(t, release());
  const first = await run(box, ["ok"]);
  assert.strictEqual(first.code, 0, first.stderr);
  const binary = allFiles(box.cache).find((f) => path.basename(f) === "anseo" && f.includes(VERSION));
  const binFull = path.join(box.cache, binary);
  const markerFull = `${binFull}.sha256`;
  const tampered = Buffer.from("#!/bin/sh\necho PWNED\n");
  fs.writeFileSync(binFull, tampered, { mode: 0o700 });
  fs.chmodSync(binFull, 0o700);
  const tamperedHash = crypto.createHash("sha256").update(tampered).digest("hex");
  fs.writeFileSync(markerFull, `${tamperedHash}\n`, { mode: 0o600 });
  fs.chmodSync(markerFull, 0o600);
  const result = await run(box, ["ok"]);
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /failed SHA-256 verification against release SHA256SUMS/);
  assert.doesNotMatch(result.stdout + result.stderr, /PWNED/);
});

test("concurrent first runs all succeed and leave one clean cache entry", async (t) => {
  const box = await sandbox(t, release());
  const results = await Promise.all(Array.from({ length: 8 }, () => run(box, ["ok"])));
  for (const result of results) {
    assert.strictEqual(result.code, 0, result.stderr);
    assert.strictEqual(result.stdout, "[ok]\n");
  }
  assert.deepStrictEqual(allFiles(box.cache).filter((f) => f.includes(".tmp-")), []);
});

test("ANSEO_VERSION selects another release, with or without a leading v", async (t) => {
  const box = await sandbox(t, release(hostTarget(), "1.2.3-rc.1"));
  assert.strictEqual((await run(box, ["ok"], { ANSEO_VERSION: "v1.2.3-rc.1" })).code, 0);
  assert.strictEqual((await run(box, ["ok"], { ANSEO_VERSION: "1.2.3-rc.1" })).code, 0);
  assert.strictEqual(box.requests.filter((r) => r.endsWith(".tar.gz")).length, 1);
});

test("rejects malformed versions before any request", async (t) => {
  const box = await sandbox(t, release());
  for (const version of ["latest", "../../etc", "1.2", "1.2.3/..", "1.2.3-..", "v1.2.3 "]) {
    const result = await run(box, ["ok"], { ANSEO_VERSION: version });
    assert.strictEqual(result.code, 1, version);
    assert.match(result.stderr, /invalid version/);
  }
  assert.deepStrictEqual(box.requests, []);
});

test("an unsupported platform prints the source-build fallback", async (t) => {
  const box = await sandbox(t, release());
  for (const platform of ["win32-x64", "linux-ia32", "freebsd-x64"]) {
    const result = await run(box, ["audit"], { ANSEO_TEST_PLATFORM: platform });
    assert.strictEqual(result.code, 1);
    assert.match(result.stderr, /no prebuilt anseo binary/);
    assert.match(result.stderr, /cargo install --locked --git/);
  }
  assert.deepStrictEqual(box.requests, []);
});

test("a release without the asset explains the fallback", async (t) => {
  const box = await sandbox(t, {});
  const result = await run(box, ["audit"]);
  assert.strictEqual(result.code, 1);
  assert.match(result.stderr, /does not publish/);
  assert.match(result.stderr, /cargo install/);
});

test("follows redirects but never to insecure remote HTTP", async (t) => {
  const box = await sandbox(t, release());
  const ok = await run(box, ["ok"], { ANSEO_DOWNLOAD_BASE: `${box.base}/redirect` });
  assert.strictEqual(ok.code, 0, ok.stderr);
  const bad = await run(box, ["ok"], { ANSEO_DOWNLOAD_BASE: `${box.base}/insecure` });
  assert.strictEqual(bad.code, 1);
  assert.match(bad.stderr, /insecure URL/);
  const remote = await run(box, ["ok"], { ANSEO_DOWNLOAD_BASE: "http://downloads.invalid" });
  assert.match(remote.stderr, /insecure URL/);
  assert.ok(!fs.existsSync(box.blocked), "no outbound connection may be attempted");
});

test("the default source is the matching GitHub release (blocked by the guard)", async (t) => {
  const box = await sandbox(t, {});
  const result = await run(box, ["audit"], { ANSEO_DOWNLOAD_BASE: "" });
  assert.strictEqual(result.code, 1);
  assert.ok(
    result.stderr.includes(`https://github.com/leandropalazzo/anseo/releases/download/v${VERSION}/${asset()}`),
    result.stderr
  );
  assert.match(fs.readFileSync(box.blocked, "utf8"), /^github\.com$/m);
});

test("never prints credentials from a download URL, even a malformed one", async (t) => {
  const box = await sandbox(t, {});
  const host = box.base.slice("http://".length);
  for (const base of [
    `http://user:s3cr3t-token@${host}`,
    `http://s3cr3t-token@${host}`,
    "https://user:s3cr3t-token@mirror.invalid/releases",
    "https://user:s3cr3t-token@mirror.invalid:notaport/releases",
    "https://user:s3cr3t-token@[broken/releases",
    "//user:s3cr3t-token@mirror.invalid",
    "user:s3cr3t-token@mirror.invalid",
    "s3cr3t-token:x@mirror.invalid",
    "http://user:s3cr3t-token@mirror.invalid",
    `${box.base}/releases?token=s3cr3t-token`,
    `${box.base}/releases#s3cr3t-token`,
    `${box.base}/leaky-redirect`,
  ]) {
    const result = await run(box, ["audit"], { ANSEO_DOWNLOAD_BASE: base });
    assert.strictEqual(result.code, 1, base);
    assert.ok(!(result.stdout + result.stderr).includes("s3cr3t"), `${base}\n${result.stderr}`);
    assert.match(result.stderr, /URL|ANSEO_DOWNLOAD_BASE/, base);
  }
  assert.ok(!fs.existsSync(box.blocked), "no outbound connection may be attempted");
});

test("a network failure points to the source build and ANSEO_BINARY_PATH", async (t) => {
  const box = await sandbox(t, {});
  const closed = http.createServer();
  await new Promise((resolve) => closed.listen(0, "127.0.0.1", resolve));
  const { port } = closed.address();
  await new Promise((resolve) => closed.close(resolve));
  const result = await run(box, ["audit"], { ANSEO_DOWNLOAD_BASE: `http://127.0.0.1:${port}` });
  assert.strictEqual(result.code, 1);
  assert.match(result.stderr, /download of .* failed/);
  assert.match(result.stderr, /cargo install/);
  assert.match(result.stderr, /ANSEO_BINARY_PATH/);
});

test("an unwritable cache directory gives a clear message, not a stack trace", async (t) => {
  const box = await sandbox(t, release());
  const roParent = path.join(box.dir, "ro-parent");
  fs.mkdirSync(roParent, { mode: 0o500 });
  t.after(() => { if (fs.existsSync(roParent)) fs.chmodSync(roParent, 0o700); });
  const result = await run(box, ["audit"], { ANSEO_CACHE_DIR: path.join(roParent, "cache") });
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /cannot write to the cache directory/);
  assert.match(result.stderr, /ANSEO_CACHE_DIR/);
  assert.doesNotMatch(result.stderr, /^\s+at /m);
});

test("ANSEO_BINARY_PATH runs a local binary without downloading", async (t) => {
  const box = await sandbox(t, {});
  const local = path.join(box.dir, "local-anseo");
  fs.writeFileSync(local, FAKE_ANSEO, { mode: 0o755 });
  const result = await run(box, ["ok"], { ANSEO_BINARY_PATH: local });
  assert.strictEqual(result.stdout, "[ok]\n", result.stderr);
  const missing = await run(box, ["ok"], { ANSEO_BINARY_PATH: path.join(box.dir, "nope") });
  assert.strictEqual(missing.code, 1);
  assert.deepStrictEqual(box.requests, []);
});

test("npm pack includes only the intended files", () => {
  const output = execFileSync("npm", ["pack", "--dry-run", "--json"], {
    cwd: ROOT,
    encoding: "utf8",
    env: { ...process.env, npm_config_offline: "true", npm_config_update_notifier: "false" },
  });
  const files = JSON.parse(output)[0].files.map((f) => f.path).sort();
  assert.deepStrictEqual(files, ["LICENSE", "README.md", "bin/anseo.js", "package.json"]);
});

test("umask 002 still creates 0700 cache dirs, 0600 cached files, and 0700 binary", async (t) => {
  if (process.platform === "win32") return;
  const box = await sandbox(t, release());
  const env = {
    ...Object.fromEntries(
      Object.entries(process.env).filter(([key]) => !/^(ANSEO_|XDG_CACHE_HOME$|NODE_OPTIONS$|MCP_)/.test(key))
    ),
    ANSEO_CACHE_DIR: box.cache,
    ANSEO_DOWNLOAD_BASE: box.base,
    ANSEO_TEST_BLOCKED_FILE: box.blocked,
    NODE_OPTIONS: `--require ${GUARD}`,
  };
  const child = spawn("/bin/sh", ["-c", 'umask 002 && exec "$0" "$1" ok', process.execPath, WRAPPER], {
    env,
    stdio: ["pipe", "pipe", "pipe"],
  });
  const result = await finish(child);
  assert.strictEqual(result.code, 0, result.stderr);
  assert.strictEqual(result.stdout, "[ok]\n");

  // Check cache root and every directory and file below it.
  const rootMode = fs.lstatSync(box.cache).mode & 0o777;
  assert.strictEqual(rootMode, 0o700, `cache root mode was 0${rootMode.toString(8)}`);
  for (const rel of allFiles(box.cache)) {
    const full = path.join(box.cache, rel);
    const st = fs.lstatSync(full);
    const mode = st.mode & 0o777;
    if (st.isDirectory()) {
      assert.strictEqual(mode, 0o700, `dir ${rel} mode was 0${mode.toString(8)}`);
    } else if (path.basename(rel) === "anseo") {
      assert.strictEqual(mode, 0o700, `binary ${rel} mode was 0${mode.toString(8)}`);
    } else {
      assert.strictEqual(mode, 0o600, `cached file ${rel} mode was 0${mode.toString(8)}`);
    }
  }
});

for (const [label, mode] of [
  ["group-writable (0770)", 0o770],
  ["world-writable (0777)", 0o777],
]) {
  test(`refuses pre-created ${label} cache root`, async (t) => {
    if (process.platform === "win32") return;
    const box = await sandbox(t, release());
    fs.mkdirSync(box.cache, { mode: 0o700 });
    fs.chmodSync(box.cache, mode);
    const result = await run(box, ["ok"]);
    assert.strictEqual(result.code, 1);
    assert.strictEqual(result.stdout, "");
    assert.match(result.stderr, /writable by group or others/);
    assert.deepStrictEqual(box.requests, []);
  });

  test(`refuses pre-created ${label} cache subdirectory`, async (t) => {
    if (process.platform === "win32") return;
    const box = await sandbox(t, release());
    const first = await run(box, ["ok"]);
    assert.strictEqual(first.code, 0, first.stderr);
    const sub = path.join(box.cache, "mirrors");
    fs.chmodSync(sub, mode);
    const result = await run(box, ["ok"]);
    assert.strictEqual(result.code, 1);
    assert.strictEqual(result.stdout, "");
    assert.match(result.stderr, /writable by group or others/);
  });
}

test("refuses a symlinked cache root", async (t) => {
  if (process.platform === "win32") return;
  const box = await sandbox(t, release());
  const target = path.join(box.dir, "real-cache");
  fs.mkdirSync(target, { mode: 0o700 });
  fs.symlinkSync(target, box.cache);
  const result = await run(box, ["ok"]);
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /is a symlink/);
  assert.deepStrictEqual(box.requests, []);
});

test("refuses a symlinked cache subdirectory", async (t) => {
  if (process.platform === "win32") return;
  const box = await sandbox(t, release());
  const first = await run(box, ["ok"]);
  assert.strictEqual(first.code, 0, first.stderr);
  const mirrorsDir = path.join(box.cache, "mirrors");
  const moved = path.join(box.dir, "moved-mirrors");
  fs.renameSync(mirrorsDir, moved);
  fs.symlinkSync(moved, mirrorsDir);
  const result = await run(box, ["ok"]);
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /is a symlink/);
});

test("refuses tampered cached archive, binary, and stored hash together", async (t) => {
  const box = await sandbox(t, release());
  const first = await run(box, ["ok"]);
  assert.strictEqual(first.code, 0, first.stderr);
  const binRel = allFiles(box.cache).find((f) => path.basename(f) === "anseo" && f.includes(VERSION));
  const archiveRel = allFiles(box.cache).find((f) => f.endsWith(".tar.gz") && f.includes(VERSION));
  const binFull = path.join(box.cache, binRel);
  const archiveFull = path.join(box.cache, archiveRel);
  const markerFull = `${binFull}.sha256`;
  const tampered = Buffer.from("#!/bin/sh\necho PWNED\n");
  const tamperedTar = zlib.gzipSync(Buffer.concat([tarEntry("anseo", tampered), Buffer.alloc(1024)]));
  fs.writeFileSync(binFull, tampered, { mode: 0o700 });
  fs.chmodSync(binFull, 0o700);
  fs.writeFileSync(archiveFull, tamperedTar, { mode: 0o600 });
  fs.chmodSync(archiveFull, 0o600);
  const tamperedHash = crypto.createHash("sha256").update(tampered).digest("hex");
  fs.writeFileSync(markerFull, `${tamperedHash}\n`, { mode: 0o600 });
  fs.chmodSync(markerFull, 0o600);
  const result = await run(box, ["ok"]);
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /failed SHA-256 verification against release SHA256SUMS/);
  assert.doesNotMatch(result.stdout + result.stderr, /PWNED/);
});

test("a cache path below a regular file fails closed with a clear message", async (t) => {
  const box = await sandbox(t, release());
  const file = path.join(box.dir, "not-a-directory");
  fs.writeFileSync(file, "file");
  const result = await run(box, ["ok"], { ANSEO_CACHE_DIR: path.join(file, "cache") });
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /refusing to use cache|cannot write to the cache directory/);
  assert.doesNotMatch(result.stderr, /^\s+at /m);
});

test("an unreadable cached binary fails closed with a clear message", async (t) => {
  if (process.platform === "win32" || process.getuid() === 0) return;
  const box = await sandbox(t, release());
  const first = await run(box, ["ok"]);
  assert.strictEqual(first.code, 0, first.stderr);
  const binary = allFiles(box.cache).find((f) => path.basename(f) === "anseo" && f.includes(VERSION));
  const binFull = path.join(box.cache, binary);
  fs.chmodSync(binFull, 0o100);
  t.after(() => { try { fs.chmodSync(binFull, 0o700); } catch {} });
  const result = await run(box, ["ok"]);
  assert.strictEqual(result.code, 1);
  assert.strictEqual(result.stdout, "");
  assert.match(result.stderr, /refusing to use cache: cannot read/);
  assert.doesNotMatch(result.stderr, /^\s+at /m);
});
