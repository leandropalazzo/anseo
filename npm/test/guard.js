"use strict";

// Preloaded with `--require` into every wrapper process under test.
//  * Blocks DNS lookups and sockets to anything but loopback, and records each
//    blocked host in $ANSEO_TEST_BLOCKED_LOG.
//  * Optionally pretends to run on another platform ($ANSEO_TEST_PLATFORM,
//    "<platform>-<arch>") so all release targets can be exercised.

const fs = require("fs");
const dns = require("dns");
const net = require("net");

const LOOPBACK = new Set(["127.0.0.1", "::1", "localhost"]);

function block(host) {
  if (process.env.ANSEO_TEST_BLOCKED_LOG) {
    fs.appendFileSync(process.env.ANSEO_TEST_BLOCKED_LOG, `${host}\n`);
  }
  return new Error(`test network guard: blocked connection to ${host}`);
}

const lookup = dns.lookup;
dns.lookup = function guardedLookup(host, options, callback) {
  if (LOOPBACK.has(host)) return lookup.call(dns, host, options, callback);
  const done = typeof options === "function" ? options : callback;
  process.nextTick(done, block(host));
};

const connect = net.Socket.prototype.connect;
net.Socket.prototype.connect = function guardedConnect(...args) {
  // net.connect() passes an already-normalised [options, callback] array.
  const first = Array.isArray(args[0]) ? args[0][0] : args[0];
  let host;
  if (first && typeof first === "object") host = first.path ? null : first.host || "localhost";
  else if (typeof first === "number") host = typeof args[1] === "string" ? args[1] : "localhost";
  if (host && !LOOPBACK.has(host)) throw block(host);
  return connect.apply(this, args);
};

if (process.env.ANSEO_TEST_PLATFORM) {
  const [platform, arch] = process.env.ANSEO_TEST_PLATFORM.split("-");
  Object.defineProperty(process, "platform", { value: platform });
  Object.defineProperty(process, "arch", { value: arch });
}
