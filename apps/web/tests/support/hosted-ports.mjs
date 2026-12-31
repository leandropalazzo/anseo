// Loopback ports of the hosted browser-test stack. Each has an environment
// override, so two checkouts can run the suite at the same time:
//
//   HOSTED_APP_PORT=3327 HOSTED_API_PORT=8827 HOSTED_WORKOS_PORT=8828 \
//     HOSTED_DATA_PORT=8829 pnpm test:e2e:hosted
//
// Unset, the three servers behind the dashboard take the ports after its own.

function port(name, fallback) {
  const raw = process.env[name];
  if (raw === undefined || raw === "") return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1 || value > 65535) {
    throw new Error(`${name} must be a port number, got "${raw}".`);
  }
  return value;
}

/** `next dev` in hosted mode. */
export const APP_PORT = port("HOSTED_APP_PORT", 3100);
/** The mock WorkOS and Siteverify server. */
export const WORKOS_PORT = port("HOSTED_WORKOS_PORT", APP_PORT + 1);
/** The fake hosted API. */
export const API_PORT = port("HOSTED_API_PORT", APP_PORT + 2);
/** The canned-data mock behind the fake API. */
export const DATA_PORT = port("HOSTED_DATA_PORT", APP_PORT + 3);
