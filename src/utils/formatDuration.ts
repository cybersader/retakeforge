/**
 * formatDuration — Shared duration formatting utility.
 *
 * Formats milliseconds into a human-readable string:
 * - < 60s: "Xs" (e.g., "15s")
 * - >= 60s: "M:SS" (e.g., "1:20")
 */

export function formatDuration(ms: number): string {
  const totalSeconds = Math.floor(ms / 1000);
  if (totalSeconds < 60) {
    return `${totalSeconds}s`;
  }
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}
