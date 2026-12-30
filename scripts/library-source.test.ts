import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { windowOnTop } from "../src/components/library/libraryRemote";
import { createReviewSim } from "../src/ipc/reviewSim";
import {
  clipTitle,
  collectLibraryMoments,
  filterLibraryTakes,
  formatTimecode,
  groupTakesByDay,
} from "../src/lib/librarySource";
import type { MetaBody } from "../src/types/takeMeta";
import { parsePackReply, parsePackRequest } from "../src/types/packs";
import { parseReviewReply, parseReviewRequest } from "../src/types/review";

const reviewGolden = JSON.parse(
  readFileSync(new URL("./fixtures/delay-review.json", import.meta.url), "utf8"),
);
const packsGolden = JSON.parse(
  readFileSync(new URL("./fixtures/delay-packs.json", import.meta.url), "utf8"),
);

describe("LibrarySource port and reviewSim", () => {
  test("golden review and pack fixtures parse cleanly", () => {
    for (const req of reviewGolden.requests) expect(parseReviewRequest(req)).toEqual(req);
    for (const rep of reviewGolden.replies) expect(parseReviewReply(rep)).toEqual(rep);
    for (const req of packsGolden.requests) expect(parsePackRequest(req)).toEqual(req);
    for (const rep of packsGolden.replies) expect(parsePackReply(rep)).toEqual(rep);
  });

  test("DVR sim satisfies strict review and pack contracts including server GOP snap and two-step export", async () => {
    const sim = createReviewSim("dvr");
    const desc = await sim.reviewPort.step({ op: "describe" });
    expect(desc.kind).toBe("ready");

    const listed = await sim.reviewPort.step({ op: "list" });
    expect(listed.kind).toBe("takes");
    if (listed.kind !== "takes") throw new Error("expected takes");
    const first = listed.takes[0];

    const grant = await sim.reviewPort.step({ op: "open_media", take_id: first.take_id });
    expect(grant.kind).toBe("media_grant");

    const snapped = await sim.reviewPort.step({
      op: "set_trim",
      take_id: first.take_id,
      expected_revision: first.trim_revision,
      trim_start_ms: 1230,
      trim_end_ms: 5710,
    });
    expect(snapped.kind).toBe("trimmed");
    if (snapped.kind !== "trimmed") throw new Error("expected trimmed");
    expect(snapped.take.trim_start_ms).toBe(1000);
    expect(snapped.take.trim_end_ms).toBe(6000);
    expect(snapped.take.trimmed).toBe(true);
    expect(snapped.take.trim_revision).toBe("1");

    const prep = await sim.reviewPort.step({
      op: "prepare_export",
      take_id: first.take_id,
      expected_revision: snapped.take.trim_revision,
    });
    expect(prep.kind).toBe("export_prepared");
    if (prep.kind !== "export_prepared") throw new Error("expected export_prepared");

    const denied = await sim.reviewPort.step({
      op: "confirm_export",
      release_token: prep.release_token,
      take_id: first.take_id,
      expected_revision: snapped.take.trim_revision,
      consent_confirmed: false,
    });
    expect(denied.kind).toBe("rejected");

    const exported = await sim.reviewPort.step({
      op: "confirm_export",
      release_token: prep.release_token,
      take_id: first.take_id,
      expected_revision: snapped.take.trim_revision,
      consent_confirmed: true,
    });
    expect(exported.kind).toBe("exported");
    if (exported.kind !== "exported") throw new Error("expected exported");
    expect(exported.take.release_authorized).toBe(true);
    expect(exported.take.release_count).toBe(1);

    const reset = await sim.reviewPort.step({
      op: "reset_trim",
      take_id: first.take_id,
      expected_revision: snapped.take.trim_revision,
    });
    expect(reset.kind).toBe("trimmed");
    if (reset.kind !== "trimmed") throw new Error("expected trimmed reset");
    expect(reset.take.trimmed).toBe(false);

    const packsDesc = await sim.packPort.step({ op: "describe" });
    expect(packsDesc.kind).toBe("packs");
    if (packsDesc.kind !== "packs") throw new Error("expected packs");
    expect(packsDesc.packs[0].enabled).toBe(false);

    const enabled = await sim.packPort.step({ op: "set_enabled", pack_id: "diving-forge", enabled: true });
    expect(enabled.kind).toBe("pack_updated");
    const anns = await sim.packPort.step({ op: "list_annotations", pack_id: "diving-forge" });
    expect(anns.kind).toBe("annotations");
    if (anns.kind !== "annotations") throw new Error("expected annotations");
    expect(anns.annotations.length).toBe(3);
    for (const ann of anns.annotations) {
      expect(sim.packs[0].validData(ann.data)).toBe(true);
    }

    const sumPrep = await sim.packPort.step({ op: "prepare_summary_export", pack_id: "diving-forge", format: "csv" });
    expect(sumPrep.kind).toBe("summary_export_prepared");
    if (sumPrep.kind !== "summary_export_prepared") throw new Error("expected summary_export_prepared");
    const sumDone = await sim.packPort.step({
      op: "confirm_summary_export",
      pack_id: "diving-forge",
      export_token: sumPrep.export_token,
      consent_confirmed: true,
    });
    expect(sumDone.kind).toBe("summary_exported");
  });

  test("Creator sim renders creator takes with zero diving pack registrations", async () => {
    const sim = createReviewSim("creator");
    expect(sim.packs).toEqual([]);
    const listed = await sim.reviewPort.step({ op: "list" });
    expect(listed.kind).toBe("takes");
    if (listed.kind !== "takes") throw new Error("expected takes");
    const titles = listed.takes.map((t, i) => clipTitle(t, listed.takes.length - i, sim));
    expect(titles.join(" ").toLowerCase()).not.toContain("dive");
    expect(titles[0]).toBe("Intro hook, take 3");

    const packs = await sim.packPort.step({ op: "describe" });
    expect(packs.kind).toBe("packs");
    if (packs.kind !== "packs") throw new Error("expected packs");
    expect(packs.packs).toEqual([]);
  });

  test("day grouping, filtering and timecode formatting work cleanly", async () => {
    const sim = createReviewSim("dvr");
    const listed = await sim.reviewPort.step({ op: "list" });
    if (listed.kind !== "takes") throw new Error("expected takes");
    const groups = groupTakesByDay(listed.takes);
    expect(groups.length).toBe(2);
    expect(groups[0].title).toBe("Today");
    expect(groups[1].title).toBe("Yesterday");

    const numbers = new Map(listed.takes.map((t, i, all) => [t.take_id, all.length - i]));
    const trimmed = filterLibraryTakes(listed.takes, { query: "", state: "trimmed", numbers, source: sim });
    expect(trimmed.length).toBe(2);
    const released = filterLibraryTakes(listed.takes, { query: "", state: "released", numbers, source: sim });
    expect(released.length).toBe(1);
    const searched = filterLibraryTakes(listed.takes, { query: "clip 4", state: "all", numbers, source: sim });
    expect(searched.length).toBe(1);

    expect(formatTimecode(8400, true)).toBe("0:08.4");
    expect(formatTimecode(8400, false)).toBe("0:08");

    const metaMap = new Map<string, MetaBody>([
      [
        listed.takes[0].take_id,
        {
          keep_status: "good",
          title: "Opening clean run",
          note: "Hold tempo",
          tags: ["keeper"],
          markers: [{ kind: "highlight", at_ms: 2100, label: "Clean start" }],
        },
      ],
    ]);
    const metaForTake = (id: string) => metaMap.get(id);
    expect(clipTitle(listed.takes[0], 4, sim, metaForTake(listed.takes[0].take_id))).toBe("Opening clean run");
    expect(filterLibraryTakes(listed.takes, { query: "", state: "good", numbers, source: sim, metaForTake }).length).toBe(1);
    expect(filterLibraryTakes(listed.takes, { query: "", state: "moments", numbers, source: sim, metaForTake }).length).toBe(1);
    expect(filterLibraryTakes(listed.takes, { query: "keeper", state: "all", numbers, source: sim, metaForTake }).length).toBe(1);
    expect(filterLibraryTakes(listed.takes, { query: "clean start", state: "all", numbers, source: sim, metaForTake }).length).toBe(1);
    const moments = collectLibraryMoments(listed.takes, numbers, sim, metaForTake);
    expect(moments).toEqual([
      {
        takeId: listed.takes[0].take_id,
        clipTitle: "Opening clean run",
        kind: "highlight",
        atMs: 2100,
        label: "Clean start",
      },
    ]);
  });

  test("windowOnTop ignores an ancestor overlay wrapping Library while detecting dialogs and sibling overlays", () => {
    const prevDoc = globalThis.document;
    const within = { contains: () => false } as unknown as Element;
    const wrapper = { contains: (node: unknown) => node === within } as unknown as Element;
    const siblingOverlay = { contains: () => false } as unknown as Element;
    const childDialog = { contains: () => false } as unknown as Element;
    let found: Element[] = [];
    (globalThis as unknown as { document: unknown }).document = {
      querySelectorAll: () => found,
    };
    try {
      found = [wrapper];
      expect(windowOnTop(within)).toBe(false);
      found = [wrapper, siblingOverlay];
      expect(windowOnTop(within)).toBe(true);
      found = [wrapper, childDialog];
      expect(windowOnTop(within)).toBe(true);
    } finally {
      (globalThis as unknown as { document: unknown }).document = prevDoc;
    }
  });
});
