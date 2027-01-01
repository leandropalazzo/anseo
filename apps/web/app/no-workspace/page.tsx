import type { Metadata } from "next";
import { notFound } from "next/navigation";
import Script from "next/script";

import { AuthCard, PRIMARY_ACTION, SECONDARY_ACTION } from "@/components/auth/auth-card";
import { CreateWorkspaceForm } from "@/components/auth/create-workspace-form";
import { organizationsOf } from "@/lib/auth/memberships";
import { isHostedMode, isSelfServeProvisioningEnabled } from "@/lib/auth/mode";

export const metadata: Metadata = { title: "No workspace yet — Anseo Citation Intelligence" };
export const dynamic = "force-dynamic";

export default async function NoWorkspacePage() {
  if (!isHostedMode()) notFound();
  const { withAuth } = await import("@workos-inc/authkit-nextjs");
  const { user } = await withAuth();
  // Read from WorkOS, not the Anseo API. An outage just hides the link.
  const organizations = user ? await organizationsOf(user.id).catch(() => []) : [];
  const provisioningEnabled = isSelfServeProvisioningEnabled();
  const siteKey = process.env["NEXT_PUBLIC_TURNSTILE_SITE_KEY"] ?? "";

  return (
    <AuthCard testId="no-workspace-page" title="No workspace yet">
      {user ? (
        <>
          <p className="m-0">
            You are signed in as <strong>{user.email}</strong>, but this account does not have a
            Citation Intelligence workspace yet.
          </p>
          {provisioningEnabled ? (
            <>
              <p className="m-0 text-[color:var(--text-muted)]">
                Create your workspace below to start using Anseo Citation Intelligence, or sign out
                to use another account.
              </p>
              <CreateWorkspaceForm siteKey={siteKey} />
              <Script
                src="https://challenges.cloudflare.com/turnstile/v0/api.js"
                strategy="afterInteractive"
              />
            </>
          ) : (
            <p className="m-0 text-[color:var(--text-muted)]">
              Ask your organization administrator for access, or sign out and use another account.
            </p>
          )}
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
