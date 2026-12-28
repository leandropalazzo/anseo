const plural = (count: number, unit: string) => `about ${count} ${unit}${count === 1 ? "" : "s"}`;

/** A wait in words: "about 45 seconds", "about 2 minutes", "about 1 hour". */
export function formatDuration(seconds: number): string {
  if (seconds < 60) return plural(Math.max(1, Math.ceil(seconds)), "second");
  const minutes = Math.ceil(seconds / 60);
  if (minutes < 60) return plural(minutes, "minute");
  return plural(Math.max(1, Math.round(seconds / 3600)), "hour");
}
