// Server-side Cloudflare Turnstile verification for sign-up (Story 66.2).
// Server-only: the secret never leaves this module.

import { appOrigin } from "@/lib/auth/mode";

const SITEVERIFY = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

/** The widget's `data-action`, which Cloudflare echoes back. */
export const SIGNUP_ACTION = "signup";

const MAX_TOKEN_LENGTH = 2048;

/** Overridable for a local mock; `validateAuthConfig` refuses that in production. */
function siteverifyUrl(): string {
  const override = process.env.NODE_ENV === "production" ? "" : process.env.TURNSTILE_SITEVERIFY_URL;
  return override || SITEVERIFY;
}

/**
 * True only when Cloudflare confirms an unused, unexpired token. A missing
 * token, a refusal (invalid, expired or already used) and an unreachable
 * service all reject.
 */
export async function verifyTurnstile(token: unknown): Promise<boolean> {
  const secret = process.env.TURNSTILE_SECRET_KEY;
  if (!secret || typeof token !== "string") return false;
  if (!token.trim() || token.length > MAX_TOKEN_LENGTH) return false;
  try {
    const response = await fetch(siteverifyUrl(), {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ secret, response: token }).toString(),
      cache: "no-store",
      redirect: "error",
      signal: AbortSignal.timeout(10_000),
    });
    if (!response.ok) return false;
    const result = (await response.json()) as {
      success?: unknown;
      action?: unknown;
      hostname?: unknown;
    };
    // The token must have been solved on this app, by the sign-up widget.
    return (
      result.success === true &&
      result.action === SIGNUP_ACTION &&
      result.hostname === new URL(appOrigin()).hostname
    );
  } catch {
    return false;
  }
}
