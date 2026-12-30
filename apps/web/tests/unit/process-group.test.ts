// @vitest-environment node
// Story 66.2 (PM ruling 16): the browser test stacks leave no server behind,
// whether they are asked to stop or killed outright.

import { spawn } from "node:child_process";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { describe, expect, it } from "vitest";

const HELPER = pathToFileURL(path.resolve(__dirname, "../support/process-group.mjs")).href;

/** A stack whose server spawns a grandchild and reports its pid. */
const STACK = `
  const { run, stopOnExit } = await import(${JSON.stringify(HELPER)});
  stopOnExit();
  run(process.execPath, ["-e", \`
    const child = require("node:child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"]);
    console.log("grandchild " + child.pid);
    setInterval(() => {}, 1000);
  \`]);
  setInterval(() => {}, 1000);
`;

const alive = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

const until = async (done: () => boolean) => {
  const deadline = Date.now() + 15_000;
  while (!done() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 100));
  return done();
};

describe.each(["SIGTERM", "SIGINT", "SIGKILL"] as const)("a stack ended with %s", (signal) => {
  it("takes its whole process group with it", { timeout: 30_000 }, async () => {
    const stack = spawn(process.execPath, ["--input-type=module", "-e", STACK], {
      stdio: ["ignore", "pipe", "inherit"],
    });
    let output = "";
    stack.stdout.on("data", (chunk) => (output += String(chunk)));
    expect(await until(() => /grandchild \d+/.test(output))).toBe(true);
    const grandchild = Number(/grandchild (\d+)/.exec(output)?.[1]);
    expect(alive(grandchild)).toBe(true);

    stack.kill(signal);
    expect(await until(() => !alive(grandchild))).toBe(true);
  });
});
