// Fail closed at startup: a server whose authentication settings are unsafe
// must not answer a single request (Story 66.2).

export async function register(): Promise<void> {
  // Imported only on Node: `process.exit` does not exist in the Edge build.
  if (process.env.NEXT_RUNTIME === "nodejs") {
    const { requireSafeAuthConfig } = await import("@/lib/auth/startup");
    requireSafeAuthConfig();
  }
}
