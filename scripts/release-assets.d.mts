export function parseReleaseTag(tag: string): Record<string, any>;
export function parseSemver(version: string): Record<string, any>;
export function compareSemver(a: string, b: string): number;
export function assertMonotonicPromotion(nextVersion: string, currentVersion: string, label?: string): void;
export function shouldCascadeStable(stableVersion: string, targetCurrentVersion: string | null | undefined): boolean;
export function assertSafeFilename(name: string): string;
export function classifyUpdaterPlatform(filename: string): string | null;
export function isManualInstaller(filename: string): boolean;
export function collectReleaseInventory(inputDir: string, options?: Record<string, any>): Record<string, any>;
export function buildAssetUrl(baseUrl: string, filename: string): string;
export function buildChannelManifest(opts: Record<string, any>): {
  version: string;
  notes?: string;
  pub_date?: string;
  platforms: Record<string, { signature: string; url: string }>;
};
export function hashFileStream(filePath: string): Promise<string>;
export function generateChecksums(rootDir: string, filenames: string[]): Promise<string>;
export function parseChecksumsText(text: string): Map<string, string>;
export function verifyChecksums(rootDir: string, sumsText: string): Promise<Map<string, string>>;
export function checkVersionAlignment(repoRoot: string, tag: string): Record<string, any>;
export function assembleRelease(opts: Record<string, any>): Promise<{
  manifest?: {
    version: string;
    notes?: string;
    pub_date?: string;
    platforms: Record<string, { signature: string; url: string }>;
  };
  [key: string]: any;
}>;
