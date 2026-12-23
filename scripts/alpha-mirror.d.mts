export function contentTypeFor(filename: string): string;
export function cacheControlFor(filename: string): string;
export function parseMirrorArgs(argv: string[]): Record<string, any>;
export function formatHostForUrl(host: string): string;
export function isTailscaleIp(address: string): boolean;
export function isPrivateLanIp(address: string): boolean;
export function defaultTailscaleProbe(): { ipv4: string[]; dnsName: string | null };
export function selectAddresses(opts?: Record<string, any>): {
  bindHost: string;
  mode: string;
  urls: string[];
  [key: string]: any;
};
export function renderIndexHtml(opts: Record<string, any>): string;
export function packMirror(opts: Record<string, any>): Promise<Record<string, any>>;
export function verifyMirror(rootDir: string, opts?: Record<string, any>): Promise<Record<string, any>>;
export function resolveAllowlistedAsset(rawUrl: string, allowlist: Set<string> | Map<string, any>): any;
export function parseByteRange(rangeHeader: string, totalSize: number): Record<string, any>;
export function createMirrorHandler(opts: Record<string, any>): any;
export function startMirrorServer(opts: Record<string, any>): Promise<{
  port: number;
  urls: string[];
  close(): Promise<void>;
  [key: string]: any;
}>;
