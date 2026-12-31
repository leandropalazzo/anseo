// @vitest-environment node
// The one exception to `Secure`: a hosted server on a local http origin sets
// its cookies without it (a browser would drop them), so it expires them
// without it too.

import { vi } from "vitest";

import { describeCookieClears } from "../support/cookie-clears";
import { ORIGIN } from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

describeCookieClears("a local http origin", ORIGIN, false);
