// The signed-in user's organizations, from WorkOS (Story 66.2). Server-only and
// never cached.

export interface Organization {
  id: string;
  name: string;
}

export async function organizationsOf(userId: string): Promise<Organization[]> {
  const { getWorkOS } = await import("@workos-inc/authkit-nextjs");
  const list = await getWorkOS().userManagement.listOrganizationMemberships({
    userId,
    statuses: ["active"],
  });
  return (await list.autoPagination()).map((membership) => ({
    id: membership.organizationId,
    name: membership.organizationName ?? membership.organizationId,
  }));
}
