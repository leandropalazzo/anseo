// The two text forms of one project id.
//
// The API stores a project id as 16 bytes. `GET /v1/projects` writes them as a
// ULID (26 characters of Crockford base32); some routes, the provider-key ones
// among them, read them from the path only as a UUID (32 hex digits). Nothing
// but the spelling differs, so a listed id is turned into the UUID with the
// same bytes before it goes into such a path.
//
// Pure: no I/O, no dependency.

const ASCII_26 = /^[0-9A-Za-z]{26}$/;

/** The ULID alphabet. It has no I, L, O or U. */
const ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * The UUID that has the same 16 bytes as this ULID, in lower case, or `null`
 * when the text is not a ULID.
 *
 * It reads what the API's own parser reads (the `ulid` crate behind
 * `ProjectId::from_str`): exactly 26 characters of the alphabet above in either
 * case. I, L, O and U are refused, not read as 1, 1, 0 and V.
 *
 * One rule is stricter here. 26 characters hold 130 bits and an id has 128, so
 * the first character must be 0 to 7. The `ulid` crate lets a larger one
 * through and drops the two extra bits, which makes it a second spelling of
 * another id. The API never writes such an id, so it is refused.
 */
export function ulidToUuid(ulid: string): string | null {
  // ASCII only, checked before the case is folded: some other letters fold to
  // ASCII ones, and the API's parser does not read them.
  if (!ASCII_26.test(ulid)) return null;
  let bits = "";
  for (const character of ulid.toUpperCase()) {
    const value = ALPHABET.indexOf(character);
    if (value < 0) return null;
    bits += value.toString(2).padStart(5, "0");
  }
  // 130 bits: the first two must be zero for the value to fit in 128.
  if (!bits.startsWith("00")) return null;
  let hex = "";
  for (let at = 2; at < bits.length; at += 4) {
    hex += Number.parseInt(bits.slice(at, at + 4), 2).toString(16);
  }
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/**
 * A project id in the form a `Path<Uuid>` route reads: a UUID as it was given,
 * or the UUID of a ULID. `null` for anything else, which must not reach a path.
 */
export function projectUuid(id: string): string | null {
  return UUID.test(id) ? id : ulidToUuid(id);
}
