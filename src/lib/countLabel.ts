/** Format a whole count with a singular or plural noun (for example, "1 take", "2 takes"). */
export function countLabel(count: number, singular: string, plural = `${singular}s`): string {
  return `${count} ${count === 1 ? singular : plural}`;
}
