// Legacy-name compatibility. The only web file allowed to contain pre-rename
// names; `scripts/check-no-legacy-names.sh` enforces that.
//
// The `ANSEO` spelling wins whenever it is set. `process.env.NAME` must stay a
// literal member access: Next.js inlines NEXT_PUBLIC_* values at build time.

export function demoFlag(): string | undefined {
  return process.env.ANSEO_DEMO ?? process.env.OGEO_DEMO;
}

export function devModeFlag(): string | undefined {
  return (
    process.env.NEXT_PUBLIC_ANSEO_DEV_MODE ??
    process.env.NEXT_PUBLIC_OGEO_DEV_MODE
  );
}

export function hostedCloudFlag(): string | undefined {
  return (
    process.env.NEXT_PUBLIC_ANSEO_HOSTED_CLOUD ??
    process.env.NEXT_PUBLIC_OGEO_HOSTED_CLOUD
  );
}

/** localStorage key recording that onboarding was completed. */
export const ONBOARDED_FLAG = "anseo:onboarded";
const LEGACY_ONBOARDED_FLAG = "opengeo:onboarded";

/** Read the onboarding flag, copying a pre-rename value over on first read. */
export function readOnboardedFlag(storage: Storage): string | null {
  const current = storage.getItem(ONBOARDED_FLAG);
  if (current !== null) return current;
  const legacy = storage.getItem(LEGACY_ONBOARDED_FLAG);
  if (legacy !== null) storage.setItem(ONBOARDED_FLAG, legacy);
  return legacy;
}

/** Forget onboarding. Clears both keys, or the old value would be copied back. */
export function clearOnboardedFlag(storage: Storage): void {
  storage.removeItem(ONBOARDED_FLAG);
  storage.removeItem(LEGACY_ONBOARDED_FLAG);
}
