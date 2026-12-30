// Signed in, but no workspace (Story 66.2, AC5b). Calls no API and offers no
// automatic redirect, so it cannot loop. Provisioning is Story 66.6.

import type { Metadata } from "next";
import { notFound } from "next/navigation";

import { AuthCard, PRIMARY_ACTION, SECONDARY_ACTION } from "@/components/auth/auth-card";
import { organizationsOf } from "@/lib/auth/memberships";
import { isHostedMode } from "@/lib/auth/mode";

export const metadata: Metadata = { title: "No workspace yet — Anseo Citation Intelligence" };
export const dynamic = "force-dynamic";

export default async function NoWorkspacePage() {
  if (!isHostedMode()) notFound();
  const { withAuth } = await import("@workos-inc/authkit-nextjs");
  const { user } = await withAuth();
  // Read from WorkOS, not the Anseo API. An outage just hides the link.
  const organizations = user ? await organizationsOf(user.id).catch(() => []) : [];

  return (
    <AuthCard testId="no-workspace-page" title="No workspace yet">
      {user ? (
        <>
          <p className="m-0">
            You are signed in as <strong>{user.email}</strong>, but this account does not have a
            Citation Intelligence workspace yet.
          </p>
          <p className="m-0 text-[color:var(--text-muted)]">
            Ask your organization administrator for access, or sign out and use another account.
          </p>
          {organizations.length > 1 && (
            <a href="/select-organization" className={SECONDARY_ACTION}>
              Choose another organization
            </a>
          )}
          <form action="/logout" method="post" className="flex flex-col">
            <button type="submit" className={SECONDARY_ACTION} data-testid="sign-out">
              Sign out
            </button>
          </form>
        </>
      ) : (
        <>
          <p className="m-0 text-[color:var(--text-muted)]">You are signed out.</p>
          {/* A full navigation: the route redirects to AuthKit. */}
          <a href="/login" className={PRIMARY_ACTION}>
            Sign in
          </a>
        </>
      )}
    </AuthCard>
  );
}
