// Node-only half of `instrumentation.ts` (Story 66.2).

import { validateAuthConfig } from "./mode";

export function requireSafeAuthConfig(): void {
  try {
    validateAuthConfig();
  } catch (error) {
    // Messages name settings, never their values.
    const reason = error instanceof Error ? error.message : "invalid configuration";
    console.error(`[auth] refusing to start: ${reason}`);
    process.exit(1);
  }
}
