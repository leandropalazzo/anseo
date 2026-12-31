/** The only recipe that requires billing access. */
export const BILLING_RECIPE = "credit_burn_and_margin_forecast";

const BILLING_ROLES = "Billing analytics are only visible to owners, admins, and billing members.";

/** Library card: the caller is denied a recipe, so both actions are affected. */
export const BILLING_DENIED_NOTE = `Duplicate and new share links are unavailable because you do not have permission to access all analytics on this dashboard. ${BILLING_ROLES}`;

/** Library card: a check could not be completed, which is not a denial. */
export const PERMISSIONS_UNAVAILABLE_NOTE =
  "Duplicate and new share links are unavailable because your permissions could not be checked. Try again shortly.";

/** Dashboard header: Duplicate only, as the Share control has its own note. */
export const DUPLICATE_DENIED_NOTE =
  "Duplicate is unavailable because you do not have permission to access all analytics on this dashboard.";

export const DUPLICATE_UNAVAILABLE_NOTE =
  "Duplicate is unavailable because your permissions could not be checked. Try again shortly.";

/** Share control and Share dialog only; says nothing about Duplicate. */
export const SHARE_DENIED_NOTE = `Share links can't be created: you lack access to some analytics here. ${BILLING_ROLES}`;

export const SHARE_BRAND_NOTE =
  "Share links can't be created: a brand here isn't visible to you.";

export const SHARE_UNAVAILABLE_NOTE =
  "Share links can't be created right now: permissions couldn't be checked.";

/** Shown instead of the read-only notice when the write check itself failed. */
export const WRITE_UNAVAILABLE_NOTE =
  "Some of your permissions could not be checked, so editing and sharing may be unavailable right now.";

/** Why a new share link cannot be created, or `null` when it can. */
export function shareBlockedReason(permissions: {
  can_share?: boolean;
  can_duplicate?: boolean;
  permissions_unavailable?: boolean;
}): string | null {
  if (permissions.can_share === true) return null;
  if (permissions.permissions_unavailable) return SHARE_UNAVAILABLE_NOTE;
  // Share needs everything Duplicate needs, plus every widget brand.
  return permissions.can_duplicate === true ? SHARE_BRAND_NOTE : SHARE_DENIED_NOTE;
}
