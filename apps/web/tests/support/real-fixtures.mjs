// Tenants and people for the real-API end-to-end test (Story 66.2).
// `grants` are the brand grants `operator` and `viewer` need.

export const PROJECTS = {
  org_real_a: ["alpha-brand", "alpha-second"],
  org_real_b: ["beta-brand"],
};

const user = (name, memberships, extra = {}) => ({
  id: `user_real_${name}`,
  email: `${name}@example.test`,
  memberships,
  ...extra,
});

const inA = (role, grants) => ({ organizationId: "org_real_a", name: "Org A", role, grants });
const inB = (role, grants) => ({ organizationId: "org_real_b", name: "Org B", role, grants });

/** One declared prompt per project, so each project's data is recognisable. */
export const promptName = (project) => `seeded-prompt-for-${project}`;

export const REAL_USERS = {
  admin: user("admin", [inA("admin")]),
  operator: user("operator", [inA("operator", ["alpha-brand"])]),
  viewer: user("viewer", [inB("viewer", ["beta-brand"])]),
  biller: user("biller", [inA("billing")]),
  owner: user("owner", [inA("owner")]),
  "viewer-a": user("viewer-a", [inA("viewer", ["alpha-brand"])]),
  multi: user("multi", [inA("admin"), inB("viewer", ["beta-brand"])]),
  // Known to the API as a person, but signed in to an organization it is not.
  orphan: user("orphan", [{ organizationId: "org_real_orphaned", name: "Orphaned", role: "admin" }], {
    unknownOrganization: true,
  }),
  stranger: user("stranger", [{ organizationId: "org_real_unknown", name: "Unknown", role: "admin" }], {
    unmapped: true,
  }),
};
