// @vitest-environment node
// Story 66.7, audit defect D2: the project list gives an id as a ULID and the
// provider-key routes of the API read only a UUID. The two are one 16-byte id
// spelled two ways, so the conversion must keep every bit.

import { describe, expect, it } from "vitest";

import { projectUuid, ulidToUuid } from "@/lib/settings/project-id";

import { projectIdOf, projectUuidOf } from "../support/fake-settings.mjs";

describe("a ULID as the UUID with the same bytes", () => {
  it.each([
    // Both pairs are from the tests of the `ulid` crate the API parses with
    // (ulid 1.2.1, src/base32.rs, `test_valid`): the value 0x4141…41 and the
    // value 0x4d4e385051444a59454234335a413756.
    ["21850M2GA1850M2GA1850M2GA1", "41414141-4141-4141-4141-414141414141"],
    ["2D9RW50MA499CMAGHM6DD42DTP", "4d4e3850-5144-4a59-4542-34335a413756"],
    // The example of the ULID specification, worked by hand below.
    ["01ARZ3NDEKTSV4RRFFQ69G5FAV", "01563e3a-b5d3-d676-4c61-efb99302bd5b"],
    ["00000000000000000000000000", "00000000-0000-0000-0000-000000000000"],
    ["7ZZZZZZZZZZZZZZZZZZZZZZZZZ", "ffffffff-ffff-ffff-ffff-ffffffffffff"],
    // One bit at each end: the lowest and the highest of the 128.
    ["00000000000000000000000001", "00000000-0000-0000-0000-000000000001"],
    ["40000000000000000000000000", "80000000-0000-0000-0000-000000000000"],
  ])("%s is %s", (ulid, uuid) => {
    expect(ulidToUuid(ulid)).toBe(uuid);
  });

  it("keeps every bit of the first characters of the specification's example", () => {
    // 0     1     A     R     Z     3     N     D     E     K
    // 00000 00001 01010 11000 11111 00011 10101 01101 01110 10011
    // Without the two leading zero bits, in groups of four:
    // 0000 0001 0101 0110 0011 1110 0011 1010 1011 0101 1101 0011
    // 0    1    5    6    3    e    3    a    b    5    d    3
    expect(ulidToUuid("01ARZ3NDEKTSV4RRFFQ69G5FAV")?.slice(0, 13)).toBe("01563e3a-b5d3");
  });

  it("reads lower case and mixed case as the API does", () => {
    expect(ulidToUuid("2d9rw50ma499cmaghm6dd42dtp")).toBe("4d4e3850-5144-4a59-4542-34335a413756");
    expect(ulidToUuid("2d9RW50ma499CMAGHM6dd42dtp")).toBe("4d4e3850-5144-4a59-4542-34335a413756");
    expect(ulidToUuid("7zzzzzzzzzzzzzzzzzzzzzzzzz")).toBe("ffffffff-ffff-ffff-ffff-ffffffffffff");
  });

  it("agrees with the fake API's own spelling of each test project", () => {
    // The fake writes both forms from the bytes, without this module.
    for (const name of ["alpha-brand", "alpha-second", "beta-brand", "gamma-brand"]) {
      expect(projectIdOf(name)).toMatch(/^[0-9A-HJKMNP-TV-Z]{26}$/);
      expect(ulidToUuid(projectIdOf(name))).toBe(projectUuidOf(name));
    }
  });

  it.each([
    // The same two the `ulid` crate's `test_chars` refuses, and the other two
    // letters its alphabet leaves out, in both cases.
    ["an L", "2D9RW50LA499CMAGHM6DD42DTP"],
    ["an I", "2D9RW50IA499CMAGHM6DD42DTP"],
    ["an O", "2D9RW5OMA499CMAGHM6DD42DTP"],
    ["a U", "2D9RW50UA499CMAGHM6DD42DTP"],
    ["a lower-case l", "2D9RW50lA499CMAGHM6DD42DTP"],
    ["a lower-case i", "2D9RW50iA499CMAGHM6DD42DTP"],
    ["a lower-case o", "2D9RW5oMA499CMAGHM6DD42DTP"],
    ["a lower-case u", "2D9RW50uA499CMAGHM6DD42DTP"],
    ["a bracket", "2D9RW50[A499CMAGHM6DD42DTP"],
    ["a hyphen", "2D9RW50-A499CMAGHM6DD42DTP"],
    ["a space", "2D9RW50 A499CMAGHM6DD42DTP"],
    ["a slash", "2D9RW50/A499CMAGHM6DD42DTP"],
    ["a dot", "..........................".slice(0, 26)],
    ["a percent sign", "2D9RW50%A499CMAGHM6DD42DTP"],
    // These fold to ASCII letters in upper case; the API does not read them.
    ["a long s", "2D9RW50MA499CMAGHM6DD42DT\u017f"],
    ["a dotless i", "2D9RW50MA499CMAGHM6DD42DT\u0131"],
    ["a Kelvin sign", "2D9RW50MA499CMAGHM6DD42DT\u212a"],
    ["a full-width digit", "2D9RW50MA499CMAGHM6DD42DT\uff10"],
  ])("refuses %s", (_, text) => {
    expect(text).toHaveLength(26);
    expect(ulidToUuid(text)).toBeNull();
  });

  it.each([
    ["nothing", ""],
    ["25 characters", "2D9RW50MA499CMAGHM6DD42DT"],
    ["27 characters", "2D9RW50MA499CMAGHM6DD42DTPP"],
    ["a UUID", "4d4e3850-5144-4a59-4542-34335a413756"],
    ["32 hex digits", "4d4e385051444a59454234335a413756"],
    ["a trailing space", "2D9RW50MA499CMAGHM6DD42DTP "],
    ["a trailing line break", "2D9RW50MA499CMAGHM6DD42DTP\n"],
  ])("refuses %s: the length is wrong", (_, text) => {
    expect(ulidToUuid(text)).toBeNull();
  });

  it.each(["8", "9", "A", "G", "Z", "z"])(
    "refuses a first character of %s: 26 characters would hold more than 128 bits",
    (first) => {
      expect(ulidToUuid(`${first}0000000000000000000000000`)).toBeNull();
      expect(ulidToUuid(`${first}ZZZZZZZZZZZZZZZZZZZZZZZZZ`)).toBeNull();
    },
  );

  it("accepts every first character from 0 to 7", () => {
    const first = ["0", "1", "2", "3", "4", "5", "6", "7"].map((c) => ulidToUuid(`${c}0000000000000000000000000`));
    expect(first).toEqual([
      "00000000-0000-0000-0000-000000000000",
      "20000000-0000-0000-0000-000000000000",
      "40000000-0000-0000-0000-000000000000",
      "60000000-0000-0000-0000-000000000000",
      "80000000-0000-0000-0000-000000000000",
      "a0000000-0000-0000-0000-000000000000",
      "c0000000-0000-0000-0000-000000000000",
      "e0000000-0000-0000-0000-000000000000",
    ]);
  });
});

describe("a project id for a path that reads a UUID", () => {
  it("turns a listed ULID into its UUID", () => {
    expect(projectUuid("01ARZ3NDEKTSV4RRFFQ69G5FAV")).toBe("01563e3a-b5d3-d676-4c61-efb99302bd5b");
  });

  it("leaves a UUID as it was given", () => {
    expect(projectUuid("01563e3a-b5d3-d676-4c61-efb99302bd5b")).toBe("01563e3a-b5d3-d676-4c61-efb99302bd5b");
    expect(projectUuid("01563E3A-B5D3-D676-4C61-EFB99302BD5B")).toBe("01563E3A-B5D3-D676-4C61-EFB99302BD5B");
  });

  it.each([
    "",
    "..",
    "%2e%2e",
    "alpha-brand",
    "01ARZ3NDEKTSV4RRFFQ69G5FAVx",
    "01ARZ3NDEKTSV4RRFFQ69G5FA",
    "01ARZ3NDEKTSV4RRFFQ69G5FAU",
    "81ARZ3NDEKTSV4RRFFQ69G5FAV",
    "01563e3a-b5d3-d676-4c61-efb99302bd5bx",
    "01563e3ab5d3d6764c61efb99302bd5b",
    "{01563e3a-b5d3-d676-4c61-efb99302bd5b}",
    "01563e3a-b5d3-d676-4c61-efb99302bd5b/../x",
    "01ARZ3NDEKTSV4RRFFQ69G5FAV/..",
    "01ARZ3NDEKTSV4RRFFQ69G5FAV?x=1",
  ])("refuses %j", (text) => {
    expect(projectUuid(text)).toBeNull();
  });
});
