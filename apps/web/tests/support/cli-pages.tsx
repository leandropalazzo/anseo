// Renders dashboard pages and components the way a self-host or a hosted server
// would. `emptyProject` answers API reads as for a project with no data, except
// the paths in `withData`. `browserFetch` gives the browser one prompt.

import { act, render } from "@testing-library/react";
import type { ReactNode } from "react";
import { vi } from "vitest";

import { HostedProvider } from "@/components/auth/hosted-context";

import { emptyProjectAnswer, projectWithDataAnswer } from "./project-answers.mjs";

const PROMPT = {
  id: "p1",
  name: "best-crm",
  text: "Which CRM is best?",
  tags: [],
  created_at: "2026-05-01T00:00:00Z",
};

/** Paths answered as for a project with data. Empty it after each test. */
export const withData = new Set<string>();

/** Stands in for `getJson`: an unknown path is a mistake in the test. */
export async function emptyProject(path: string): Promise<unknown> {
  const pathname = path.split("?")[0];
  const answer = withData.has(pathname) ? projectWithDataAnswer(pathname) : emptyProjectAnswer(pathname);
  if (answer === undefined) throw new Error(`no answer for ${path}`);
  return answer;
}

/** Answers the same-origin calls the client components make. */
export const browserFetch = async (input: RequestInfo | URL): Promise<Response> =>
  String(input).includes("/api/prompts") ? Response.json([PROMPT]) : Response.json({});

/** Renders a page (or component) the way a server in the given mode would. */
export async function show(hosted: boolean, page: () => ReactNode | Promise<ReactNode>) {
  vi.stubEnv("ANSEO_WEB_AUTH_MODE", hosted ? "workos" : "");
  const node = await page();
  let view!: ReturnType<typeof render>;
  await act(async () => {
    view = render(<HostedProvider hosted={hosted}>{node}</HostedProvider>);
  });
  return view;
}
