import { readFileSync } from "node:fs";

const values: Record<string, string[]> = JSON.parse(readFileSync(new URL("./replay-settings.json", import.meta.url), "utf8"));
const deinterlaceOk = (value: string) => {
  if (value === "") return true;
  const parts = value.split(",");
  return parts.length <= 16 && new Set(parts).size === parts.length && parts.every(id => /^[0-9a-f]{64}$/.test(id));
};
/** As in start_settings.rs, "delaySeconds" also takes every other possible length. */
const fits = (name: string, value: string) => !!values[name]?.includes(value) ||
  (name === "learnedHints" && /^[01]{13}$/.test(value)) ||
  (name === "deinterlaceCameras" && deinterlaceOk(value)) ||
  (name === "delaySeconds" && /^\d{1,6}(\.\d{1,3})?$/.test(value) && Number(value) >= 4 && Number(value) <= 45);
type Choices = Record<string, string>;
export const usualChoices = (): Choices => Object.fromEntries(Object.entries(values).map(([name, all]) => [name, all[0]]));

/** A stand-in for start_settings.rs. Only `file` is still there after `boot`, which is a new start of the app. */
export class NativeStartSettings {
  file: string | undefined;
  /** The disk takes nothing. */
  full = false;
  /** Nobody else sees the screen. */
  private = true;
  writes: string[] = [];
  private revision = 0;
  private chosen: Choices = {};
  private stored: Choices = {};
  private readable = true;

  constructor(file?: string) { this.file = file; this.boot(); }
  boot() {
    let settings: Record<string, unknown> | undefined;
    try { settings = JSON.parse(this.file ?? "").settings; } catch { /* Damaged, or nothing there. */ }
    const next: Choices = { ...usualChoices(), ...(this.file === undefined ? {} : { adjustOnTv: "off" }) };
    for (const [name, value] of Object.entries(settings ?? {})) if (fits(name, value as string)) next[name] = value as string;
    this.revision = 0;
    this.readable = this.file === undefined || !!settings;
    this.chosen = next;
    this.stored = { ...next };
  }
  read() { return { revision: this.revision, chosen: { ...this.chosen }, stored: { ...this.stored }, readable: this.readable }; }
  set(name: string, value: string) {
    this.revision++;
    if (fits(name, value) && (name !== "adjustOnTv" || value === "off" || this.private)) {
      this.writes.push(`${name}=${value}`);
      this.chosen[name] = value;
      if (!this.full) {
        this.file = JSON.stringify({ version: 1, settings: this.chosen });
        this.stored = { ...this.chosen };
        this.readable = true;
      }
    }
    return this.read();
  }
}
