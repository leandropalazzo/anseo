// Child servers for the browser test stacks (Story 66.2). Each runs in its own
// process group and is stopped with everything it spawned, however the stack
// ends: a signal from Playwright, a crash, or the stack being killed outright
// (a watchdog process then does the stopping).

import { spawn } from "node:child_process";

const groups = new Set();
let stopping = false;

function signalGroups(signal) {
  for (const pid of groups) {
    try {
      process.kill(-pid, signal);
    } catch {
      groups.delete(pid);
    }
  }
}

/** Waits for a parent to go away, then ends a process group. */
const WATCHDOG = `
  const [parent, group] = process.argv.slice(1).map(Number);
  const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };
  const end = (signal) => { try { process.kill(-group, signal); } catch {} };
  const timer = setInterval(() => {
    if (!alive(-group)) process.exit(0);
    if (alive(parent)) return;
    clearInterval(timer);
    end("SIGTERM");
    setTimeout(() => { end("SIGKILL"); process.exit(0); }, 5000);
  }, 500);
`;

export async function stop(code) {
  if (stopping) return;
  stopping = true;
  signalGroups("SIGTERM");
  const deadline = Date.now() + 8_000;
  while (groups.size > 0 && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 100));
    signalGroups(0);
  }
  signalGroups("SIGKILL");
  process.exit(code);
}

export function run(command, args, env) {
  const child = spawn(command, args, {
    stdio: "inherit",
    env: { ...process.env, ...env },
    detached: true,
  });
  groups.add(child.pid);
  spawn(process.execPath, ["-e", WATCHDOG, String(process.pid), String(child.pid)], {
    stdio: "ignore",
    detached: true,
  }).unref();
  // A server that stops by itself takes the whole stack with it.
  child.on("exit", (code) => void stop(code ?? 1));
  child.on("error", () => void stop(1));
  return child;
}

export function stopOnExit() {
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => void stop(0));
  for (const event of ["uncaughtException", "unhandledRejection"]) {
    process.on(event, (error) => {
      console.error(error);
      void stop(1);
    });
  }
  process.on("exit", () => signalGroups("SIGKILL"));
}
