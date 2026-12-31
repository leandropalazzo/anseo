// Story 66.6: what the create-workspace form tells the user when the API
// refuses. A refusal keeps the user on the page and asks the Turnstile widget
// for a fresh token, because a token is used up by one attempt.

import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CreateWorkspaceForm } from "@/components/auth/create-workspace-form";

const refuse = (status: number, error: string) => {
  const fetchMock = vi.fn(async () => Response.json({ error, detail: "not shown" }, { status }));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
};

const submit = async () => {
  render(<CreateWorkspaceForm siteKey="test-site-key" />);
  fireEvent.click(screen.getByTestId("create-workspace-submit"));
  return screen.findByTestId("create-workspace-error");
};

afterEach(() => {
  vi.unstubAllGlobals();
  delete window.turnstile;
});

describe("CreateWorkspaceForm", () => {
  it("says that creation is temporarily unavailable on 503, and resets the challenge", async () => {
    const reset = vi.fn();
    window.turnstile = { reset };
    const fetchMock = refuse(503, "service_unavailable");

    const alert = await submit();

    expect(alert).toHaveAttribute("role", "alert");
    expect(alert).toHaveTextContent(
      "Workspace creation is temporarily unavailable. Please try again shortly.",
    );
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/workspaces",
      expect.objectContaining({ method: "POST" }),
    );
    expect(reset).toHaveBeenCalledTimes(1);
    // The user can try again without reloading.
    expect(screen.getByTestId("create-workspace-submit")).toBeEnabled();
  });

  it("says that the account is deactivated on 403 account_deactivated", async () => {
    refuse(403, "account_deactivated");

    const alert = await submit();

    expect(alert).toHaveTextContent(
      "This account has been deactivated. Contact your administrator.",
    );
    expect(alert).not.toHaveTextContent("not shown");
  });

  it("falls back to a general message for a code it has no text for", async () => {
    refuse(401, "auth_invalid");

    const alert = await submit();

    expect(alert).toHaveTextContent(
      "We could not create your workspace right now. Please try again.",
    );
  });
});
