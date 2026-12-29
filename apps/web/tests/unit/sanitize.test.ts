import { describe, expect, it } from "vitest";

import { REDACTED, sanitizeJson, sanitizeText } from "@/lib/dashboards/sanitize";

describe("sanitizeText", () => {
  it.each([
    "key sk-proj-abcdEFGH12345678 leaked",
    "Authorization: Bearer abc.def-ghi_jkl123",
    'api_key="super-secret-value"',
    "x-anseo-api-key: super-secret-value",
    "google AIzaSyA1234567890abcdefghijk",
  ])("redacts the credential in %s", (input) => {
    const out = sanitizeText(input);
    expect(out).toContain(REDACTED);
    expect(out).not.toMatch(/abcdEFGH|abc\.def|super-secret|AIzaSy/);
  });

  it.each([
    "error: SELECT * FROM prompt_runs WHERE org_id = $1",
    "select id, name from projects",
    "select name from prompts where id = 1",
    "DELETE FROM citations",
    "insert into runs (id) values (1)",
    "update projects set name = 'x'",
    "DROP TABLE users;",
    "with t as (select 1) select * from t",
    "SELECT a\nFROM b\nWHERE secret_column = 1",
  ])("redacts the SQL in %s", (input) => {
    const out = sanitizeText(input);
    expect(out).toContain(REDACTED);
    expect(out).not.toMatch(/prompt_runs|projects|citations|secret_column|from t\b|TABLE users/);
  });

  it.each([
    "Select a provider from the list.",
    "Your share of voice rose 2.5 points; update the schedule to keep it.",
    "The task-force and risk-adjusted numbers are unchanged.",
  ])("leaves prose alone: %s", (input) => {
    expect(sanitizeText(input)).toBe(input);
  });
});

describe("sanitizeJson", () => {
  it("walks nested values, drops forbidden keys and honours preserve", () => {
    const out = sanitizeJson(
      {
        api_key: "sk-abcdefghijklmnop",
        sql: "SELECT 1 FROM t",
        rows: [["Bearer abcdefghijklmnop", 3, null]],
        token: "sk-abcdefghijklmnop",
      },
      new Set(["token"]),
    );
    expect(out).toEqual({ rows: [[REDACTED, 3, null]], token: "sk-abcdefghijklmnop" });
  });
});
