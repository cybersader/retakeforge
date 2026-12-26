import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { createRoot } from "solid-js";
import { createReviewSim } from "../src/ipc/reviewSim";
import { createPrivateReview } from "../src/lib/privateReview";
import { createTakeThumbs } from "../src/lib/takeThumbs";
import {
  MAX_GOPS,
  MAX_STRIP_TILES,
  parseThumbReply,
  parseThumbRequest,
  pickPosterGop,
  sampleStrip,
  type ThumbReply,
  type ThumbRequest,
} from "../src/types/takeThumb";

const thumbGolden = JSON.parse(
  readFileSync(new URL("./fixtures/delay-thumb.json", import.meta.url), "utf8"),
);

const TAKE_1 = "44444444444444444444444444444444";
const TAKE_2 = "55555555555555555555555555555555";

describe("review_thumb_step v1 contract and scheduler", () => {
  test("a clip that left the screen does not delay the visible ones", async () => {
    await new Promise<void>((resolve, reject) => createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        const asked: string[] = [];
        const port = { step: (req: ThumbRequest) => {
          if (req.op !== "close") asked.push(req.take_id);
          return sim.thumbPort.step(req);
        } };
        const thumbs = createTakeThumbs(review, port);
        const gone = Array.from({ length: 1000 }, (_, i) => i.toString(16).padStart(32, "a"));
        for (const id of gone) thumbs.ensurePoster(id as typeof TAKE_1, 0, 8400);
        thumbs.ensureStrip(TAKE_2, 1);
        for (const id of [...gone, TAKE_2]) thumbs.dropPoster(id);
        thumbs.ensurePoster(TAKE_1, 0, 8400);
        const deadline = Date.now() + 2000;
        while (Date.now() < deadline && (!thumbs.posterFor(TAKE_1, 0, 8400) || !thumbs.stripTilesFor(TAKE_2).length)) await new Promise(r => setTimeout(r, 5));
        expect(thumbs.posterFor(TAKE_1, 0, 8400)).toBeDefined();
        expect(thumbs.stripTilesFor(TAKE_2).length).toBeGreaterThan(0);
        expect(asked.filter(id => gone.includes(id)).length).toBeLessThanOrEqual(1); // The one already on its way.
        thumbs.close();
        dispose();
        resolve();
      } catch (error) {
        dispose();
        reject(error);
      }
    }));
  });

  test("golden fixture parses strictly and rejects malformed frames or non-monotonic strips", () => {
    expect(thumbGolden.requests.length).toBe(4);
    expect(thumbGolden.replies.length).toBe(22);
    for (const req of thumbGolden.requests) expect(parseThumbRequest(req)).toEqual(req);
    for (const rep of thumbGolden.replies) expect(parseThumbReply(rep)).toEqual(rep);

    expect(() => parseThumbRequest({ op: "tile", take_id: TAKE_1, gop: MAX_GOPS, size: "tile" })).toThrow();
    expect(() =>
      parseThumbReply({
        kind: "indexed",
        take_id: TAKE_1,
        duration_ms: 2000,
        frames: [
          { gop: 0, start_ms: 0, end_ms: 1000 },
          { gop: 1, start_ms: 1000, end_ms: 2000 },
        ],
        strip: [1, 1],
      }),
    ).toThrow();
  });

  test("sampleStrip matches Rust shared vectors and pickPosterGop follows trim range", () => {
    for (let n = 0; n <= MAX_GOPS; n++) {
      const s = sampleStrip(n, MAX_STRIP_TILES);
      expect(s.length).toBe(Math.min(n, MAX_STRIP_TILES));
      for (let i = 1; i < s.length; i++) expect(s[i]).toBeGreaterThan(s[i - 1]);
    }
    expect(sampleStrip(2, 12)).toEqual([0, 1]);
    expect(sampleStrip(13, 12)).toEqual([0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12]);
    expect(sampleStrip(17, 12)).toEqual([0, 2, 3, 4, 6, 7, 9, 10, 12, 13, 14, 16]);
    expect(sampleStrip(90, 12)).toEqual([3, 11, 18, 26, 33, 41, 48, 56, 63, 71, 78, 86]);

    const frames = [
      { gop: 0, start_ms: 0, end_ms: 500 },
      { gop: 1, start_ms: 500, end_ms: 1000 },
      { gop: 2, start_ms: 1000, end_ms: 1500 },
    ];
    expect(pickPosterGop(frames, 0, 1500)).toBe(0);
    expect(pickPosterGop(frames, 1000, 1500)).toBe(2);
  });

  test("single-flight queue, busy backoff, trim poster selection, and close cleanup", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        let active = 0;
        let maxConcurrent = 0;
        let busyOnce = true;
        let closedCalled = false;
        const port = {
          async step(req: ThumbRequest): Promise<ThumbReply> {
            if (req.op === "close") {
              closedCalled = true;
              return sim.thumbPort.step(req);
            }
            active++;
            maxConcurrent = Math.max(maxConcurrent, active);
            try {
              await new Promise(r => setTimeout(r, 4));
              if (busyOnce && req.op === "tile") {
                busyOnce = false;
                return { kind: "rejected", code: "busy", message: "Thumbnails are busy. Try again shortly." };
              }
              return sim.thumbPort.step(req);
            } finally {
              active--;
            }
          },
        };

        const thumbs = createTakeThumbs(review, port);
        thumbs.ensurePoster(TAKE_1, 0, 8400);
        thumbs.ensurePoster(TAKE_2, 1000, 5500);
        thumbs.ensureStrip(TAKE_1, 1);

        const deadline = Date.now() + 2000;
        while (
          Date.now() < deadline &&
          (!thumbs.posterFor(TAKE_1, 0, 8400) ||
            !thumbs.posterFor(TAKE_2, 1000, 5500) ||
            thumbs.stripTilesFor(TAKE_1).some(t => !t.src))
        ) {
          await new Promise(r => setTimeout(r, 10));
        }

        expect(maxConcurrent).toBe(1);
        const p1 = thumbs.posterFor(TAKE_1, 0, 8400);
        const p2 = thumbs.posterFor(TAKE_2, 1000, 5500);
        expect(p1?.startsWith("data:image/jpeg;base64,")).toBe(true);
        expect(p2?.startsWith("data:image/jpeg;base64,")).toBe(true);
        expect(p1).not.toBe(p2);

        const strip = thumbs.stripTilesFor(TAKE_1);
        expect(strip.length).toBe(12);
        const uniqueStrip = new Set(strip.map(t => t.src));
        expect(uniqueStrip.size).toBe(12);

        thumbs.close();
        expect(thumbs.tiles().size).toBe(0);
        expect(thumbs.indexes().size).toBe(0);
        expect(closedCalled).toBe(true);
      } finally {
        dispose();
      }
    });
  });

  test("privacy refusal clears all cached thumbnails immediately and revokes review", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        let blockNext = false;
        const thumbs = createTakeThumbs(review, {
          async step(req: ThumbRequest): Promise<ThumbReply> {
            if (blockNext && req.op !== "close") {
              return {
                kind: "rejected",
                code: "mirrored_display",
                message: "Private review is unavailable on the mirrored display.",
              };
            }
            return sim.thumbPort.step(req);
          },
        });

        thumbs.ensurePoster(TAKE_1, 0, 8400);
        const deadline = Date.now() + 1000;
        while (Date.now() < deadline && !thumbs.posterFor(TAKE_1, 0, 8400)) {
          await new Promise(r => setTimeout(r, 5));
        }
        expect(thumbs.tiles().size).toBe(1);

        blockNext = true;
        thumbs.ensurePoster(TAKE_2, 1000, 5500);
        const deadline2 = Date.now() + 1000;
        while (Date.now() < deadline2 && review.availability() === "ready") {
          await new Promise(r => setTimeout(r, 5));
        }

        expect(review.availability()).toBe("blocked");
        expect(thumbs.tiles().size).toBe(0);
        expect(thumbs.indexes().size).toBe(0);
      } finally {
        dispose();
      }
    });
  });

  test("clearMemory during busy backoff settles drain so subsequent ensurePoster still loads", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        let returnBusy = true;
        let busySeen = false;
        const thumbs = createTakeThumbs(review, {
          async step(req: ThumbRequest): Promise<ThumbReply> {
            if (returnBusy && req.op === "tile") {
              busySeen = true;
              return { kind: "rejected", code: "busy", message: "Thumbnails are busy. Try again shortly." };
            }
            return sim.thumbPort.step(req);
          },
        });

        thumbs.ensurePoster(TAKE_1, 0, 8400);
        const waitBusy = Date.now() + 1000;
        while (Date.now() < waitBusy && !busySeen) {
          await new Promise(r => setTimeout(r, 5));
        }
        expect(busySeen).toBe(true);

        // Interrupt mid-backoff, then allow traffic again and request a fresh poster
        thumbs.clearMemory();
        returnBusy = false;
        thumbs.ensurePoster(TAKE_2, 1000, 5500);

        const waitRecovered = Date.now() + 1500;
        while (Date.now() < waitRecovered && !thumbs.posterFor(TAKE_2, 1000, 5500)) {
          await new Promise(r => setTimeout(r, 10));
        }
        expect(thumbs.posterFor(TAKE_2, 1000, 5500)?.startsWith("data:image/jpeg;base64,")).toBe(true);
      } finally {
        dispose();
      }
    });
  });
});
