import { describe, expect, test } from "bun:test";
import { isRegistrableCombo, normalizeCombo } from "../src/lib/globalKeymap";

// A persisted modifier-only binding (such as `resume: "super"` from an older build)
// could be registered with the desktop and steal another toggle chord. Load-time
// sanitation plus a backend refusal guard close that path. See globalKeymap.ts and
// global_shortcuts.rs.
describe("isRegistrableCombo", () => {
  test("accepts real chords", () => {
    expect(isRegistrableCombo("meta+shift+f")).toBe(true);
    expect(isRegistrableCombo("mod+shift+r")).toBe(true);
    expect(isRegistrableCombo("ctrl+alt+f10")).toBe(true);
    expect(isRegistrableCombo("f13")).toBe(true);
    expect(isRegistrableCombo("numpad1")).toBe(true);
    expect(isRegistrableCombo("Meta+Shift+F")).toBe(true); // case-insensitive tokens
  });

  test("refuses modifier-only combos", () => {
    expect(isRegistrableCombo("super")).toBe(false);
    expect(isRegistrableCombo("meta")).toBe(false);
    expect(isRegistrableCombo("meta+ctrl")).toBe(false);
    expect(isRegistrableCombo("mod+shift")).toBe(false);
    expect(isRegistrableCombo("")).toBe(false);
    expect(isRegistrableCombo("   ")).toBe(false);
  });

  test("refuses non-strings and modifier-orphan shapes", () => {
    expect(isRegistrableCombo(undefined)).toBe(false);
    expect(isRegistrableCombo(null)).toBe(false);
    expect(isRegistrableCombo(42)).toBe(false);
    expect(isRegistrableCombo({})).toBe(false);
    expect(isRegistrableCombo("shift+")).toBe(false); // trailing separator: no key token
    expect(isRegistrableCombo("++")).toBe(false);
  });

  test("normalizes to canonical order: modifiers first, key last", () => {
    // 2026-09-16: the held-modifier union produced "shift+f+meta"; the backend reads the
    // LAST token as the key and refused it as modifier-only.
    expect(normalizeCombo("shift+f+meta")).toBe("meta+shift+f");
    expect(normalizeCombo("f+ctrl")).toBe("ctrl+f");
    expect(normalizeCombo("alt+shift+meta+x")).toBe("meta+alt+shift+x");
    expect(normalizeCombo("f")).toBe("f");
    expect(normalizeCombo("Meta+Shift+F")).toBe("meta+shift+f");
  });
});
