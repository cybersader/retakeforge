export function rpmVersion(version: string): { version: string; release: string };
export function planBuild(
  args: string[],
  options: { version: string; platform?: string },
): string[][];
