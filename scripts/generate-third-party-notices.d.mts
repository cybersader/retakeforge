export const DEFAULT_REPO_ROOT: string;
export const DEFAULT_RELEASE_TARGETS: string[];
export const TRACKED_INPUT_FILES: string[];

export function sha256File(filePath: string): string;
export function sha256Text(text: string): string;
export function normalizeLicenseText(raw: string): string;
export function computeInputFingerprints(repoRoot: string, inputFiles?: string[]): Record<string, string>;
export function parseInputFingerprints(noticesText: string): Record<string, string>;
export function findLicenseFilesInDir(dirPath: string, declaredLicenseFile?: string | null): string[];
export function resolvePackageLicenseFiles(
  dirPath: string,
  declaredLicenseFile?: string | null,
): { files: string[]; inheritedFromWorkspace: boolean };
export function extractNormalCargoClosure(metadata: Record<string, any>): Record<string, any>[];
export function loadCargoDependencies(
  repoRoot: string,
  targets?: string[],
  options?: { runCargo?: (args: string[]) => string },
): {
  packages: Record<string, any>[];
  includedTargets: { target: string; count: number }[];
  skippedTargets: { target: string; reason: string }[];
};
export function loadNpmProductionDependencies(repoRoot: string): Record<string, any>[];
export function loadBundledAssets(repoRoot: string): Record<string, any>[];
export function collectNoticesData(
  repoRoot: string,
  options?: { targets?: string[]; runCargo?: (args: string[]) => string },
): Record<string, any>;
export function renderThirdPartyNotices(data: Record<string, any>): string;
export function checkNoticesFreshness(
  repoRoot: string,
  noticesRelPath?: string,
): {
  ok: boolean;
  reason: string | null;
  mismatches: Array<{ file: string; recorded?: string | null; actual?: string; expected?: string }>;
};
