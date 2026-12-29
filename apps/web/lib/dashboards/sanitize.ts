// Defence in depth: nothing that looks like a credential or raw SQL may reach
// the browser, whatever an upstream error or model answer contains.

export const REDACTED = "[redacted]";

/** Rest of the current paragraph: SQL usually spans several lines. */
const REST = String.raw`(?:(?!\n\s*\n)[\s\S])*`;

const SECRET_PATTERNS: ReadonlyArray<RegExp> = [
  /(?<![A-Za-z0-9-])sk-[A-Za-z0-9_-]{8,}/g,
  /(?<![A-Za-z0-9-])AIza[A-Za-z0-9_-]{20,}/g,
  /\bBearer\s+(?:sk-)?[A-Za-z0-9._~+/=*-]{8,}/gi,
  /["']?\b(?:x-anseo-api-key|api[_-]?key|apikey|client[_-]?secret|authorization)\b["']?\s*[:=]\s*["']?(?!\[redacted\])[^\s"',}]+["']?/gi,
];

const SQL_PATTERNS: ReadonlyArray<RegExp> = [
  // Upper-case keywords are SQL, not prose.
  new RegExp(String.raw`\bSELECT\b[\s\S]{0,400}?\bFROM\b${REST}`, "g"),
  new RegExp(String.raw`\bDELETE\s+FROM\b${REST}`, "g"),
  // Lower or mixed case needs SQL punctuation or clauses, so that
  // "select a provider from the list" survives.
  new RegExp(
    String.raw`\bselect\s+(?:\*|(?:count|sum|avg|min|max|distinct)\b\s*\(?|[\w."]+(?:\s*,\s*[\w."]+)+)[\s\S]{0,400}?\bfrom\b${REST}`,
    "gi",
  ),
  new RegExp(
    String.raw`\bselect\s+[\w."]+\s+from\s+[\w."]+\s+(?:where|group\s+by|order\s+by|limit|join)\b${REST}`,
    "gi",
  ),
  new RegExp(String.raw`\bselect\s+[\w."]+\s+from\s+\w+[._]\w+${REST}`, "gi"),
  new RegExp(String.raw`\bdelete\s+from\s+[\w."]+\s+where\b${REST}`, "gi"),
  new RegExp(String.raw`\binsert\s+into\s+[\w."]+\s*(?:\(|values\b|select\b)${REST}`, "gi"),
  new RegExp(String.raw`\bupdate\s+[\w."]+\s+set\s+[\w."]+\s*=${REST}`, "gi"),
  new RegExp(String.raw`\b(?:drop|truncate|alter|create)\s+table\b${REST}`, "gi"),
  new RegExp(String.raw`\bwith\s+\w+\s+as\s*\(\s*select\b${REST}`, "gi"),
];

export function sanitizeText(input: string): string {
  let out = input;
  for (const pattern of SQL_PATTERNS) out = out.replace(pattern, REDACTED);
  for (const pattern of SECRET_PATTERNS) out = out.replace(pattern, REDACTED);
  return out;
}

/** Object keys that are dropped outright. */
const FORBIDDEN_KEYS = new Set([
  "api_key",
  "apikey",
  "api-key",
  "x-anseo-api-key",
  "authorization",
  "sql",
  "raw_query",
  "raw_sql",
  "sql_template",
]);

/**
 * Sanitize every string in a JSON value. Keys named in `preserve` are passed
 * through untouched (a freshly minted share token must not be altered).
 */
export function sanitizeJson(value: unknown, preserve: ReadonlySet<string> = new Set()): unknown {
  if (typeof value === "string") return sanitizeText(value);
  if (Array.isArray(value)) return value.map((item) => sanitizeJson(item, preserve));
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(value)) {
      if (FORBIDDEN_KEYS.has(key.toLowerCase())) continue;
      out[key] = preserve.has(key) ? item : sanitizeJson(item, preserve);
    }
    return out;
  }
  return value;
}
