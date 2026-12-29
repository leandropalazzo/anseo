const count = (value: number, unit: string) => `${value} ${unit}${value === 1 ? "" : "s"}`;

/**
 * A wait in words: "about 45 seconds", "about 2 minutes", "1 hour 23 minutes".
 * Partial units round up, so a wait is never understated.
 */
export function formatDuration(seconds: number): string {
  if (seconds < 60) return `about ${count(Math.max(1, Math.ceil(seconds)), "second")}`;
  const total = Math.ceil(seconds / 60);
  if (total < 60) return `about ${count(total, "minute")}`;
  const minutes = total % 60;
  const hours = count(Math.floor(total / 60), "hour");
  return minutes === 0 ? hours : `${hours} ${count(minutes, "minute")}`;
}
