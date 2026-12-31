// Origin of the mock API backend that playwright.config.ts starts for the
// suite. Specs that call the mock directly (instead of going through the
// dashboard) must use this rather than a literal port, so the suite still
// passes when MOCK_API_PORT moves the mock off its default.
const raw = process.env.MOCK_API_PORT;
const mockApiPort = raw === undefined || raw === "" ? 8787 : Number(raw);

export const MOCK_API_ORIGIN = `http://127.0.0.1:${mockApiPort}`;
