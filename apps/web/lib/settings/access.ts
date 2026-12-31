// What each organization role may do on the hosted settings screens
// (Story 66.7). A copy of the rows of `crates/authz/src/matrix.rs` that these
// screens use. It only decides which controls are shown: the API decides every
// request, and a refusal from it is displayed as such.

export const ROLES = ["owner", "admin", "billing", "operator", "viewer"] as const;
export type Role = (typeof ROLES)[number];

export interface SettingsAccess {
  /** `billing.read` */
  billingRead: boolean;
  /** `billing.update`: plan and credit-pack checkout. */
  billingUpdate: boolean;
  /** `billing.portal_access` */
  billingPortal: boolean;
  /** `api_key.list`: provider-key and analytics-key metadata. */
  keyList: boolean;
  /** `api_key.create`: set or rotate a key. */
  keyCreate: boolean;
  /** `api_key.revoke`: remove a key. */
  keyRevoke: boolean;
  /** `org.update`: organization-wide keys and the managed default. */
  orgUpdate: boolean;
}

/** An unknown or missing role is offered nothing. */
export const NO_ACCESS: SettingsAccess = {
  billingRead: false,
  billingUpdate: false,
  billingPortal: false,
  keyList: false,
  keyCreate: false,
  keyRevoke: false,
  orgUpdate: false,
};

const MATRIX: Readonly<Record<Role, SettingsAccess>> = {
  owner: {
    billingRead: true,
    billingUpdate: true,
    billingPortal: true,
    keyList: true,
    keyCreate: true,
    keyRevoke: true,
    orgUpdate: true,
  },
  admin: { ...NO_ACCESS, billingRead: true, keyList: true, keyCreate: true, keyRevoke: true, orgUpdate: true },
  billing: { ...NO_ACCESS, billingRead: true, billingUpdate: true, billingPortal: true },
  operator: { ...NO_ACCESS, keyList: true, keyCreate: true, keyRevoke: true },
  viewer: { ...NO_ACCESS, keyList: true },
};

export const isRole = (value: unknown): value is Role =>
  typeof value === "string" && (ROLES as readonly string[]).includes(value);

export function accessFor(role: unknown): SettingsAccess {
  return isRole(role) ? MATRIX[role] : NO_ACCESS;
}
