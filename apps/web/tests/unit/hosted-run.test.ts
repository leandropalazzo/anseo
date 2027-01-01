import { readFileSync } from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { withoutCliAdvice } from "@/lib/hosted-run";

import { NO_KEY_MESSAGE } from "../support/project-answers.mjs";

describe("withoutCliAdvice", () => {
  it("keeps the reason and every other field", () => {
    expect(withoutCliAdvice({ error_message: NO_KEY_MESSAGE, code: 1 })).toEqual({
      error_message: "no client registered for `openai`",
      code: 1,
    });
  });

  it.each([
    ["another error", { error_message: "429 from the provider; run `it` again" }],
    ["an answer that quotes the message", { text: NO_KEY_MESSAGE }],
    ["a message that is not text", { error_message: null }],
    ["a list", [NO_KEY_MESSAGE]],
    ["a string", NO_KEY_MESSAGE],
    ["nothing", null],
  ])("leaves %s alone", (_, raw) => {
    expect(withoutCliAdvice(raw)).toEqual(raw);
  });

  // The message is written in Rust. If its wording changes, this fails.
  it("knows the message the API stores", () => {
    const source = readFileSync(
      path.resolve(__dirname, "../../../../crates/providers/src/orchestrator.rs"),
      "utf8",
    );
    const format = /"(no client registered for [^"]*)"/.exec(source)?.[1];
    expect(format?.replaceAll("{provider_name}", "openai")).toBe(NO_KEY_MESSAGE);
  });
});
