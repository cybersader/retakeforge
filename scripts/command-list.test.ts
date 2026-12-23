import { describe, expect, test } from "bun:test";
import { dedupeCommands, resolveCommand, type ListedCommand } from "../src/lib/commandList";

interface Cmd extends ListedCommand {
  title: string;
  from: string;
}

const appFrame = (id: string, globalEligible = true): Cmd => ({
  id,
  title: `${id} (app)`,
  from: "AppFrame",
  globalEligible,
});
const catalog = (id: string): Cmd => ({ id, title: `${id} (catalog)`, from: "catalog" });

describe("dedupeCommands", () => {
  test("keeps one row per id, in first-registration order", () => {
    const rows = dedupeCommands([
      appFrame("capture.rewind"),
      catalog("capture.rewind"),
      catalog("capture.good"),
    ]);
    expect(rows.map((c) => c.id)).toEqual(["capture.rewind", "capture.good"]);
  });

  test("the last registration wins for behavior, title and origin", () => {
    const [row] = dedupeCommands([appFrame("capture.pause"), catalog("capture.pause")]);
    expect(row.from).toBe("catalog");
    expect(row.title).toBe("capture.pause (catalog)");
  });

  test("globalEligible survives a later registration that omits it", () => {
    const [row] = dedupeCommands([appFrame("capture.marker"), catalog("capture.marker")]);
    expect(row.globalEligible).toBe(true);
    expect(row.from).toBe("catalog");
  });

  test("a later explicit eligibility value wins in either direction", () => {
    const [late] = dedupeCommands([catalog("capture.retry"), appFrame("capture.retry")]);
    expect(late.globalEligible).toBe(true);
    const [triple] = dedupeCommands([
      appFrame("capture.retry"),
      catalog("capture.retry"),
      catalog("capture.retry"),
    ]);
    expect(triple.globalEligible).toBe(true);
  });

  test("a command no registration marks eligible stays ineligible", () => {
    const [row] = dedupeCommands([catalog("capture.seg.next"), catalog("capture.seg.next")]);
    expect(row.globalEligible).toBeUndefined();
  });

  test("input registrations are not mutated", () => {
    const later = catalog("capture.take");
    dedupeCommands([appFrame("capture.take"), later]);
    expect(later.globalEligible).toBeUndefined();
  });

  test("an explicit false blocks an older eligible registration", () => {
    const [row] = dedupeCommands([appFrame("take.transcribe", true), { ...catalog("take.transcribe"), globalEligible: false }]);
    expect(row.globalEligible).toBe(false);
  });

  test("resolveCommand selects the last handler even when it blocks global dispatch", () => {
    const older = { ...appFrame("capture.rewind", true), run: "legacy" };
    const newer = { ...catalog("capture.rewind"), globalEligible: false, run: "project" };
    const resolved = resolveCommand([older, newer], "capture.rewind");
    expect(resolved?.run).toBe("project");
    expect(resolved?.globalEligible).toBe(false);
  });
});
