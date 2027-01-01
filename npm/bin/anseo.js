#!/usr/bin/env node
"use strict";

// anseo npm wrapper
//
// Downloads the prebuilt `anseo` CLI for this platform from the GitHub Release
// whose tag matches this package's version (package X.Y.Z -> release vX.Y.Z),
// verifies the archive against that release's SHA256SUMS, caches the binary and
// runs it with the user's arguments, forwarding its exit code and signals.
// Later runs reuse the cached binary, but first re-check it against the
// release SHA256SUMS (or a checksum pinned in package.json), so a cached run
// still needs network access unless the checksum is pinned.
// For `mcp serve` it also fetches `anseo-mcp` the same way.
//
// Release asset names and layout (must match .github/workflows/release.yml,
// .github/workflows/release-binaries.yml and scripts/install.sh):
//   <name>-<version>-<target>.tar.gz   containing the single file <name>
//   SHA256SUMS                         `sha256sum` output over the assets
//
// All wrapper messages go to stderr: stdout belongs to the binary (it is the
// JSON-RPC channel for `mcp serve`).
//
// Environment overrides:
//   ANSEO_VERSION        release version to download (e.g. 0.6.1 or v0.6.1)
//   ANSEO_CACHE_DIR      cache root (default: $XDG_CACHE_HOME/anseo or ~/.cache/anseo)
//   ANSEO_BINARY_PATH    run this local `anseo` binary instead of downloading
//   ANSEO_MCP_BIN        use this local `anseo-mcp` binary for `mcp serve`
//   ANSEO_DOWNLOAD_BASE  base URL holding the release assets (mirrors, tests)

const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const crypto = require("crypto");
const { spawn } = require("child_process");

const REPO = "leandropalazzo/anseo";
const pkg = require("../package.json");

const TARGETS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-x64": "x86_64-unknown-linux-musl",
  "linux-arm64": "aarch64-unknown-linux-musl",
};

const MAX_ARCHIVE_BYTES = 256 * 1024 * 1024;
const MAX_UNPACKED_BYTES = 512 * 1024 * 1024;
const MAX_SUMS_BYTES = 1024 * 1024;
const MAX_REDIRECTS = 10;
const DOWNLOAD_TIMEOUT_MS = 5 * 60 * 1000;
const STALE_TEMP_MS = 60 * 60 * 1000;
const FORWARDED_SIGNALS = ["SIGINT", "SIGTERM", "SIGHUP", "SIGQUIT"];

class WrapperError extends Error {}

function say(message) {
  process.stderr.write(`anseo (npm): ${message}\n`);
}

function releaseVersion() {
  const raw = process.env.ANSEO_VERSION || pkg.version;
  const match = /^v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?)$/.exec(raw);
  if (!match) {
    throw new WrapperError(`invalid version ${JSON.stringify(raw)}: expected X.Y.Z or vX.Y.Z.`);
  }
  return match[1];
}

function cacheRoot() {
  if (process.env.ANSEO_CACHE_DIR) return path.resolve(process.env.ANSEO_CACHE_DIR);
  // The XDG spec says relative values must be ignored.
  const xdg = process.env.XDG_CACHE_HOME;
  if (xdg && path.isAbsolute(xdg)) return path.join(xdg, "anseo");
  return path.join(os.homedir(), ".cache", "anseo");
}

function isLoopback(url) {
  return ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname);
}

// URLs can carry credentials or signed tokens, so none of these errors echo one.
function parseUrl(value) {
  try {
    return new URL(value);
  } catch {
    throw new WrapperError("invalid download URL: check ANSEO_DOWNLOAD_BASE.");
  }
}

function assertSafeUrl(url, allowLoopbackHttp) {
  if (url.username || url.password) {
    throw new WrapperError("refusing a download URL that contains a username or password.");
  }
  if (url.protocol === "https:") return;
  if (url.protocol === "http:" && allowLoopbackHttp && isLoopback(url)) return;
  throw new WrapperError("refusing to download over an insecure URL (https is required).");
}

// Where the assets come from, and the cache subtree for that source. Mirrors are
// kept apart so their files are never reused for the official release.
function releaseSource(version) {
  const custom = (process.env.ANSEO_DOWNLOAD_BASE || "").replace(/\/+$/, "");
  const root = cacheRoot();
  if (!custom) {
    return {
      base: `https://github.com/${REPO}/releases/download/v${version}`,
      root,
      cache: root,
      custom: false,
      loopback: false,
      help: platformHelp(version),
    };
  }
  const url = parseUrl(custom);
  assertSafeUrl(url, true);
  // Asset names are appended to the base, and errors print it.
  if (url.search || url.hash) {
    throw new WrapperError("ANSEO_DOWNLOAD_BASE must not contain a query string or fragment.");
  }
  const id = sha256(Buffer.from(custom)).slice(0, 16);
  return {
    base: custom,
    root,
    cache: path.join(root, "mirrors", id),
    custom: true,
    loopback: url.protocol === "http:",
    help: platformHelp(version),
  };
}

function platformHelp(version) {
  return [
    `Build from source instead (needs a Rust toolchain):`,
    `  cargo install --locked --git https://github.com/${REPO} anseo-cli --bin anseo`,
    `  cargo install --locked --git https://github.com/${REPO} anseo-mcp --bin anseo-mcp   # for \`mcp serve\``,
    `Releases: https://github.com/${REPO}/releases`,
    `Then set ANSEO_BINARY_PATH to the built binary, or run it directly (wanted version: ${version}).`,
  ].join("\n");
}

function sha256(buf) {
  return crypto.createHash("sha256").update(buf).digest("hex");
}

// Returns the body, or null on 404. Redirects are followed by hand so that each
// hop is checked.
async function download(source, name, maxBytes) {
  let url = parseUrl(`${source.base}/${name}`);
  const signal = AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS);
  try {
    for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
      assertSafeUrl(url, source.loopback);
      const res = await fetch(url, {
        redirect: "manual",
        signal,
        headers: { "user-agent": `anseo-npm/${pkg.version}` },
      });
      if (res.status >= 300 && res.status < 400 && res.headers.get("location")) {
        if (res.body) await res.body.cancel();
        url = new URL(res.headers.get("location"), url);
        continue;
      }
      if (!res.ok) {
        if (res.body) await res.body.cancel();
        if (res.status === 404) return null;
        throw new WrapperError(`HTTP ${res.status} while downloading ${name}.`);
      }
      const chunks = [];
      let size = 0;
      for await (const chunk of res.body) {
        size += chunk.length;
        if (size > maxBytes) throw new WrapperError(`${name} is larger than ${maxBytes} bytes; refusing it.`);
        chunks.push(chunk);
      }
      return Buffer.concat(chunks);
    }
    throw new WrapperError(`too many redirects while downloading ${name}.`);
  } catch (e) {
    const cause = e.cause && e.cause.message ? `: ${e.cause.message}` : "";
    const reason =
      e instanceof WrapperError ? e.message : `download of ${source.base}/${name} failed (${e.message}${cause}).`;
    throw new WrapperError(`${reason}\n${source.help}`);
  }
}

// Strict: the asset must be listed exactly once (or identically more than once).
function checksumFor(sums, asset) {
  const found = new Set();
  for (const line of sums.toString("utf8").split(/\r?\n/)) {
    const match = /^([0-9a-fA-F]{64}) [ *](.+)$/.exec(line);
    if (match && match[2] === asset) found.add(match[1].toLowerCase());
  }
  if (found.size === 0) throw new WrapperError(`SHA256SUMS has no entry for ${asset}. Refusing to run it.`);
  if (found.size > 1) throw new WrapperError(`SHA256SUMS has conflicting entries for ${asset}. Refusing to run it.`);
  return [...found][0];
}

function tarString(block, start, length) {
  const field = block.subarray(start, start + length);
  const end = field.indexOf(0);
  return field.toString("utf8", 0, end === -1 ? length : end);
}

function tarOctal(block, start, length) {
  const text = tarString(block, start, length).trim();
  if (!/^[0-7]+$/.test(text)) throw new WrapperError("corrupt release archive: bad tar header number.");
  return parseInt(text, 8);
}

function paxPath(data) {
  let offset = 0;
  let found = null;
  while (offset < data.length) {
    const space = data.indexOf(0x20, offset);
    const length = space === -1 ? NaN : Number(data.toString("ascii", offset, space));
    if (!Number.isInteger(length) || length <= 0 || offset + length > data.length) {
      throw new WrapperError("corrupt release archive: bad pax header.");
    }
    const record = data.toString("utf8", space + 1, offset + length - 1);
    if (record.startsWith("path=")) found = record.slice(5);
    if (record.startsWith("size=")) throw new WrapperError("unsupported release archive: pax size override.");
    offset += length;
  }
  return found;
}

// Returns the bytes of the single expected file in a .tar.gz. Nothing is written
// to disk here, and any entry other than that file is rejected (macOS `tar` may
// add an `._<name>` metadata entry, which is ignored).
function readBinaryFromArchive(archive, name) {
  let tar;
  try {
    tar = zlib.gunzipSync(archive, { maxOutputLength: MAX_UNPACKED_BYTES });
  } catch (e) {
    throw new WrapperError(`could not decompress the release archive: ${e.message}`);
  }

  let binary = null;
  let nextPath = null;
  let offset = 0;
  for (;;) {
    if (offset + 512 > tar.length) throw new WrapperError("corrupt release archive: truncated.");
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;

    let sum = 0;
    for (let i = 0; i < 512; i++) sum += i >= 148 && i < 156 ? 0x20 : header[i];
    if (sum !== tarOctal(header, 148, 8)) throw new WrapperError("corrupt release archive: bad tar checksum.");

    const size = tarOctal(header, 124, 12);
    const type = String.fromCharCode(header[156]);
    const start = offset + 512;
    if (start + size > tar.length) throw new WrapperError("corrupt release archive: truncated entry.");
    const data = tar.subarray(start, start + size);
    offset = start + Math.ceil(size / 512) * 512;

    if (type === "x") {
      nextPath = paxPath(data);
      continue;
    }
    if (type === "g") {
      if (paxPath(data) !== null) throw new WrapperError("unsupported release archive: global pax path.");
      continue;
    }

    const prefix = header.toString("latin1", 257, 263) === "ustar\0" ? tarString(header, 345, 155) : "";
    const shortName = tarString(header, 0, 100);
    const entry = (nextPath ?? (prefix ? `${prefix}/${shortName}` : shortName)).replace(/^\.\//, "");
    nextPath = null;

    const isFile = type === "0" || type === "\0";
    if (isFile && entry === `._${name}`) continue;
    if (!isFile || entry !== name) {
      throw new WrapperError(`unsafe or unexpected entry in release archive: ${JSON.stringify(entry)}.`);
    }
    if (binary) throw new WrapperError(`release archive contains ${name} more than once.`);
    binary = data;
  }
  if (!binary || binary.length === 0) throw new WrapperError(`release archive does not contain ${name}.`);
  return binary;
}

function readCacheFile(filePath) {
  try {
    return fs.readFileSync(filePath);
  } catch (e) {
    throw new WrapperError(
      `refusing to use cache: cannot read ${filePath} (${(e && e.code) || (e && e.message) || e}). ` +
        "Remove that file or set ANSEO_CACHE_DIR to a private directory owned by the current user."
    );
  }
}

function lstatOrNull(filePath) {
  try {
    return fs.lstatSync(filePath);
  } catch (e) {
    if (e && e.code === "ENOENT") return null;
    throw new WrapperError(
      `refusing to use cache: cannot inspect ${filePath} (${(e && e.code) || (e && e.message) || e}). ` +
        "Set ANSEO_CACHE_DIR to a private directory owned by the current user."
    );
  }
}

function currentUid() {
  return typeof process.getuid === "function" ? process.getuid() : null;
}

function dirChain(root, targetDir) {
  const resolvedRoot = path.resolve(root);
  const resolvedTarget = path.resolve(targetDir);
  const rel = path.relative(resolvedRoot, resolvedTarget);
  if (rel.startsWith("..") || path.isAbsolute(rel)) {
    throw new WrapperError(`refusing to use cache: ${resolvedTarget} escapes cache root ${resolvedRoot}.`);
  }
  const chain = [resolvedRoot];
  if (rel) {
    let cur = resolvedRoot;
    for (const part of rel.split(path.sep)) {
      if (!part || part === ".") continue;
      cur = path.join(cur, part);
      chain.push(cur);
    }
  }
  return chain;
}

function assertSafeDirStat(dirPath, st) {
  if (st.isSymbolicLink()) {
    throw new WrapperError(`refusing to use cache: ${dirPath} is a symlink.`);
  }
  if (!st.isDirectory()) {
    throw new WrapperError(`refusing to use cache: ${dirPath} is not a directory.`);
  }
  const uid = currentUid();
  if (uid !== null && st.uid !== uid) {
    throw new WrapperError(`refusing to use cache: ${dirPath} is not owned by the current user.`);
  }
  if ((st.mode & 0o022) !== 0) {
    const mode = (st.mode & 0o777).toString(8).padStart(4, "0");
    throw new WrapperError(
      `refusing to use cache: ${dirPath} is writable by group or others (mode ${mode}); expected 0700.`
    );
  }
}

function assertSafeFileStat(filePath, st) {
  if (st.isSymbolicLink()) {
    throw new WrapperError(`refusing to use cache: ${filePath} is a symlink.`);
  }
  if (!st.isFile()) {
    throw new WrapperError(`refusing to use cache: ${filePath} is not a regular file.`);
  }
  const uid = currentUid();
  if (uid !== null && st.uid !== uid) {
    throw new WrapperError(`refusing to use cache: ${filePath} is not owned by the current user.`);
  }
  if ((st.mode & 0o022) !== 0) {
    const mode = (st.mode & 0o777).toString(8).padStart(4, "0");
    throw new WrapperError(
      `refusing to use cache: ${filePath} is writable by group or others (mode ${mode}).`
    );
  }
}

// Before each use on POSIX, lstat the cache root and every directory below it.
// Fails closed if any segment is a symlink, wrong owner, or group/other writable.
function assertSafeCachePath(root, targetDir) {
  if (process.platform === "win32") return;
  for (const dirPath of dirChain(root, targetDir)) {
    const st = lstatOrNull(dirPath);
    if (!st) break;
    assertSafeDirStat(dirPath, st);
  }
}

function assertSafeCachedFile(filePath) {
  if (process.platform === "win32") return;
  const st = lstatOrNull(filePath);
  if (!st) return;
  assertSafeFileStat(filePath, st);
}

// Create the cache root and every directory below it with mode 0700 and explicit
// chmod 0700 regardless of umask. Pre-existing directories are never loosened or
// silently fixed: if any existing segment is unsafe, fail closed.
function ensurePrivateCacheDir(root, targetDir) {
  const chain = dirChain(root, targetDir);
  const parent = path.dirname(chain[0]);
  if (parent && parent !== chain[0] && !fs.existsSync(parent)) {
    fs.mkdirSync(parent, { recursive: true, mode: 0o700 });
  }
  for (const dirPath of chain) {
    const existing = lstatOrNull(dirPath);
    if (existing) {
      assertSafeDirStat(dirPath, existing);
      continue;
    }
    let created = false;
    const prevUmask = typeof process.umask === "function" ? process.umask(0o077) : null;
    try {
      fs.mkdirSync(dirPath, { mode: 0o700 });
      created = true;
    } catch (e) {
      if (!e || e.code !== "EEXIST") throw e;
    } finally {
      if (prevUmask !== null) process.umask(prevUmask);
    }
    const st = fs.lstatSync(dirPath);
    if (created && !st.isSymbolicLink() && st.isDirectory()) {
      fs.chmodSync(dirPath, 0o700);
    }
    assertSafeDirStat(dirPath, fs.lstatSync(dirPath));
  }
}

function removeStaleTemps(dir) {
  for (const entry of fs.readdirSync(dir)) {
    if (!entry.startsWith(".tmp-")) continue;
    const file = path.join(dir, entry);
    try {
      const st = fs.lstatSync(file);
      if (st.isFile() && Date.now() - st.mtimeMs > STALE_TEMP_MS) fs.rmSync(file, { force: true });
    } catch {
      // Another process removed or renamed it.
    }
  }
}

// Write to a unique temporary file with restrictive permissions, then rename over
// the destination. Readers see either the old complete file or the new complete
// file, so concurrent installs need no lock.
function writeAtomic(dest, data, mode) {
  const tmp = path.join(path.dirname(dest), `.tmp-${process.pid}-${crypto.randomBytes(8).toString("hex")}`);
  const prevUmask = typeof process.umask === "function" ? process.umask(0o077) : null;
  try {
    fs.writeFileSync(tmp, data, { mode, flag: "wx" });
    fs.chmodSync(tmp, mode);
    fs.renameSync(tmp, dest);
  } finally {
    if (prevUmask !== null) process.umask(prevUmask);
    fs.rmSync(tmp, { force: true });
  }
}

function pinnedArchiveChecksum(source, version, asset) {
  if (source.custom) return null;
  const table = pkg.anseoChecksums && pkg.anseoChecksums[version];
  const value = table && table[asset];
  return typeof value === "string" && /^[0-9a-fA-F]{64}$/.test(value) ? value.toLowerCase() : null;
}

function makeInstaller(version, target) {
  const source = releaseSource(version);
  const bypassCache = process.platform === "win32";
  const dir = bypassCache
    ? fs.mkdtempSync(path.join(os.tmpdir(), "anseo-bin-"))
    : path.join(source.cache, "bin", version, target);
  let sums = null;

  if (bypassCache) {
    process.once("exit", () => {
      try {
        fs.rmSync(dir, { recursive: true, force: true });
      } catch {
        // Best-effort cleanup on exit.
      }
    });
  }

  async function authoritativeArchiveChecksum(asset) {
    const pinned = pinnedArchiveChecksum(source, version, asset);
    if (pinned) return pinned;
    sums = sums || (await download(source, "SHA256SUMS", MAX_SUMS_BYTES));
    if (!sums) {
      throw new WrapperError(`release v${version} has no SHA256SUMS, so ${asset} cannot be verified. Refusing to run it.`);
    }
    return checksumFor(sums, asset);
  }

  return async function install(name) {
    const asset = `${name}-${version}-${target}.tar.gz`;
    const binPath = path.join(dir, name);
    const archivePath = path.join(dir, asset);
    const markerPath = `${binPath}.sha256`;

    if (!bypassCache) {
      assertSafeCachePath(source.root, dir);
      const binStat = lstatOrNull(binPath);
      if (binStat) {
        assertSafeFileStat(binPath, binStat);
        assertSafeCachedFile(markerPath);
        const expectedArchiveSha = await authoritativeArchiveChecksum(asset);

        const archiveStat = lstatOrNull(archivePath);
        let expectedBinary;
        if (archiveStat) {
          assertSafeFileStat(archivePath, archiveStat);
          const cachedArchive = readCacheFile(archivePath);
          const actualArchiveSha = sha256(cachedArchive);
          if (actualArchiveSha !== expectedArchiveSha) {
            throw new WrapperError(
              `cached archive ${asset} failed SHA-256 verification against release SHA256SUMS ` +
                `(expected ${expectedArchiveSha}, got ${actualArchiveSha}). Refusing to run it.`
            );
          }
          expectedBinary = readBinaryFromArchive(cachedArchive, name);
        } else {
          say(`downloading ${asset} ...`);
          const archive = await download(source, asset, MAX_ARCHIVE_BYTES);
          if (!archive) {
            throw new WrapperError(
              `release v${version} does not publish ${asset}\n(looked at ${source.base}/${asset}).\n` +
                source.help
            );
          }
          const actualArchiveSha = sha256(archive);
          if (actualArchiveSha !== expectedArchiveSha) {
            throw new WrapperError(
              `SHA-256 mismatch for ${asset}: expected ${expectedArchiveSha}, got ${actualArchiveSha}. Refusing to run it.`
            );
          }
          expectedBinary = readBinaryFromArchive(archive, name);
          try {
            ensurePrivateCacheDir(source.root, dir);
            writeAtomic(archivePath, archive, 0o600);
          } catch (e) {
            if (e instanceof WrapperError) throw e;
            throw new WrapperError(
              `cannot write to the cache directory ${dir} (${e.code || e.message}). ` +
                "Set ANSEO_CACHE_DIR to a writable directory."
            );
          }
        }

        const cachedBinary = readCacheFile(binPath);
        if (sha256(cachedBinary) !== sha256(expectedBinary)) {
          throw new WrapperError(
            `cached binary ${name} failed SHA-256 verification against release SHA256SUMS. Refusing to run it.`
          );
        }
        try {
          fs.accessSync(binPath, fs.constants.X_OK);
        } catch {
          throw new WrapperError(`cached binary ${binPath} is not executable. Refusing to run it.`);
        }
        assertSafeCachePath(source.root, dir);
        assertSafeCachedFile(binPath);
        return binPath;
      }
    }

    say(`downloading ${asset} ...`);
    const archive = await download(source, asset, MAX_ARCHIVE_BYTES);
    if (!archive) {
      throw new WrapperError(
        `release v${version} does not publish ${asset}\n(looked at ${source.base}/${asset}).\n` +
          source.help
      );
    }
    const expected = await authoritativeArchiveChecksum(asset);
    const actual = sha256(archive);
    if (actual !== expected) {
      throw new WrapperError(`SHA-256 mismatch for ${asset}: expected ${expected}, got ${actual}. Refusing to run it.`);
    }

    const binary = readBinaryFromArchive(archive, name);
    try {
      if (!bypassCache) {
        ensurePrivateCacheDir(source.root, dir);
        removeStaleTemps(dir);
        writeAtomic(archivePath, archive, 0o600);
        writeAtomic(binPath, binary, 0o700);
        writeAtomic(markerPath, `${sha256(binary)}\n`, 0o600);
        assertSafeCachePath(source.root, dir);
        assertSafeCachedFile(binPath);
      } else {
        writeAtomic(binPath, binary, 0o700);
      }
    } catch (e) {
      if (e instanceof WrapperError) throw e;
      throw new WrapperError(
        `cannot write to the cache directory ${dir} (${e.code || e.message}). ` +
          "Set ANSEO_CACHE_DIR to a writable directory."
      );
    }
    return binPath;
  };
}

function localBinary(variable) {
  const file = path.resolve(process.env[variable]);
  if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
    throw new WrapperError(`${variable} is set but ${file} is not a file.`);
  }
  return file;
}

// True for `[--project <p>] mcp serve ...`.
function isMcpServe(args) {
  const words = [];
  for (let i = 0; i < args.length && words.length < 2; i++) {
    if (args[i] === "--project") i++;
    else if (!args[i].startsWith("-")) words.push(args[i]);
  }
  return words[0] === "mcp" && words[1] === "serve";
}

async function resolveBinaries(mcpServe) {
  const env = { ...process.env };
  if (process.env.ANSEO_BINARY_PATH) {
    // A local `anseo` locates `anseo-mcp` itself (ANSEO_MCP_BIN, sibling, PATH).
    return { bin: localBinary("ANSEO_BINARY_PATH"), env };
  }

  const version = releaseVersion();
  const target = TARGETS[`${process.platform}-${process.arch}`];
  if (!target) {
    throw new WrapperError(
      `no prebuilt anseo binary for ${process.platform}/${process.arch}.\n` +
        `Supported: macOS arm64/x64 and Linux x64/arm64.\n` +
        platformHelp(version)
    );
  }

  const install = makeInstaller(version, target);
  const bin = await install("anseo");
  if (mcpServe) {
    env.ANSEO_MCP_BIN = process.env.ANSEO_MCP_BIN || (await install("anseo-mcp"));
  }
  return { bin, env };
}

function exitLikeSignal(signal) {
  for (const name of FORWARDED_SIGNALS) process.removeAllListeners(name);
  const code = 128 + (os.constants.signals[signal] || 0);
  try {
    process.kill(process.pid, signal);
  } catch {
    process.exit(code);
  }
  // Reached only if Node ignores this signal.
  setTimeout(() => process.exit(code), 100);
}

async function main() {
  if (typeof fetch !== "function") {
    throw new WrapperError(`Node.js 18 or newer is required (found ${process.version}).`);
  }
  const args = process.argv.slice(2);
  const mcpServe = isMcpServe(args);

  let child = null;
  for (const signal of FORWARDED_SIGNALS) {
    process.on(signal, () => {
      if (!child) return exitLikeSignal(signal);
      try {
        // `anseo mcp serve` runs `anseo-mcp` as its own child. It gets its own
        // process group so one signal reaches both and neither is orphaned.
        if (mcpServe) process.kill(-child.pid, signal);
        else child.kill(signal);
      } catch {
        // The child has already exited.
      }
    });
  }

  const { bin, env } = await resolveBinaries(mcpServe);
  child = spawn(bin, args, { stdio: "inherit", env, detached: mcpServe });
  child.on("error", (e) => {
    say(`could not start ${bin}: ${e.message}`);
    process.exit(1);
  });
  child.on("exit", (code, signal) => {
    if (signal) return exitLikeSignal(signal);
    process.exit(code);
  });
}

main().catch((e) => {
  say(e instanceof WrapperError ? e.message : (e && e.stack) || String(e));
  process.exit(1);
});
