"use client";

import { createContext, useContext, type ReactNode } from "react";

import { installHostedFetchGuard } from "@/lib/auth/browser-guard";

// Whether this server runs hosted sign-in. A flag only: no user data.
const HostedContext = createContext(false);

export function HostedProvider({ hosted, children }: { hosted: boolean; children: ReactNode }) {
  // During render, not in an effect: children's effects fetch before a parent's
  // effect would run. Idempotent, and never touched in self-host.
  if (hosted && typeof window !== "undefined") installHostedFetchGuard();
  return <HostedContext.Provider value={hosted}>{children}</HostedContext.Provider>;
}

export const useHosted = (): boolean => useContext(HostedContext);
