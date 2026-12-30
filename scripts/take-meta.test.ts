import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { createRoot } from "solid-js";
import { createReviewSim } from "../src/ipc/reviewSim";
import { createPrivateReview } from "../src/lib/privateReview";
import { createTakeMeta } from "../src/lib/takeMeta";
import { parseReviewReply, parseReviewRequest } from "../src/types/review";
import {
  emptyMetaBody,
  MAX_MARKER_LABEL_SCALARS,
  MAX_MARKERS,
  MAX_NOTE_SCALARS,
  MAX_TAG_SCALARS,
  MAX_TAGS,
  MAX_TITLE_SCALARS,
  normalizeMetaBody,
  parseMetaReply,
  parseMetaRequest,
  type MetaBody,
  type MetaReply,
  type MetaRequest,
} from "../src/types/takeMeta";

const metaGolden = JSON.parse(readFileSync(new URL("./fixtures/delay-meta.json", import.meta.url), "utf8"));
const reviewGolden = JSON.parse(readFileSync(new URL("./fixtures/delay-review.json", import.meta.url), "utf8"));

const TAKE_ID = "44444444444444444444444444444444";

describe("meta_step v1 contract and controller", () => {
  test("meta golden fixture parses strictly and review golden remains unchanged", () => {
    expect(metaGolden.requests.length).toBe(5);
    expect(metaGolden.replies.length).toBe(24);
    for (const req of metaGolden.requests) expect(parseMetaRequest(req)).toEqual(req);
    for (const rep of metaGolden.replies) expect(parseMetaReply(rep)).toEqual(rep);

    for (const req of reviewGolden.requests) expect(parseReviewRequest(req)).toEqual(req);
    for (const rep of reviewGolden.replies) expect(parseReviewReply(rep)).toEqual(rep);

    expect(() =>
      parseMetaReply({
        kind: "meta_saved",
        meta: {
          take_id: TAKE_ID,
          meta_revision: "0",
          updated_at_utc: "2026-12-19T15:04:05.123Z",
          body: emptyMetaBody(),
        },
      }),
    ).toThrow();
  });

  test("normalizeMetaBody enforces scalar caps, sorting, dedup, and lone surrogate rejection", () => {
    const valid = normalizeMetaBody(
      {
        keep_status: "good",
        title: `  ${"a".repeat(MAX_TITLE_SCALARS)}  `,
        note: `line1\r\n${"b".repeat(MAX_NOTE_SCALARS - 6)}`,
        tags: Array.from({ length: MAX_TAGS }, (_, i) => `t${i}${"x".repeat(MAX_TAG_SCALARS - 3)}`),
        markers: [
          { kind: "note", at_ms: 4000, label: "m".repeat(MAX_MARKER_LABEL_SCALARS) },
          { kind: "highlight", at_ms: 1000, label: "" },
        ],
      },
      6000,
    );
    expect(valid).not.toBeNull();
    expect(valid!.markers[0].at_ms).toBe(1000);
    expect(valid!.note.includes("\r")).toBe(false);

    expect(normalizeMetaBody({ ...emptyMetaBody(), title: "\u0085Opening\u0085" }, 6000)?.title).toBe("Opening");
    expect(normalizeMetaBody({ ...emptyMetaBody(), title: "a".repeat(MAX_TITLE_SCALARS + 1) }, 6000)).toBeNull();
    expect(normalizeMetaBody({ ...emptyMetaBody(), title: "\uD800" }, 6000)).toBeNull();
    expect(normalizeMetaBody({ ...emptyMetaBody(), tags: ["Good", "good"] }, 6000)).toBeNull();
    expect(
      normalizeMetaBody(
        {
          ...emptyMetaBody(),
          markers: Array.from({ length: MAX_MARKERS + 1 }, (_, i) => ({
            kind: "highlight" as const,
            at_ms: i * 10,
            label: "",
          })),
        },
        6000,
      ),
    ).toBeNull();
  });

  test("a given up save frees the next one, and its late answer changes nothing", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();
        let answer: (() => void) | undefined;
        let hang = true;
        const meta = createTakeMeta(review, { async step(request) {
          if (hang && request.op === "set_meta") await new Promise<void>(done => { answer = done; });
          return sim.metaPort.step(request);
        } });
        await meta.refresh();
        const lost = meta.save(TAKE_ID, { ...emptyMetaBody(), title: "Lost" }, "0");
        await new Promise(done => setTimeout(done, 0));
        expect(meta.saving()).toBe(true);
        meta.abandonSave();
        expect(meta.saving()).toBe(false);
        hang = false;
        const other = "55555555555555555555555555555555";
        expect(await meta.save(other, { ...emptyMetaBody(), title: "Next" }, "0")).toBe(true);
        answer!();
        expect(await lost).toBe(false);
        expect(meta.outcomeFor(other)).toBe("saved");
        expect(meta.bodyFor(other).title).toBe("Next");
      } finally { dispose(); }
    });
  });

  test("sim CAS, clear at n+1, stale recovery adopting equal body, and keep-status from confirmed state", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        const meta = createTakeMeta(review, sim.metaPort);
        expect(await meta.refresh()).toBe(true);
        expect(meta.revisionFor(TAKE_ID)).toBe("0");

        const firstBody: MetaBody = {
          keep_status: "good",
          title: "Second attempt",
          note: "Clean start",
          tags: ["keeper"],
          markers: [{ kind: "highlight", at_ms: 2400, label: "" }],
        };
        expect(await meta.save(TAKE_ID, firstBody, "0")).toBe(true);
        expect(meta.revisionFor(TAKE_ID)).toBe("1");
        expect(meta.outcome()).toBe("saved");

        // Stale save whose body matches server adopts silently
        expect(await meta.save(TAKE_ID, firstBody, "0")).toBe(true);
        expect(meta.revisionFor(TAKE_ID)).toBe("1");
        expect(meta.outcome()).toBe("saved");

        // Stale save with different body surfaces stale outcome
        expect(await meta.save(TAKE_ID, { ...firstBody, title: "Conflicting" }, "0")).toBe(false);
        expect(meta.outcome()).toBe("stale");

        // Quick keep-status builds from last confirmed body
        expect(await meta.setKeepStatus(TAKE_ID, "alternative")).toBe(true);
        expect(meta.revisionFor(TAKE_ID)).toBe("2");
        expect(meta.bodyFor(TAKE_ID).keep_status).toBe("alternative");
        expect(meta.bodyFor(TAKE_ID).title).toBe("Second attempt");

        // Clear writes default body at revision 3 (never unlinks)
        expect(await meta.save(TAKE_ID, emptyMetaBody(), "2")).toBe(true);
        expect(meta.revisionFor(TAKE_ID)).toBe("3");
        expect(meta.bodyFor(TAKE_ID)).toEqual(emptyMetaBody());
      } finally {
        dispose();
      }
    });
  });

  test("privacy refusal closes metadata state and revokes private review", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        let revokedCode = "";
        const guardedReview = {
          availability: review.availability,
          checkAvailability: review.checkAvailability,
          revokePrivacy(code: "mirrored_display" | "tv_only_screen" | "playback_active" | "denied", message: string) {
            revokedCode = code;
            review.revokePrivacy(code, message);
          },
        };
        const meta = createTakeMeta(guardedReview, {
          async step(_request: MetaRequest): Promise<MetaReply> {
            return {
              kind: "rejected",
              code: "mirrored_display",
              message: "Private review is unavailable on the mirrored display.",
            };
          },
        });

        expect(await meta.refresh()).toBe(false);
        expect(revokedCode).toBe("mirrored_display");
        expect(review.availability()).toBe("blocked");
      } finally {
        dispose();
      }
    });
  });

  test("storage_error after rename never claims saved and single-permit refresh/save serialize cleanly", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        // Simulate post-persist directory sync failure: write landed in page cache,
        // so get_meta reads it back, but set_meta refused durability with storage_error.
        const body: MetaBody = {
          ...emptyMetaBody(),
          keep_status: "good",
          title: "Unsynced edit",
        };
        let inFlight = 0;
        let busyHits = 0;
        let failNextSync = true;
        const singlePermitPort = {
          async step(request: MetaRequest): Promise<MetaReply> {
            if (inFlight > 0) {
              busyHits++;
              return { kind: "rejected", code: "busy", message: "Another edit is already in progress." };
            }
            inFlight++;
            try {
              await new Promise(resolve => setTimeout(resolve, 10));
              const reply = await sim.metaPort.step(request);
              if (request.op === "set_meta" && failNextSync && reply.kind === "meta_saved") {
                failNextSync = false;
                return {
                  kind: "rejected",
                  code: "storage_error",
                  message: "The local library could not verify or save these details.",
                };
              }
              return reply;
            } finally {
              inFlight--;
            }
          },
        };

        const meta = createTakeMeta(review, singlePermitPort);
        const [refreshed, saved] = await Promise.all([
          meta.refresh(),
          meta.save(TAKE_ID, body, "0"),
        ]);
        expect(busyHits).toBe(0);
        expect(refreshed).toBe(true);
        expect(saved).toBe(false);
        expect(meta.outcome()).toBe("error");
        expect(meta.error()).toContain("could not verify or save");
        // Reload still refreshed local revision so the next save can build cleanly on rev 1
        expect(meta.revisionFor(TAKE_ID)).toBe("1");
        expect(await meta.setKeepStatus(TAKE_ID, "alternative")).toBe(true);
        expect(meta.revisionFor(TAKE_ID)).toBe("2");
        expect(meta.outcome()).toBe("saved");
      } finally {
        dispose();
      }
    });
  });

  test("replaceDamaged recovers unreadable take and rejects healthy takes", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr", { damagedTakeIds: [TAKE_ID] });
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        const meta = createTakeMeta(review, sim.metaPort);
        expect(await meta.refresh()).toBe(true);
        expect(meta.isUnreadable(TAKE_ID)).toBe(true);
        expect(await meta.save(TAKE_ID, { ...emptyMetaBody(), title: "Blocked" }, "0")).toBe(false);
        expect(meta.outcome()).toBe("error");

        expect(await meta.replaceDamaged(TAKE_ID)).toBe(true);
        expect(meta.isUnreadable(TAKE_ID)).toBe(false);
        expect(meta.revisionFor(TAKE_ID)).toBe("1");
        expect(meta.outcomeFor(TAKE_ID)).toBe("saved");
        expect(meta.outcomeFor("55555555555555555555555555555555")).toBeUndefined();

        expect(await meta.replaceDamaged(TAKE_ID)).toBe(false);
        expect(meta.outcomeFor(TAKE_ID)).toBe("stale");
        expect(meta.errorFor("55555555555555555555555555555555")).toBe("");
        meta.clearOutcome(TAKE_ID);
        expect(meta.outcomeFor(TAKE_ID)).toBeUndefined();
        expect(meta.errorFor(TAKE_ID)).toBe("");
      } finally {
        dispose();
      }
    });
  });

  test("disk_full reports drive full without marking the clip details damaged", async () => {
    await createRoot(async dispose => {
      try {
        const sim = createReviewSim("dvr");
        const review = createPrivateReview(sim.reviewPort);
        await review.checkAvailability();
        await review.list();

        const port: typeof sim.metaPort = {
          step: async request => {
            if (request.op === "set_meta") {
              return {
                kind: "rejected",
                code: "disk_full",
                message: "Details were not saved because the drive is full. Free up space and try again.",
              };
            }
            return sim.metaPort.step(request);
          },
        };
        const meta = createTakeMeta(review, port);
        expect(await meta.refresh()).toBe(true);
        expect(await meta.save(TAKE_ID, { ...emptyMetaBody(), title: "Full disk" }, "0")).toBe(false);
        expect(meta.outcome()).toBe("error");
        expect(meta.error()).toContain("drive is full");
        expect(meta.isUnreadable(TAKE_ID)).toBe(false);
      } finally {
        dispose();
      }
    });
  });
});
