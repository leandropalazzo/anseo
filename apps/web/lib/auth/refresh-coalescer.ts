// One refresh per refresh token (Story 66.2). Server-only.
//
// WorkOS refresh tokens are single use. Several requests carrying the same
// expired session would each spend it; all but one get `invalid_grant` and then
// clear the cookie, which can undo the winner's. Every AuthKit refresh (proxy
// and route handlers) goes through `userManagement.authenticateWithRefreshToken`,
// so concurrent and slightly late callers are given the one result there.
//
// The cache is in this process's memory only, keyed by a hash of the refresh
// token, short-lived and bounded. Separate server instances do not share it.

import { createHash } from "node:crypto";

export const REFRESH_REUSE_MS = 30_000;
export const REFRESH_CACHE_LIMIT = 500;

interface RefreshOptions {
  clientId?: string;
  organizationId?: string;
  refreshToken: string;
}

interface Entry<T> {
  result: Promise<T>;
  /** Set once the grant succeeded. */
  value?: T;
  expiresAt: number;
}

export function createRefreshCoalescer<O extends RefreshOptions, T extends { refreshToken: string }>(
  refresh: (options: O) => Promise<T>,
  { now = Date.now, limit = REFRESH_CACHE_LIMIT, reuseMs = REFRESH_REUSE_MS } = {},
) {
  const entries = new Map<string, Entry<T>>();
  const keyOf = (options: O, token: string) =>
    createHash("sha256")
      .update(JSON.stringify([options.clientId ?? "", options.organizationId ?? "", token]))
      .digest("base64url");

  const live = (key: string): Entry<T> | undefined => {
    const entry = entries.get(key);
    if (entry && entry.expiresAt <= now()) {
      entries.delete(key);
      return undefined;
    }
    return entry;
  };

  /** A caller that is two rotations behind must not be handed a spent token. */
  const newest = (options: O, value: T): T => {
    let latest = value;
    for (let step = 0; step < limit; step += 1) {
      const next = live(keyOf(options, latest.refreshToken))?.value;
      if (!next) break;
      latest = next;
    }
    return latest;
  };

  const coalesced = async (options: O): Promise<T> => {
    const key = keyOf(options, options.refreshToken);
    const existing = live(key);
    if (existing) return newest(options, await existing.result);

    for (const [other, entry] of entries) {
      if (entry.expiresAt <= now()) entries.delete(other);
    }
    while (entries.size >= limit) entries.delete(entries.keys().next().value as string);

    // Never expires while in flight; the window starts when the grant succeeds.
    const entry: Entry<T> = { result: refresh(options), expiresAt: Number.POSITIVE_INFINITY };
    entries.set(key, entry);
    try {
      const value = await entry.result;
      entry.value = value;
      entry.expiresAt = now() + reuseMs;
      return value;
    } catch (error) {
      // A failure is shared with those already waiting, never remembered.
      if (entries.get(key) === entry) entries.delete(key);
      throw error;
    }
  };

  return Object.assign(coalesced, { size: () => entries.size });
}

// The proxy and the route handlers are bundled separately, so the cache and the
// "already wrapped" mark live on `globalThis` and the client itself.
const SHARED = Symbol.for("anseo.refresh-coalescer");
const WRAPPED = Symbol.for("anseo.refresh-coalescer.wrapped");

type Refresh = (options: RefreshOptions) => Promise<{ refreshToken: string }>;

/** Safe to call before every use of the client. */
export function coalesceRefreshes(userManagement: object): void {
  const client = userManagement as { authenticateWithRefreshToken: Refresh; [WRAPPED]?: true };
  if (client[WRAPPED]) return;
  const store = globalThis as typeof globalThis & {
    [SHARED]?: { grant: Refresh; refresh: Refresh };
  };
  const original = client.authenticateWithRefreshToken.bind(client);
  if (!store[SHARED]) {
    const shared = { grant: original, refresh: original };
    shared.refresh = createRefreshCoalescer((options: RefreshOptions) => shared.grant(options));
    store[SHARED] = shared;
  }
  const shared = store[SHARED];
  // Every client of one deployment has the same settings; use the latest.
  shared.grant = original;
  client.authenticateWithRefreshToken = (options) => shared.refresh(options);
  client[WRAPPED] = true;
}
