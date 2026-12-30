"use client";

import { createContext, useContext, type ReactNode } from "react";

// Whether this server runs hosted sign-in. A flag only: no user data.
const HostedContext = createContext(false);

export function HostedProvider({ hosted, children }: { hosted: boolean; children: ReactNode }) {
  return <HostedContext.Provider value={hosted}>{children}</HostedContext.Provider>;
}

export const useHosted = (): boolean => useContext(HostedContext);
