import { describe, expect, it } from "vitest";

import { formatDuration } from "@/lib/dashboards/duration";

describe("formatDuration", () => {
  it.each([
    [1, "about 1 second"],
    [45, "about 45 seconds"],
    [60, "about 1 minute"],
    [95, "about 2 minutes"],
    [3599, "about 1 hour"],
    [3600, "about 1 hour"],
    [86_400, "about 24 hours"],
  ])("says %i seconds as %s", (seconds, words) => {
    expect(formatDuration(seconds)).toBe(words);
  });
});
