// @vitest-environment node
// Every cookie the hosted dashboard expires carries `Secure` on an https
// deployment, with the attributes it was set with.

import { vi } from "vitest";

import { describeCookieClears } from "../support/cookie-clears";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

describeCookieClears("an https deployment", "https://app.example.test", true);
