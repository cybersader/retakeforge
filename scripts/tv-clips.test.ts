import { describe, expect, test } from "bun:test";
import { createTvClips } from "../src/components/delay/TvClipsSetting";
import { parseTvClipsReply, type TvClipsReply } from "../src/ipc/tvClips";
import { createPrivateReview } from "../src/lib/privateReview";
import { closedOnTv, confirmsPrivateDisplay, deniesPrivateDisplay, type ReviewReply } from "../src/types/review";

const closed: ReviewReply = { kind: "blocked", code: "tv_only_screen", message: "Closed.", only_tv: true };
const ready: ReviewReply = { kind: "ready", saved_count: 3, min_trim_ms: 500, library_ready: true, only_tv: true };
const reply = (allowed: boolean, saved = true): TvClipsReply => ({ allowed, saved });

describe("saved clips on a computer whose only screen is a TV", () => {
  test("the refusal closes the clips but keeps the settings", () => {
    for (const answer of [closed, { ...closed, kind: "rejected" } as ReviewReply]) {
      expect([closedOnTv(answer), confirmsPrivateDisplay(answer), deniesPrivateDisplay(answer)]).toEqual([true, true, false]);
    }
    const mirrored: ReviewReply = { kind: "blocked", code: "mirrored_display", message: "", only_tv: false };
    expect([closedOnTv(mirrored), confirmsPrivateDisplay(mirrored), deniesPrivateDisplay(mirrored)]).toEqual([false, false, true]);
    expect(closedOnTv(ready)).toBe(false);
  });

  test("open clips and their number go away at once, and come back only with a new answer", async () => {
    let answer: ReviewReply = ready, revoked = 0;
    const review = createPrivateReview({ async step(request) {
      if (request.op === "describe") return answer;
      if (request.op === "close_media") return { kind: "closed" };
      return { kind: "takes", takes: [] };
    } }, () => { revoked++; });
    expect(await review.checkAvailability()).toBe(true);
    await review.list();
    answer = closed;
    expect(await review.checkAvailability()).toBe(false);
    expect(revoked).toBe(1);
    expect([review.closedOnTv(), review.displayPrivate(), review.availability(), review.savedCount()]).toEqual([true, true, "blocked", 0]);
    expect(await review.checkAvailability()).toBe(false);
    expect([revoked, review.closedOnTv(), review.displayPrivate()]).toEqual([1, true, true]);
    answer = { kind: "blocked", code: "mirrored_display", message: "", only_tv: false };
    await review.checkAvailability();
    expect([review.closedOnTv(), review.displayPrivate()]).toEqual([false, false]);
    answer = ready;
    expect(await review.checkAvailability()).toBe(true);
    expect(review.closedOnTv()).toBe(false);
  });

  test("the switch shows what was really stored", async () => {
    let next: () => Promise<TvClipsReply> = async () => reply(false), changes = 0;
    const setting = createTvClips({ read: () => next(), set: () => next() }, () => { changes++; });
    expect(setting.allowed()).toBe(false);
    await setting.read();
    expect([setting.allowed(), changes]).toEqual([false, 0]);
    next = async () => reply(false, false);
    await setting.set(true);
    expect([setting.allowed(), setting.failed(), changes]).toEqual([false, true, 1]);
    next = async () => reply(true);
    await setting.set(true);
    expect([setting.allowed(), setting.failed()]).toEqual([true, false]);
    next = async () => { throw new Error("gone"); };
    await setting.set(false);
    expect(setting.failed()).toBe(true);
  });

  test("a second screen closes the list even when no clip is selected, and only then", async () => {
    let answer: ReviewReply = ready, revoked = 0;
    const review = createPrivateReview({ async step(request) {
      return request.op === "describe" ? answer : request.op === "close_media" ? { kind: "closed" } : { kind: "takes", takes: [] };
    } }, () => { revoked++; });
    await review.checkAvailability();
    await review.list();
    answer = { ...ready, only_tv: false };
    expect(await review.checkAvailability()).toBe(false);
    expect([revoked, review.availability()]).toEqual([1, "blocked"]);
    // Now it is an ordinary computer, and closing or opening the clips again changes nothing about that.
    expect(await review.checkAvailability()).toBe(true);
    await review.list();
    expect(await review.checkAvailability()).toBe(true);
    await review.close();
    answer = ready; await review.checkAvailability();
    answer = { ...ready, only_tv: false };
    expect(await review.checkAvailability()).toBe(true);
    expect(revoked).toBe(1);
  });

  test("reading the setting never hides that Off could not be stored", async () => {
    let letGo!: (value: TvClipsReply) => void;
    const setting = createTvClips({ read: async () => reply(true), set: () => new Promise(done => { letGo = done; }) }, () => {});
    const off = setting.set(false);
    await setting.read();
    letGo(reply(false, false));
    await off;
    expect([setting.allowed(), setting.failed()]).toEqual([false, true]);
  });

  test("a late answer never undoes a newer choice", async () => {
    let letGo!: (value: TvClipsReply) => void;
    const setting = createTvClips({ read: () => new Promise(done => { letGo = done; }), set: async on => reply(on) }, () => {});
    const old = setting.read();
    await setting.set(true);
    letGo(reply(false));
    await old;
    expect(setting.allowed()).toBe(true);
  });

  test("an unclear answer is refused", () => {
    expect(parseTvClipsReply(reply(true))).toEqual(reply(true));
    for (const bad of [null, {}, [], { allowed: 1, saved: true }, { ...reply(true), path: "x" }]) {
      expect(() => parseTvClipsReply(bad)).toThrow();
    }
  });
});
