// `redirect()` works by throwing, so a catch-all around a server read would
// turn "sign in again" into an empty screen (Story 66.2).

export function rethrowRedirect(error: unknown): void {
  const digest = (error as { digest?: unknown } | null | undefined)?.digest;
  if (typeof digest === "string" && digest.startsWith("NEXT_REDIRECT")) throw error;
}
