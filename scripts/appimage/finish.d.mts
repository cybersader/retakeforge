export const SYSTEM_LIBRARIES: string[];
export const PLUGINS: string[];
export const PROSE_LICENSES: Record<string, string[]>;
export function licenseNames(text: string): string[] | null;
export function problems(file: {
  files: string[];
  links?: string[];
  elf: Record<string, string[]>;
  listed: Map<string, string>;
}): string[];
export function payloadOffset(header: Buffer): number;
