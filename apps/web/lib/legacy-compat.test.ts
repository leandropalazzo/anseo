import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  clearOnboardedFlag,
  demoFlag,
  devModeFlag,
  hostedCloudFlag,
  readOnboardedFlag,
} from "./legacy-compat";

afterEach(() => vi.unstubAllEnvs());

describe("legacy env flags", () => {
  it.each([
    ["ANSEO_DEMO", "OGEO_DEMO", demoFlag],
    ["NEXT_PUBLIC_ANSEO_DEV_MODE", "NEXT_PUBLIC_OGEO_DEV_MODE", devModeFlag],
    [
      "NEXT_PUBLIC_ANSEO_HOSTED_CLOUD",
      "NEXT_PUBLIC_OGEO_HOSTED_CLOUD",
      hostedCloudFlag,
    ],
  ])("%s wins over %s", (name, legacyName, read) => {
    vi.stubEnv(name, undefined);
    vi.stubEnv(legacyName, undefined);
    expect(read()).toBeUndefined();
    vi.stubEnv(legacyName, "1");
    expect(read()).toBe("1");
    vi.stubEnv(name, "0");
    expect(read()).toBe("0");
  });
});

describe("onboarding flag", () => {
  beforeEach(() => localStorage.clear());

  it("copies the pre-rename value on first read", () => {
    localStorage.setItem("opengeo:onboarded", "true");
    expect(readOnboardedFlag(localStorage)).toBe("true");
    expect(localStorage.getItem("anseo:onboarded")).toBe("true");
  });

  it("prefers the current value", () => {
    localStorage.setItem("opengeo:onboarded", "true");
    localStorage.setItem("anseo:onboarded", "false");
    expect(readOnboardedFlag(localStorage)).toBe("false");
  });

  it("writes nothing when neither key is set", () => {
    expect(readOnboardedFlag(localStorage)).toBeNull();
    expect(localStorage.length).toBe(0);
  });

  it("does not bring the old value back after a reset", () => {
    localStorage.setItem("opengeo:onboarded", "true");
    readOnboardedFlag(localStorage);
    clearOnboardedFlag(localStorage);
    expect(readOnboardedFlag(localStorage)).toBeNull();
  });
});
