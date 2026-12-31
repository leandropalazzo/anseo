// Where a session ends up when the API refuses it even after renewal (Story
// 66.2, AC4). Nothing here redirects or calls the API, so it cannot loop.

import type { Metadata } from "next";
import { notFound } from "next/navigation";

import { AuthCard, PRIMARY_ACTION } from "@/components/auth/auth-card";
import { isHostedMode } from "@/lib/auth/mode";
import { safeReturnPath } from "@/lib/auth/paths";

export const metadata: Metadata = { title: "Sign in again — Anseo Citation Intelligence" };
export const dynamic = "force-dynamic";

export default async function SignInAgainPage({
  searchParams,
}: {
  searchParams: Promise<{ returnTo?: string }>;
}) {
  if (!isHostedMode()) notFound();
  const returnTo = safeReturnPath((await searchParams).returnTo);

  return (
    <AuthCard testId="sign-in-again-page" title="Sign in again">
      <p className="m-0 text-[color:var(--text-muted)]">
        Your session could not be verified, so you have been signed out.
      </p>
      {/* A full navigation: the route redirects to AuthKit. */}
      <a href={`/login?returnTo=${encodeURIComponent(returnTo)}`} className={PRIMARY_ACTION}>
        Sign in
      </a>
    </AuthCard>
  );
}
