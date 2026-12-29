import { describe, expect, it } from "vitest";

import { formatDuration } from "@/lib/dashboards/duration";

describe("formatDuration", () => {
  it.each([
    [1, "about 1 second"],
    [45, "about 45 seconds"],
    [60, "about 1 minute"],
    [95, "about 2 minutes"],
    [3540, "about 59 minutes"],
    [3599, "1 hour"],
    [3600, "1 hour"],
    [3601, "1 hour 1 minute"],
    [4980, "1 hour 23 minutes"],
    [4921, "1 hour 23 minutes"],
    [7199, "2 hours"],
    [7260, "2 hours 1 minute"],
    [86_400, "24 hours"],
  ])("says %i seconds as %s", (seconds, words) => {
    expect(formatDuration(seconds)).toBe(words);
  });
});
