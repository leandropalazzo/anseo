// Choose which organization to sign in to (Story 66.2, AC5).

import type { Metadata } from "next";
import { notFound, redirect } from "next/navigation";

import { AuthCard, SECONDARY_ACTION } from "@/components/auth/auth-card";
import { organizationsOf, type Organization } from "@/lib/auth/memberships";
import { isHostedMode } from "@/lib/auth/mode";
import { safeReturnPath } from "@/lib/auth/paths";

export const metadata: Metadata = { title: "Choose an organization — Anseo Citation Intelligence" };
export const dynamic = "force-dynamic";

export default async function SelectOrganizationPage({
  searchParams,
}: {
  searchParams: Promise<{ returnTo?: string; error?: string }>;
}) {
  if (!isHostedMode()) notFound();
  const { withAuth } = await import("@workos-inc/authkit-nextjs");
  const { user } = await withAuth();
  if (!user) redirect("/login");

  const params = await searchParams;
  const safe = safeReturnPath(params.returnTo);
  // Returning to this page after choosing would be pointless.
  const returnTo = safe.startsWith("/select-organization") ? "/" : safe;

  let organizations: Organization[] | null = null;
  try {
    organizations = await organizationsOf(user.id);
  } catch {
    organizations = null;
  }
  if (organizations?.length === 0) redirect("/no-workspace");

  return (
    <AuthCard testId="select-organization-page" title="Choose an organization">
      <p className="m-0 text-[color:var(--text-muted)]">
        {organizations && organizations.length > 1
          ? `${user.email} belongs to more than one organization.`
          : `Signed in as ${user.email}.`}
      </p>
      {(params.error || !organizations) && (
        <p role="alert" className="m-0 text-[color:var(--danger)]">
          Your organizations could not be loaded or selected. Please try again.
        </p>
      )}
      {organizations?.map((organization) => (
        <form
          key={organization.id}
          action="/select-organization/choose"
          method="post"
          className="flex flex-col"
        >
          <input type="hidden" name="organizationId" value={organization.id} />
          <input type="hidden" name="returnTo" value={returnTo} />
          <button type="submit" className={SECONDARY_ACTION}>
            {organization.name}
          </button>
        </form>
      ))}
      <form action="/logout" method="post" className="flex flex-col">
        <button type="submit" className="cursor-pointer border-0 bg-transparent underline">
          Sign out
        </button>
      </form>
    </AuthCard>
  );
}
