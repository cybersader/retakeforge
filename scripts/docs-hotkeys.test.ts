import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";
import { ACTION_CATALOG } from "../src/lib/actionCatalog";
import { globalBindings } from "../src/lib/globalKeymap";
import { shellUtilityCommands } from "../src/lib/shellCommands";

const root = path.resolve(import.meta.dir, "..");
const read = (rel: string) => fs.readFileSync(path.join(root, rel), "utf8");

function formatDocKey(combo: string, isMac: boolean): string {
  const names: Record<string, string> = {
    arrowleft: "Left",
    arrowright: "Right",
    arrowup: "Up",
    arrowdown: "Down",
    space: "Space",
    escape: "Esc",
  };
  return combo
    .split("+")
    .map((part) => {
      const k = part.trim().toLowerCase();
      if (k === "mod") return isMac ? "Cmd" : "Ctrl";
      if (k === "meta" || k === "super") return isMac ? "Cmd" : "Meta";
      if (k === "ctrl") return "Ctrl";
      if (k === "shift") return "Shift";
      if (k === "alt") return isMac ? "Option" : "Alt";
      if (names[k]) return names[k];
      if (/^f\d{1,2}$/.test(k)) return k.toUpperCase();
      return k.length === 1 ? k.toUpperCase() : k;
    })
    .join("+");
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function hasBoldKey(doc: string, label: string): boolean {
  const exact = new RegExp(`\\*\\*${escapeRegExp(label)}\\*\\*`);
  if (exact.test(doc)) return true;
  // Backslash in Markdown tables is written as `\\`.
  if (label === "\\") return /\*\*\\\\\*\*/.test(doc);
  return false;
}

describe("hotkey documentation matches app code", () => {
  const hotkeysDoc = read("docs-site/src/content/docs/reference/hotkeys.md");
  const shortcutsDoc = read("docs-site/src/content/docs/guides/keyboard-shortcuts.md");

  test("ACTION_CATALOG default keys appear in both hotkeys.md and keyboard-shortcuts.md", () => {
    for (const entry of ACTION_CATALOG) {
      for (const combo of entry.defaultKeys) {
        const winLinux = formatDocKey(combo, false);
        expect(hasBoldKey(hotkeysDoc, winLinux)).toBe(true);
        expect(hasBoldKey(shortcutsDoc, winLinux)).toBe(true);
      }
    }
  });

  test("globalKeymap defaults appear for Windows/Linux and macOS in hotkeys.md", () => {
    const defaults = globalBindings();
    for (const combo of Object.values(defaults)) {
      const winLinux = formatDocKey(combo, false);
      const mac = formatDocKey(combo, true);
      expect(hasBoldKey(hotkeysDoc, winLinux)).toBe(true);
      expect(hasBoldKey(hotkeysDoc, mac)).toBe(true);
    }
  });

  test("AppFrame, shell utility, and mode default keys appear in hotkeys.md", () => {
    const shellKeys = shellUtilityCommands({
      openHelp: () => {},
      toggleModuleLabels: () => {},
    }).flatMap((c) => c.keys ?? []);

    const sourceFiles = [
      "src/components/AppFrame.tsx",
      "src/components/modes/CaptureEdit.tsx",
      "src/components/modes/ExportPrep.tsx",
      "src/components/modes/Cull.tsx",
      "src/components/modes/Review.tsx",
      "src/components/modes/Compare.tsx",
    ];

    const registeredKeys = new Set<string>(shellKeys);
    for (const rel of sourceFiles) {
      const src = read(rel);
      for (const match of src.matchAll(/keys:\s*\[([^\]]*)\]/g)) {
        for (const item of match[1].matchAll(/"([^"]+)"/g)) {
          const val = item[1].replace(/\\\\/g, "\\");
          registeredKeys.add(val);
        }
      }
    }
    // AppFrame registers mode.1..4 dynamically via `mod+${m.key}`.
    for (const digit of ["1", "2", "3", "4"]) registeredKeys.add(`mod+${digit}`);

    for (const combo of registeredKeys) {
      const winLinux = formatDocKey(combo, false);
      const mac = formatDocKey(combo, true);
      expect(hasBoldKey(hotkeysDoc, winLinux)).toBe(true);
      expect(hasBoldKey(hotkeysDoc, mac)).toBe(true);
    }
  });
});
