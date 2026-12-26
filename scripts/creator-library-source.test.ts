import { describe, expect, test } from "bun:test";
import { createRoot } from "solid-js";
import { demoProject } from "../src/demo/sampleProject";
import { makeSimSource } from "../src/ipc/simSource";
import { createCreatorLibrarySource } from "../src/lib/creatorLibrarySource";
import { createPrivateReview } from "../src/lib/privateReview";
import { makeProjectStore } from "../src/state/projectStore";
import { isHex, type Hex } from "../src/types/delayLoop";
import type { Project } from "../src/types/primitives";
import { MAX_GOPS, MAX_STRIP_TILES } from "../src/types/takeThumb";

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.has(key) ? map.get(key)! : null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, String(value));
    },
  };
}

function withStore<T>(
  seed: Project,
  fn: (proj: ReturnType<typeof makeProjectStore>) => Promise<T> | T,
  source?: Parameters<typeof makeProjectStore>[1],
): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    createRoot(dispose => {
      const proj = makeProjectStore(seed, source);
      Promise.resolve()
        .then(() => fn(proj))
        .then(
          val => {
            dispose();
            resolve(val);
          },
          err => {
            dispose();
            reject(err);
          },
        );
    });
  });
}

describe("createCreatorLibrarySource", () => {
  test("lists all demoProject takes with deterministic hex IDs, segment grouping, and zero DVR/pack chrome", async () => {
    const storage = createMemoryStorage();
    const expectedTotal = demoProject.segments.flatMap(s => s.takes).length;

    await withStore(demoProject, async proj => {
      const source = createCreatorLibrarySource(proj, { liveMedia: false, storage });

      expect(source.kind).toBe("creator");
      expect(source.packs).toEqual([]);
      expect(source.capabilities?.exportRelease).toBe(false);
      expect(source.backLabel).toBe("Back to Forge");
      expect(source.subtitle).toBe(demoProject.name);
      expect(source.emptyMessage).toBe("No recorded takes yet.");
      expect(source.syntheticVideo).toBe(true);

      const packsReply = await source.packPort.step({ op: "describe" });
      expect(packsReply).toEqual({ kind: "packs", packs: [], library_ready: true });

      const desc = await source.reviewPort.step({ op: "describe" });
      expect(desc).toEqual({
        kind: "ready",
        saved_count: expectedTotal,
        min_trim_ms: 500,
        library_ready: true,
        only_tv: false,
      });

      const listed = await source.reviewPort.step({ op: "list" });
      expect(listed.kind).toBe("takes");
      if (listed.kind !== "takes") throw new Error("expected takes");
      expect(listed.takes.length).toBe(expectedTotal);

      const ids = new Set(listed.takes.map(t => t.take_id));
      expect(ids.size).toBe(expectedTotal);
      for (const take of listed.takes) {
        expect(isHex(take.take_id)).toBe(true);
        expect(take.take_id.startsWith("c0")).toBe(true);
        expect(take.release_authorized).toBe(false);
        expect(take.release_count).toBe(0);
      }

      const groups = source.groupTakes!(listed.takes);
      expect(groups.map(g => g.title)).toEqual([
        "Intro",
        "Problem hook",
        "Demo walkthrough",
        "Pricing",
        "Q&A",
        "Wrap-up",
        "Outro / CTA",
      ]);
      expect(groups[0].takes.length).toBe(3);
      expect(source.labelForTake!(groups[0].takes[0], 1)).toBe("Intro, Take 1");
      expect(source.labelForTake!(groups[0].takes[1], 2)).toBe("Intro, Take 2");
      expect(source.sectionForTake!(groups[0].takes[0])).toBe("Intro");
    });
  });

  test("prefers unique 32-char lowercase hex takeOwnershipId and falls back cleanly on missing or duplicate IDs", async () => {
    const storage = createMemoryStorage();
    const customProject = structuredClone(demoProject);
    const uniqueOwner = "aabbccddeeff00112233445566778899";
    const dupOwner = "11223344556677889900aabbccddeeff";
    customProject.segments[0].takes[0].takeOwnershipId = uniqueOwner;
    customProject.segments[0].takes[1].takeOwnershipId = dupOwner;
    customProject.segments[0].takes[2].takeOwnershipId = dupOwner;

    await withStore(customProject, async proj => {
      const source = createCreatorLibrarySource(proj, { liveMedia: false, storage });
      const listed = await source.reviewPort.step({ op: "list" });
      if (listed.kind !== "takes") throw new Error("expected takes");

      const introGroup = source.groupTakes!(listed.takes)[0];
      expect(introGroup.takes[0].take_id).toBe(uniqueOwner);
      expect(introGroup.takes[1].take_id).not.toBe(dupOwner);
      expect(introGroup.takes[2].take_id).not.toBe(dupOwner);
      expect(introGroup.takes[1].take_id).not.toBe(introGroup.takes[2].take_id);
      expect(introGroup.takes[1].take_id.startsWith("c0")).toBe(true);
      expect(introGroup.takes[2].take_id.startsWith("c0")).toBe(true);
    });
  });

  test("syncs Keep status through projectStore actions and preserves take.state on unreviewed clear", async () => {
    const storage = createMemoryStorage();

    await withStore(demoProject, async proj => {
      const source = createCreatorLibrarySource(proj, { liveMedia: false, storage });
      const listed = await source.reviewPort.step({ op: "list" });
      if (listed.kind !== "takes") throw new Error("expected takes");
      const introTakes = source.groupTakes!(listed.takes)[0].takes;
      const take1Hex = introTakes[0].take_id;
      const take2Hex = introTakes[1].take_id;
      const take3Hex = introTakes[2].take_id;

      const metaList = await source.metaPort.step({ op: "list_meta" });
      expect(metaList.kind).toBe("meta_list");
      if (metaList.kind !== "meta_list") throw new Error("expected meta_list");
      expect(metaList.unreadable).toEqual([]);

      const byId = new Map(metaList.metas.map(m => [m.take_id, m]));
      expect(byId.get(take1Hex)!.body.keep_status).toBe("discarded");
      expect(byId.get(take2Hex)!.body.keep_status).toBe("good");
      expect(byId.get(take3Hex)!.body.keep_status).toBe("discarded");

      const saveGood = await source.metaPort.step({
        op: "set_meta",
        take_id: take1Hex,
        expected_revision: byId.get(take1Hex)!.meta_revision,
        body: { ...byId.get(take1Hex)!.body, keep_status: "good" },
      });
      expect(saveGood.kind).toBe("meta_saved");
      if (saveGood.kind !== "meta_saved") throw new Error("expected meta_saved");
      expect(saveGood.meta.body.keep_status).toBe("good");
      expect(proj.project.segments[0].takes[0].state).toBe("active");

      const saveAlt = await source.metaPort.step({
        op: "set_meta",
        take_id: take1Hex,
        expected_revision: saveGood.meta.meta_revision,
        body: { ...saveGood.meta.body, keep_status: "alternative" },
      });
      expect(saveAlt.kind).toBe("meta_saved");
      if (saveAlt.kind !== "meta_saved") throw new Error("expected meta_saved");
      expect(proj.project.segments[0].takes[0].state).toBe("alternative");

      const clearUnreviewed = await source.metaPort.step({
        op: "set_meta",
        take_id: take1Hex,
        expected_revision: saveAlt.meta.meta_revision,
        body: { ...saveAlt.meta.body, keep_status: "unreviewed", title: "" },
      });
      expect(clearUnreviewed.kind).toBe("meta_saved");
      if (clearUnreviewed.kind !== "meta_saved") throw new Error("expected meta_saved");
      expect(proj.project.segments[0].takes[0].state).toBe("alternative");
      expect(clearUnreviewed.meta.body.keep_status).toBe("alternative");

      const stale = await source.metaPort.step({
        op: "set_meta",
        take_id: take1Hex,
        expected_revision: saveGood.meta.meta_revision,
        body: { ...saveGood.meta.body, title: "Stale write" },
      });
      expect(stale.kind).toBe("rejected");
      if (stale.kind === "rejected") expect(stale.code).toBe("stale_revision");
    });
  });

  test("normalizes unlabeled flag/custom markers to highlight, syncs markers, and persists custom meta + removal tombstones", async () => {
    const storage = createMemoryStorage();
    const project = structuredClone(demoProject);
    const introTake1 = project.segments[0].takes[0];
    introTake1.markers.push(
      {
        id: 901,
        takeId: introTake1.id,
        positionMs: 4000,
        type: "flag",
        label: "",
        createdAt: introTake1.recordedAt,
        modifiedAt: introTake1.recordedAt,
      },
      {
        id: 902,
        takeId: introTake1.id,
        positionMs: 6000,
        type: "custom",
        label: "   ",
        createdAt: introTake1.recordedAt,
        modifiedAt: introTake1.recordedAt,
      },
    );

    await withStore(project, async proj => {
      const source = createCreatorLibrarySource(proj, { liveMedia: false, storage });
      const listed = await source.reviewPort.step({ op: "list" });
      if (listed.kind !== "takes") throw new Error("expected takes");
      const take1Hex = source.groupTakes!(listed.takes)[0].takes[0].take_id;

      const got = await source.metaPort.step({ op: "get_meta", take_id: take1Hex });
      expect(got.kind).toBe("meta");
      if (got.kind !== "meta" || !got.meta) throw new Error("expected meta");

      expect(got.meta.body.markers).toEqual([
        { kind: "highlight", at_ms: 4000, label: "" },
        { kind: "highlight", at_ms: 6000, label: "" },
        { kind: "note", at_ms: 12000, label: "wave" },
        { kind: "chapter", at_ms: 20000, label: "the problem" },
      ]);

      const updated = await source.metaPort.step({
        op: "set_meta",
        take_id: take1Hex,
        expected_revision: got.meta.meta_revision,
        body: {
          keep_status: "good",
          title: "Strong opening hook",
          note: "Use this take for intro",
          tags: ["keeper", "hook"],
          markers: [
            { kind: "chapter", at_ms: 12000, label: "Opening wave" },
            { kind: "highlight", at_ms: 15000, label: "" },
            { kind: "chapter", at_ms: 25000, label: "New chapter" },
          ],
        },
      });
      expect(updated.kind).toBe("meta_saved");
      if (updated.kind !== "meta_saved") throw new Error("expected meta_saved");
      expect(updated.meta.body.title).toBe("Strong opening hook");
      expect(updated.meta.body.note).toBe("Use this take for intro");
      expect(updated.meta.body.tags).toEqual(["keeper", "hook"]);
      expect(updated.meta.body.markers).toEqual([
        { kind: "chapter", at_ms: 12000, label: "Opening wave" },
        { kind: "highlight", at_ms: 15000, label: "" },
        { kind: "chapter", at_ms: 25000, label: "New chapter" },
      ]);

      const storeMarkers = proj.project.segments[0].takes[0].markers;
      const renamedWave = storeMarkers.find(m => m.positionMs === 12000);
      expect(renamedWave?.label).toBe("Opening wave");
      expect(renamedWave?.behavior?.kind).toBe("promote-to-chapter");
      const newChapter = storeMarkers.find(m => m.positionMs === 25000);
      expect(newChapter?.label).toBe("New chapter");
      expect(newChapter?.behavior?.kind).toBe("promote-to-chapter");
      const newHighlight = storeMarkers.find(m => m.positionMs === 15000);
      expect(newHighlight).toBeTruthy();

      const reloadedSource = createCreatorLibrarySource(proj, { liveMedia: false, storage });
      const reloaded = await reloadedSource.metaPort.step({ op: "get_meta", take_id: take1Hex });
      if (reloaded.kind !== "meta" || !reloaded.meta) throw new Error("expected reloaded meta");
      expect(reloaded.meta.body.title).toBe("Strong opening hook");
      expect(reloaded.meta.body.tags).toEqual(["keeper", "hook"]);
      expect(reloaded.meta.body.markers).toEqual([
        { kind: "chapter", at_ms: 12000, label: "Opening wave" },
        { kind: "highlight", at_ms: 15000, label: "" },
        { kind: "chapter", at_ms: 25000, label: "New chapter" },
      ]);
    });
  });

  test("enforces trim MIN_TRIM_MS, strict expected_revision CAS, persistence, and export_unavailable", async () => {
    const storage = createMemoryStorage();

    await withStore(demoProject, async proj => {
      const source = createCreatorLibrarySource(proj, { liveMedia: false, storage });
      const listed = await source.reviewPort.step({ op: "list" });
      if (listed.kind !== "takes") throw new Error("expected takes");
      const first = listed.takes[0];

      const tooShort = await source.reviewPort.step({
        op: "set_trim",
        take_id: first.take_id,
        expected_revision: first.trim_revision,
        trim_start_ms: 1000,
        trim_end_ms: 1300,
      });
      expect(tooShort.kind).toBe("rejected");
      if (tooShort.kind === "rejected") expect(tooShort.code).toBe("invalid_range");

      const trimmed = await source.reviewPort.step({
        op: "set_trim",
        take_id: first.take_id,
        expected_revision: first.trim_revision,
        trim_start_ms: 2000,
        trim_end_ms: 10000,
      });
      expect(trimmed.kind).toBe("trimmed");
      if (trimmed.kind !== "trimmed") throw new Error("expected trimmed");
      expect(trimmed.take.trim_start_ms).toBe(2000);
      expect(trimmed.take.trim_end_ms).toBe(10000);
      expect(trimmed.take.trimmed).toBe(true);
      expect(trimmed.take.trim_revision).toBe("1");

      const stale = await source.reviewPort.step({
        op: "set_trim",
        take_id: first.take_id,
        expected_revision: "0",
        trim_start_ms: 3000,
        trim_end_ms: 9000,
      });
      expect(stale.kind).toBe("rejected");
      if (stale.kind === "rejected") expect(stale.code).toBe("stale_revision");

      const prepExport = await source.reviewPort.step({
        op: "prepare_export",
        take_id: first.take_id,
        expected_revision: trimmed.take.trim_revision,
      });
      expect(prepExport.kind).toBe("rejected");
      if (prepExport.kind === "rejected") expect(prepExport.code).toBe("export_unavailable");

      const confirmExport = await source.reviewPort.step({
        op: "confirm_export",
        release_token: "a".repeat(32) as Hex,
        take_id: first.take_id,
        expected_revision: trimmed.take.trim_revision,
        consent_confirmed: true,
      });
      expect(confirmExport.kind).toBe("rejected");
      if (confirmExport.kind === "rejected") expect(confirmExport.code).toBe("export_unavailable");

      const reset = await source.reviewPort.step({
        op: "reset_trim",
        take_id: first.take_id,
        expected_revision: trimmed.take.trim_revision,
      });
      expect(reset.kind).toBe("trimmed");
      if (reset.kind !== "trimmed") throw new Error("expected reset trimmed");
      expect(reset.take.trimmed).toBe(false);
      expect(reset.take.trim_start_ms).toBe(0);
      expect(reset.take.trim_end_ms).toBe(first.duration_ms);
      expect(reset.take.trim_revision).toBe("2");
    });
  });

  test("filters zero-duration sim takes and preserves list snapshot across recordingTakeId growth", async () => {
    const storage = createMemoryStorage();
    const sim = makeSimSource(60_000);
    try {
      await withStore(
        { ...structuredClone(demoProject), name: "Sim capture", status: "draft", segments: [] },
        async proj => {
          const source = createCreatorLibrarySource(proj, { liveMedia: false, storage });
          const review = createPrivateReview(source.reviewPort);

          proj.actions.startRecording();
          sim.tick();
          await Promise.resolve();

          const beforeFootage = await source.reviewPort.step({ op: "list" });
          expect(beforeFootage.kind).toBe("takes");
          if (beforeFootage.kind !== "takes") throw new Error("expected takes");
          expect(beforeFootage.takes.length).toBe(0);

          sim.tick();
          sim.tick();
          await Promise.resolve();

          expect(await review.checkAvailability()).toBe(true);
          await review.list();
          expect(review.takes().length).toBe(1);
          const snapDuration = review.takes()[0].duration_ms;
          expect(snapDuration).toBeGreaterThan(0);

          sim.tick();
          sim.tick();
          await Promise.resolve();
          expect(proj.project.segments[0].takes[0].durationMs).toBeGreaterThan(snapDuration);

          const grant = await source.reviewPort.step({
            op: "open_media",
            take_id: review.takes()[0].take_id,
          });
          expect(grant.kind).toBe("media_grant");
          if (grant.kind !== "media_grant") throw new Error("expected media_grant");
          expect(grant.duration_ms).toBe(snapDuration);
          expect(grant.bytes).toBe(review.takes()[0].bytes);

          await review.selectTake(review.takes()[0].take_id);
          expect(review.error()).toBe("");
          expect(review.mediaGrant()?.duration_ms).toBe(snapDuration);
          await review.close();
        },
        sim,
      );
    } finally {
      sim.dispose();
    }
  });

  test("downsamples live ThumbPort GOPs above MAX_GOPS and degrades to undecodable when unavailable", async () => {
    const storage = createMemoryStorage();
    const project = structuredClone(demoProject);
    project.segments[0].takes[0].bufferRange = {
      firstGopIndex: 10,
      lastGopIndex: 159,
      startTimestampMs: 0,
      endTimestampMs: 150_000,
    };
    project.segments[0].takes[1].bufferRange = {
      firstGopIndex: 200,
      lastGopIndex: 205,
      startTimestampMs: 0,
      endTimestampMs: 6000,
    };

    const requestedSeqs: number[] = [];
    const fakeJpeg = "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2w==";

    await withStore(project, async proj => {
      const source = createCreatorLibrarySource(proj, {
        liveMedia: true,
        storage,
        getGopDurations: async (firstSeq, lastSeq) => {
          if (firstSeq === 200) return [];
          const out: Array<[number, number]> = [];
          for (let s = firstSeq; s <= lastSeq; s++) out.push([s, 1000]);
          return out;
        },
        fetchThumb: async seq => {
          requestedSeqs.push(seq);
          return seq === 10 || seq === 158 ? fakeJpeg : null;
        },
      });

      expect(source.syntheticVideo).toBe(false);
      const listed = await source.reviewPort.step({ op: "list" });
      if (listed.kind !== "takes") throw new Error("expected takes");
      const introGroup = source.groupTakes!(listed.takes)[0];
      const longTakeHex = introGroup.takes[0].take_id;
      const missingTakeHex = introGroup.takes[1].take_id;

      const media = source.creatorMediaForTake!(longTakeHex);
      expect(media).toEqual({
        firstSeq: 10,
        lastSeq: 159,
        durationMs: 32_000,
        name: "Intro, Take 1",
      });

      const indexed = await source.thumbPort.step({ op: "index", take_id: longTakeHex });
      expect(indexed.kind).toBe("indexed");
      if (indexed.kind !== "indexed") throw new Error("expected indexed");
      expect(indexed.frames.length).toBe(MAX_GOPS);
      expect(indexed.frames[0].gop).toBe(0);
      expect(indexed.frames[0].start_ms).toBe(0);
      expect(indexed.frames[MAX_GOPS - 1].gop).toBe(MAX_GOPS - 1);
      expect(indexed.frames[MAX_GOPS - 1].end_ms).toBe(150_000);
      expect(indexed.strip.length).toBe(MAX_STRIP_TILES);

      const poster = await source.thumbPort.step({
        op: "tile",
        take_id: longTakeHex,
        gop: 0,
        size: "poster",
      });
      expect(poster.kind).toBe("tile");
      if (poster.kind !== "tile") throw new Error("expected tile");
      expect(poster.width).toBe(384);
      expect(poster.height).toBe(216);
      expect(poster.jpeg_b64).toBe("/9j/4AAQSkZJRgABAQAAAQABAAD/2w==");
      expect(requestedSeqs[0]).toBe(10);

      const lastTile = await source.thumbPort.step({
        op: "tile",
        take_id: longTakeHex,
        gop: MAX_GOPS - 1,
        size: "tile",
      });
      expect(lastTile.kind).toBe("tile");
      if (lastTile.kind === "tile") {
        expect(lastTile.width).toBe(192);
        expect(lastTile.height).toBe(108);
      }
      expect(requestedSeqs[1]).toBe(158);

      const nullThumb = await source.thumbPort.step({
        op: "tile",
        take_id: longTakeHex,
        gop: 1,
        size: "tile",
      });
      expect(nullThumb.kind).toBe("rejected");
      if (nullThumb.kind === "rejected") expect(nullThumb.code).toBe("undecodable");

      const emptyIndex = await source.thumbPort.step({ op: "index", take_id: missingTakeHex });
      expect(emptyIndex.kind).toBe("rejected");
      if (emptyIndex.kind === "rejected") expect(emptyIndex.code).toBe("undecodable");
    });
  });
});
