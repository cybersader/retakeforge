import { describe, expect, test } from "bun:test";
import golden from "./fixtures/delay-review.json";
import { createDelaySession, handlePilotFullscreen } from "../src/components/delay/DelayStage";
import { bindClipBoundary, cancelRelease, receiptText, releaseDetails } from "../src/lib/reviewPlayback";
import { loadReviewClipBlob, reviewMediaUrl, reviewPortLive, type ReviewPort } from "../src/ipc/review";
import { pictureLost, type StageDelay, type StageReporter } from "../src/lib/delayStage";
import type { CapturePort } from "../src/ipc/capture";
import { createCaptureSim } from "../src/ipc/captureSim";
import { createPrivateReview, reviewMime } from "../src/lib/privateReview";
import { createScreenCheck } from "../src/lib/screenCheck";
import type { Target } from "../src/types/delayLoop";
import type { CaptureRequest } from "../src/types/capture";
import { parseReviewReply, parseReviewRequest, type ReviewReply, type ReviewRequest, type ReviewTakeDto } from "../src/types/review";

const a = "a".repeat(32), b = "b".repeat(32), token = "c".repeat(32), zero = "0".repeat(32);
const ready = { kind: "ready", saved_count: 2, min_trim_ms: 1000, library_ready: true, only_tv: false } as const;
const newer: ReviewTakeDto = { take_id: a, created_at_utc: "2026-12-17T10:00:00Z", duration_ms: 6000,
  bytes: "9007199254740993", audio_origin: "synthetic_silence", trim_start_ms: 1000, trim_end_ms: 5000,
  trimmed: true, trim_revision: "9007199254740995", release_authorized: false, release_count: 0 };
const older: ReviewTakeDto = { ...newer, take_id: b, created_at_utc: "2026-12-16T10:00:00Z", audio_origin: "real_paired",
  trimmed: false, trim_start_ms: 0, trim_end_ms: 6000, trim_revision: "0" };
const grant = (take_id: string): ReviewReply => ({ kind: "media_grant", take_id, media_token: token,
  bytes: newer.bytes, duration_ms: newer.duration_ms });
const mirrored = { kind: "blocked", code: "mirrored_display", message: "Disconnect the mirrored display.", only_tv: false } as const;
const active = { kind: "rejected", code: "playback_active", message: "Stop playback first." } as const;
const disabled = { kind: "disabled", reason: "not_pilot", only_tv: false } as const;
const denied = { kind: "rejected", code: "denied", message: "Access to saved clips was revoked." } as const;
const settle = () => new Promise<void>(done => setImmediate(done));
const trim = { op: "set_trim", take_id: a, expected_revision: newer.trim_revision, trim_start_ms: 500, trim_end_ms: 4000 } as const;

const prepare = { op: "prepare_export", take_id: a, expected_revision: newer.trim_revision } as const;
const confirm = { ...prepare, op: "confirm_export", release_token: "d".repeat(32), consent_confirmed: true } as const;
const cancel = { op: "cancel_export" } as const;
const cancelled = { kind: "export_cancelled" } as const;
const prepared = (take = newer) => ({ kind: "export_prepared", release_token: confirm.release_token, take_id: take.take_id,
  trim_revision: take.trim_revision, trim_start_ms: take.trim_start_ms, trim_end_ms: take.trim_end_ms,
  duration_ms: take.trim_end_ms - take.trim_start_ms, original_duration_ms: take.duration_ms, trimmed: take.trimmed,
  audio_origin: take.audio_origin, suggested_filename: "copy.mp4", export_location: "Local exports folder" } as const);
const exported = (take = newer) => ({ kind: "exported", release_id: "e".repeat(32),
  take: { ...take, release_authorized: true, release_count: take.release_count + 1 }, filename: "copy-1.mp4",
  exported_bytes: "9007199254740994", exported_duration_ms: take.trim_end_ms - take.trim_start_ms,
  trim_start_ms: take.trim_start_ms, trim_end_ms: take.trim_end_ms, confirmed_at_utc: "2026-12-18T10:00:00Z" } as const);

function deferred() {
  let resolve!: (reply: ReviewReply) => void;
  const promise = new Promise<ReviewReply>(done => { resolve = done; });
  return { promise, resolve };
}
function fixture() {
  const calls: ReviewRequest[] = [];
  const overrides: Partial<Record<ReviewRequest["op"], ReviewReply | Promise<ReviewReply>>> = {};
  const clips = [older, newer];
  const port: ReviewPort = { async step(request) {
    calls.push(parseReviewRequest(request));
    const override = overrides[request.op];
    if (override) return override;
    switch (request.op) {
      case "describe": return ready;
      case "list": return { kind: "takes", takes: clips };
      case "open_media": return grant(request.take_id);
      case "close_media": return { kind: "closed" };
      case "prepare_export": return prepared(clips.find(t => t.take_id === request.take_id)!);
      case "confirm_export": {
        const index = clips.findIndex(t => t.take_id === request.take_id);
        const receipt = exported(clips[index]);
        clips[index] = receipt.take;
        return receipt;
      }
      case "cancel_export": return cancelled;
      case "open_export_folder": return { kind: "export_folder_opened" };
      case "set_trim": case "reset_trim": {
        const take = clips.find(t => t.take_id === request.take_id)!;
        const reset = request.op === "reset_trim";
        return { kind: "trimmed", take: { ...take, trim_revision: String(BigInt(take.trim_revision) + 1n),
          trim_start_ms: reset ? 0 : request.trim_start_ms, trim_end_ms: reset ? take.duration_ms : request.trim_end_ms,
          trimmed: !reset } };
      }
    }
  } };
  const c = createPrivateReview(port);
  return { c, calls, overrides, port, clips, async open() { await c.checkAvailability(); await c.list(); } };
}

describe("private review clip fetch", () => {
  const url = reviewMediaUrl(token, a);
  const headers = { "x-rf-proto": "1", "content-type": "Video/MP4; codecs=avc1" };
  test("uses the saved encoder profile and AAC-LC for the review SourceBuffer", () => {
    const config = [0x61, 0x76, 0x63, 0x43, 1, 0x42, 0xc0, 0x1f];
    expect(reviewMime(new Uint8Array([0, ...config]).buffer)).toBe('video/mp4; codecs="avc1.42c01f,mp4a.40.2"');
    expect(reviewMime(new Uint8Array([...config.slice(0, 5), 100, 0, 40]).buffer))
      .toBe('video/mp4; codecs="avc1.640028,mp4a.40.2"');
    for (const invalid of [[], config.slice(0, 7), [...new Uint8Array(4096), ...config]]) {
      expect(() => reviewMime(new Uint8Array(invalid).buffer)).toThrow("Missing saved AVC configuration");
    }
  });
  test("fetches only the granted bytes without credentials, redirects or caching", async () => {
    const { signal } = new AbortController();
    const blob = await loadReviewClipBlob(url, "3", signal, async (input, init) => {
      expect(input).toBe(url);
      expect(init).toEqual({ method: "GET", cache: "no-store", credentials: "omit", redirect: "error", signal });
      expect(init.signal).toBe(signal);
      return new Response(new Uint8Array([1, 2, 3]), { headers });
    });
    expect(blob.type).toBe("video/mp4");
    expect(new Uint8Array(await blob.arrayBuffer())).toEqual(new Uint8Array([1, 2, 3]));
  });
  test("rejects denials, unrecognized protocol responses and non-MP4 content", async () => {
    for (const init of [{ status: 403, headers }, { headers: { "content-type": "video/mp4" } },
      { headers: { ...headers, "x-rf-proto": "2" } }, { headers: { ...headers, "content-type": "text/html" } }]) {
      await expect(loadReviewClipBlob(url, "3", new AbortController().signal,
        async () => new Response("abc", init))).rejects.toThrow("Invalid private media response");
    }
  });
  test("rejects empty, oversized and mismatched bodies", async () => {
    const oversized = 17 * 1024 * 1024 + 1;
    for (const [size, expected] of [[0, 0], [oversized, oversized], [2, 3]]) {
      await expect(loadReviewClipBlob(url, String(expected), new AbortController().signal,
        async () => new Response(new Uint8Array(size), { headers }))).rejects.toThrow("Invalid private media length");
    }
  });
  test("a revoked grant cannot yield a blob even when the response completes", async () => {
    const abort = new AbortController();
    const pending = loadReviewClipBlob(url, "3", abort.signal, async () => new Response("abc", { headers }));
    abort.abort();
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
  });
});

describe("review_step v1", () => {
  test("accepts every request and reply from the Rust golden fixture", () => {
    for (const request of golden.requests) expect(parseReviewRequest(request)).toEqual(request);
    for (const reply of golden.replies) expect(parseReviewReply(reply)).toEqual(reply);
  });
  test("round trips each operation and reply, retaining lossless decimal strings", () => {
    const requests: ReviewRequest[] = [{ op: "describe" }, { op: "list" }, { op: "open_media", take_id: a },
      { op: "close_media" }, trim, { op: "reset_trim", take_id: b, expected_revision: "18446744073709551615" },
      prepare, confirm, { ...confirm, consent_confirmed: false }, cancel];
    const replies: ReviewReply[] = [disabled, mirrored, ready, { kind: "takes", takes: [newer, older] }, grant(b),
      { kind: "closed" }, { kind: "trimmed", take: newer }, active, prepared(), prepared(older), exported(), cancelled,
      { ...active, code: "consent_required" }, { ...active, code: "stale_release" }, { ...active, code: "export_unavailable" }];
    for (const value of requests) {
      expect(parseReviewRequest(JSON.parse(JSON.stringify(value)))).toEqual(value);
      expect(() => parseReviewRequest({ ...value, extra: true })).toThrow();
    }
    for (const value of replies) {
      expect(parseReviewReply(JSON.parse(JSON.stringify(value)))).toEqual(value);
      expect(() => parseReviewReply({ ...value, extra: true })).toThrow();
    }
  });
  test("rejects invalid request identifiers, revisions and ranges", () => {
    for (const bad of [null, [], { op: "download" }, { op: "open_media", take_id: zero }, { ...trim, take_id: a.toUpperCase() },
      ...[0, "01", "-1", "18446744073709551616"].map(expected_revision => ({ ...trim, expected_revision })),
      ...[-1, 0.5, 4000, 5000].map(trim_start_ms => ({ ...trim, trim_start_ms }))]) {
      expect(() => parseReviewRequest(bad)).toThrow();
    }
  });
  test("rejects invalid export identifiers, consent, bounds, destination and receipt data", () => {
    for (const bad of [{ ...prepare, take_id: zero }, { ...prepare, expected_revision: 1 }, { ...confirm, take_id: "a" },
      { ...confirm, expected_revision: "01" }, { ...confirm, release_token: zero }, { ...confirm, consent_confirmed: "true" },
      { ...confirm, consent_confirmed: undefined }, { ...cancel, release_token: token }]) {
      expect(() => parseReviewRequest(bad)).toThrow();
    }
    for (const fields of [{ release_token: zero }, { take_id: zero }, { trim_revision: "01" }, { trim_start_ms: -1 },
      { trim_end_ms: 5000.1 }, { duration_ms: 5000 }, { original_duration_ms: 4999 }, { trimmed: false },
      { audio_origin: "unknown" }, { suggested_filename: false }, { export_location: null }]) {
      expect(() => parseReviewReply({ ...prepared(), ...fields })).toThrow();
    }
    for (const fields of [{ release_id: zero }, { take: newer }, { take: { ...exported().take, extra: true } },
      { filename: null }, { exported_bytes: "18446744073709551616" }, { exported_duration_ms: 0 },
      { exported_duration_ms: 3000 }, { trim_start_ms: 5000 }, { trim_end_ms: 6500 }, { confirmed_at_utc: 1234 }]) {
      expect(() => parseReviewReply({ ...exported(), ...fields })).toThrow();
    }
  });
  test("release_count matches the unsigned 32-bit wire limit", () => {
    const reply = { kind: "takes", takes: [{ ...newer, release_count: 4294967295, release_authorized: true }] };
    expect(parseReviewReply(reply)).toEqual(reply);
    reply.takes[0].release_count = 4294967296;
    expect(() => parseReviewReply(reply)).toThrow();
  });
  test("rejects malformed nested clips and bad grants even in an otherwise valid reply", () => {
    for (const fields of [{ take_id: zero }, { extra: true }, { release_authorized: undefined }, { trim_start_ms: -1 },
      { release_authorized: true }, { release_count: 1 }, { release_count: undefined }, { release_count: -1 },
      { release_count: 0.5 }, { release_count: "0" }, { release_count: Number.MAX_SAFE_INTEGER + 1, release_authorized: true },
      { trim_end_ms: 6001 }, { trim_end_ms: 1000 }, { trim_start_ms: 5500 }, { bytes: "01" }, { trim_revision: "00" },
      { duration_ms: Number.MAX_SAFE_INTEGER + 1 }, { audio_origin: "unknown" }, { trimmed: 1 }]) {
      const bad = { ...newer, ...fields };
      expect(() => parseReviewReply({ kind: "takes", takes: [older, bad] })).toThrow();
      expect(() => parseReviewReply({ kind: "trimmed", take: bad })).toThrow();
    }
    for (const bad of [{ ...ready, saved_count: -1 }, { ...mirrored, code: "denied" }, { ...active, code: "unknown" },
      { ...grant(a), media_token: zero }, grant(zero), { ...grant(a), bytes: "-1" }, { ...disabled, reason: "other" }]) {
      expect(() => parseReviewReply(bad)).toThrow();
    }
  });
  test("validates both URL segments and keeps the transport platform-specific", () => {
    expect(reviewMediaUrl(token, a, false)).toBe(`rfcache://localhost/review/v1/${token}/${a}`);
    expect(reviewMediaUrl(token, a, true)).toBe(`http://rfcache.localhost/review/v1/${token}/${a}`);
    for (const bad of [zero, "../", `${a}?`, "", a.toUpperCase()]) {
      expect(() => reviewMediaUrl(bad, b)).toThrow();
      expect(() => reviewMediaUrl(token, bad)).toThrow();
    }
  });
  test("an absent pilot command is disabled, not an empty public gallery", async () => {
    expect(await reviewPortLive.step({ op: "describe" })).toEqual(disabled);
    await expect(reviewPortLive.step({ op: "open_media", take_id: zero })).rejects.toThrow();
  });
});

describe("private export consent", () => {
  test("prepares without releasing, binds consent to one copy and uses the actual receipt", async () => {
    const { c, open, calls } = fixture(); await open();
    const playing = c.mediaGrant();
    c.setConsentChecked(true);
    await c.confirmExport();
    await c.prepareExport();
    expect(c.preparedExport()).toEqual(prepared());
    expect(c.consentChecked()).toBe(false);
    await c.playbackEnded();
    await c.confirmExport();
    expect(calls.slice(3)).toEqual([prepare]);
    expect(c.selectedTake()).toEqual(newer);
    expect(c.exportReceipt()).toBeUndefined();
    c.setConsentChecked(true);
    await Promise.all([c.confirmExport(), c.confirmExport()]);
    expect(calls.slice(3)).toEqual([prepare, confirm]);
    expect(c.takes()).toEqual([exported().take, older]);
    expect(c.mediaGrant()).toBe(playing);
    expect(c.preparedExport()).toBeUndefined();
    expect(c.consentChecked() || c.exporting()).toBe(false);
    expect(c.exportReceipt()).toEqual({ filename: "copy-1.mp4", exportedDurationMs: 4000, trimmed: true, exportLocation: "Local exports folder" });
    expect(receiptText(c.exportReceipt()!)).toBe("Exported copy: copy-1.mp4 (4.0 s) in Local exports folder");
    await c.prepareExport();
    expect(c.exportReceipt()).toBeUndefined();
    expect(c.consentChecked()).toBe(false);
    c.setConsentChecked(true); await c.confirmExport();
    expect(c.selectedTake()?.release_count).toBe(2);
    await c.nextTake();
    expect(c.exportReceipt()).toBeUndefined();
    await c.prepareExport(); c.setConsentChecked(true); await c.confirmExport();
    expect(c.exportReceipt()).toMatchObject({ exportedDurationMs: 6000, trimmed: false });
    expect(calls.at(-1)).toEqual({ ...confirm, take_id: b, expected_revision: "0" });
  });
  test("confirmation distinguishes the suggested name and destination from the outgoing range", () => {
    expect(releaseDetails(prepared())).toEqual({ range: "Trimmed copy (1.0 s to 5.0 s, 4.0 s)",
      location: "Local exports folder", filename: "File name: copy.mp4" });
    expect(releaseDetails(prepared(older)).range).toBe("Full clip (6.0 s)");
  });
  test("Escape cancels and returns focus only before confirmation starts", async () => {
    const { c, open, overrides, calls } = fixture(); await open(); await c.prepareExport();
    let focused = 0;
    const trigger = { focus() { focused++; } };
    const key = (key: string) => Object.assign(new Event("keydown", { cancelable: true }), { key }) as KeyboardEvent;
    cancelRelease(c, trigger, key("Enter"));
    expect(c.preparedExport()).toBeDefined();
    const escape = key("Escape"); cancelRelease(c, trigger, escape);
    expect(escape.defaultPrevented).toBe(true);
    expect(focused).toBe(1);
    expect(c.preparedExport()).toBeUndefined();
    expect(calls.at(-1)).toEqual(cancel);
    await c.prepareExport(); c.setConsentChecked(true);
    const late = deferred(); overrides.confirm_export = late.promise;
    const confirming = c.confirmExport();
    cancelRelease(c, trigger, key("Escape"));
    expect(focused).toBe(1);
    expect(c.exporting()).toBe(true);
    late.resolve(exported()); await confirming;
    expect(c.exportReceipt()).toBeDefined();
  });
  test("confirmation disables previous, next, gallery selection and auto-next, but not Back", async () => {
    const { c, open, overrides, calls } = fixture(); await open();
    for (const take of [newer, older]) {
      await c.prepareExport(); c.setConsentChecked(true);
      const late = deferred(); overrides.confirm_export = late.promise;
      const confirming = c.confirmExport();
      expect(c.navigationDisabled()).toBe(true);
      await c.nextTake(); await c.prevTake(); await c.selectTake(take === newer ? b : a); await c.playbackEnded();
      expect(calls.at(-1)?.op).toBe("confirm_export");
      expect(c.selectedTake()).toEqual(take);
      if (take === older) {
        const back = c.close();
        expect(c.takes()).toEqual([]);
        expect(c.mediaGrant()).toBeNull();
        await back;
      }
      late.resolve(exported(take)); await confirming;
      expect(c.navigationDisabled()).toBe(false);
      if (take === newer) await c.nextTake();
    }
    expect(c.takes()).toEqual([]);
    expect(c.exportReceipt()).toBeUndefined();
  });
  test("a finalized release after cancellation updates only the original clip's history", async () => {
    const { c, open, overrides } = fixture(); await open(); await c.prepareExport(); c.setConsentChecked(true);
    const late = deferred(); overrides.confirm_export = late.promise;
    overrides.cancel_export = { kind: "rejected", code: "stale_release", message: "Already finalized" };
    const confirming = c.confirmExport(); await c.cancelExport();
    expect(c.exportError()).toBe("");
    await c.nextTake(); await c.prepareExport(); c.setConsentChecked(true);
    const playing = c.mediaGrant();
    late.resolve(exported()); await confirming;
    expect(c.takes()).toEqual([exported().take, older]);
    expect(c.selectedTake()).toEqual(older);
    expect(c.mediaGrant()).toBe(playing);
    expect(c.preparedExport()).toEqual(prepared(older));
    expect(c.consentChecked()).toBe(true);
    expect(c.exportReceipt()).toBeUndefined();
  });
  test("replacing a checked confirmation starts unchecked and cannot double-prepare", async () => {
    const { c, open, calls, overrides } = fixture(); await open(); await c.prepareExport(); c.setConsentChecked(true);
    const late = deferred(); overrides.prepare_export = late.promise;
    const next = c.prepareExport(); await c.prepareExport(); await settle();
    expect(c.preparingExport()).toBe(true);
    expect(c.consentChecked()).toBe(false);
    expect(c.preparedExport()).toBeUndefined();
    expect(calls.slice(3)).toEqual([prepare, cancel, prepare]);
    late.resolve(prepared()); await next; await c.confirmExport();
    expect(c.consentChecked()).toBe(false);
    expect(calls.at(-1)).toEqual(prepare);
  });
  for (const action of ["save", "discard"]) {
    test(`unsaved draft prevents preparation until ${action}`, async () => {
      const { c, open, calls, clips } = fixture(); await open();
      c.toggleTrim(); c.nudgeStart(-500); await c.prepareExport();
      expect(c.hasUnsavedTrim()).toBe(true);
      expect(c.exportError()).toBe("Save or discard your trim changes before exporting.");
      expect(calls).toHaveLength(3);
      if (action === "save") { await c.saveTrim(); clips[1] = c.selectedTake()!; }
      else c.toggleTrim();
      expect(c.hasUnsavedTrim()).toBe(false);
      await c.prepareExport();
      expect(c.exportError()).toBe("");
      expect(calls.at(-1)).toEqual({ ...prepare, expected_revision: clips[1].trim_revision });
      expect(c.preparedExport()).toEqual(prepared(clips[1]));
    });
  }
  for (const action of ["cancel", "switch", "close", "trim", "in", "out", "save", "reset"] as const) {
    test(`${action} immediately clears approval and cancels the native confirmation`, async () => {
      const { c, open, calls } = fixture(); await open(); await c.prepareExport(); c.setConsentChecked(true);
      const done = ({ cancel: c.cancelExport, switch: c.nextTake, close: c.close, trim: c.toggleTrim,
        in: () => c.nudgeStart(500), out: () => c.nudgeEnd(-500), save: c.saveTrim, reset: c.resetTrim })[action]();
      expect(c.preparedExport()).toBeUndefined();
      expect(c.consentChecked()).toBe(false);
      expect(calls[4]).toEqual(cancel);
      await done; await c.confirmExport();
      expect(calls.filter(r => r.op === "cancel_export")).toHaveLength(1);
      expect(calls.some(r => r.op === "confirm_export")).toBe(false);
    });
  }
  for (const refusal of [mirrored, denied, active]) {
    test(`${refusal.code} clears consent, private metadata and late receipts`, async () => {
      const { c, open, calls, overrides } = fixture(); await open(); await c.prepareExport();
      const late = deferred(); overrides.confirm_export = late.promise;
      c.setConsentChecked(true); const confirming = c.confirmExport();
      expect(c.exporting()).toBe(true);
      overrides.describe = refusal; await c.checkAvailability();
      expect(calls.slice(-2)).toEqual([cancel, { op: "close_media" }]);
      expect(c.preparedExport()).toBeUndefined();
      expect(c.consentChecked() || c.preparingExport() || c.exporting()).toBe(false);
      late.resolve(exported()); await confirming;
      expect(c.availability()).toBe("blocked");
      expect(c.takes()).toEqual([]);
      expect(c.mediaGrant()).toBeNull();
      expect(c.exportReceipt()).toBeUndefined();
      expect(c.exportError()).toBe("");
    });
  }
  for (const op of ["prepare_export", "confirm_export"] as const) {
    test(`denied ${op} exits review without exposing a private error or copy`, async () => {
      const { c, open, overrides, calls } = fixture(); await open(); overrides[op] = denied;
      await c.prepareExport();
      if (op === "confirm_export") { c.setConsentChecked(true); await c.confirmExport(); }
      expect(c.availability()).toBe("blocked");
      expect(c.takes()).toEqual([]);
      expect(c.exportError()).toBe("");
      expect(c.preparedExport()).toBeUndefined();
      expect(calls).toContainEqual(cancel);
    });
    for (const code of ["stale_release", "stale_revision", "export_unavailable", "consent_required"] as const) {
      test(`${op} ${code} preserves playback, unrelated errors and requires a fresh confirmation`, async () => {
        const { c, open, overrides, clips, calls } = fixture(); await open();
        const playing = c.mediaGrant(); c.setPlaying(true);
        overrides.reset_trim = { kind: "rejected", code: "storage_error", message: "Trim failed" };
        await c.resetTrim();
        overrides[op] = { kind: "rejected", code, message: "Export refused" };
        if (op === "confirm_export") await c.prepareExport();
        clips[1] = { ...newer, trim_revision: "9007199254740996", trim_start_ms: 2000 };
        if (op === "confirm_export") { c.setConsentChecked(true); await c.confirmExport(); }
        else await c.prepareExport();
        expect(c.preparedExport()).toBeUndefined();
        expect(c.consentChecked() || c.exporting() || c.preparingExport()).toBe(false);
        expect(c.exportReceipt()).toBeUndefined();
        expect(c.error()).toBe("Trim failed");
        expect(c.mediaGrant()).toBe(playing);
        expect(c.playing()).toBe(true);
        if (code === "stale_revision") {
          expect(c.exportError()).toContain("clip changed");
          expect(calls.at(-1)).toEqual({ op: "list" });
          expect(c.selectedTake()).toEqual(clips[1]);
          expect(c.draftStartMs()).toBe(2000);
          expect(c.hasUnsavedTrim()).toBe(false);
        } else {
          expect(c.exportError()).toContain(code === "stale_release" ? "expired" : "Export refused");
          if (op === "confirm_export" && code === "export_unavailable") {
            expect(c.exportError()).toContain("No copy was made");
            expect(c.exportError()).not.toContain("may already exist");
          }
          expect(c.selectedTake()).toEqual(newer);
        }
      });
    }
  }
  for (const code of ["export_uncertain", "transport"] as const) {
    test(`ambiguous ${code} warns immediately and refreshes release history without reopening playback`, async () => {
      const { c, open, overrides, calls } = fixture(); await open(); await c.prepareExport();
      c.setConsentChecked(true); c.setCurrentTimeMs(2300); c.setPlaying(true);
      const playing = c.mediaGrant(), refresh = deferred(); overrides.list = refresh.promise;
      overrides.cancel_export = { kind: "rejected", code: "stale_release", message: "Already finalized" };
      overrides.confirm_export = code === "transport" ? Promise.reject(new Error("secret destination")) :
        { kind: "rejected", code, message: "Try again" };
      const confirming = c.confirmExport(); await settle();
      expect(c.exportError()).toBe("A copy may already exist in the exports folder. Check there before exporting again.");
      expect(c.consentChecked() || c.exporting() || c.loading()).toBe(false);
      expect(c.preparedExport()).toBeUndefined();
      refresh.resolve({ kind: "takes", takes: [{ ...exported().take, trim_start_ms: 0, trim_revision: "12" }] });
      await confirming; await c.confirmExport();
      expect(calls.slice(4)).toEqual([confirm, cancel, { op: "list" }]);
      expect(c.takes()).toEqual([exported().take, older]);
      expect(c.mediaGrant()).toBe(playing);
      expect(c.currentTimeMs()).toBe(2300);
      expect(c.playing()).toBe(true);
      expect(c.exportError()).toContain("may already exist");
      expect(c.exportReceipt()).toBeUndefined();
    });
  }
  for (const code of ["storage_error", "export_unavailable"] as const) {
    test(`pre-link ${code} says no copy was made without claiming a copy may already exist`, async () => {
      const { c, open, overrides, calls } = fixture(); await open(); await c.prepareExport();
      c.setConsentChecked(true);
      overrides.confirm_export = { kind: "rejected", code, message: "The export folder is on another drive." };
      await c.confirmExport();
      expect(c.exportError()).toBe("No copy was made. The export folder is on another drive.");
      expect(c.exportError()).not.toContain("may already exist");
      expect(c.exportReceipt()).toBeUndefined();
      expect(calls.slice(4)).toEqual([confirm, cancel]);
    });
  }
  test("a reconciliation list cannot cross into a newly opened private session", async () => {
    const { c, open, overrides } = fixture(); await open(); await c.prepareExport(); c.setConsentChecked(true);
    const refresh = deferred(); overrides.list = refresh.promise;
    overrides.confirm_export = { kind: "rejected", code: "export_uncertain", message: "Interrupted" };
    const confirming = c.confirmExport(); await settle();
    await c.close(); delete overrides.list; await open();
    refresh.resolve({ kind: "takes", takes: [exported().take] }); await confirming;
    expect(c.takes()).toEqual([newer, older]);
    expect(c.exportError()).toBe("");
  });
  test("a stale trim refresh cannot replace a newer selection or draft", async () => {
    const { c, open, overrides } = fixture(); await open();
    const late = deferred(); overrides.list = late.promise;
    overrides.prepare_export = { kind: "rejected", code: "stale_revision", message: "Changed" };
    const refreshing = c.prepareExport(); await settle();
    await c.nextTake(); c.toggleTrim(); c.nudgeStart(500);
    late.resolve({ kind: "takes", takes: [newer] }); await refreshing;
    expect(c.selectedTake()).toEqual(older);
    expect(c.draftStartMs()).toBe(500);
    expect(c.exportError()).toBe("");
  });
  for (const outcome of ["successful", "lost", "malformed", "storage_error"] as const) {
    test(`late ${outcome} prepare drains a second cancel before preparing the next clip`, async () => {
      const { c, open, overrides, calls } = fixture(); await open();
      const late = deferred(), firstCancel = deferred(), followup = deferred();
      overrides.prepare_export = late.promise.then(reply => {
        if (outcome === "lost") throw new Error("Transport interrupted");
        if (outcome === "malformed") return parseReviewReply({ kind: "export_prepared" });
        if (outcome === "storage_error") return { kind: "rejected", code: "storage_error", message: "Interrupted" } as const;
        return reply;
      });
      overrides.cancel_export = firstCancel.promise;
      const first = c.prepareExport(); await c.nextTake();
      const switched = [prepare, cancel, { op: "open_media", take_id: b }];
      expect(calls.slice(3)).toEqual(switched);
      firstCancel.resolve(cancelled); await settle();
      delete overrides.prepare_export; overrides.cancel_export = followup.promise;
      const second = c.prepareExport(); await settle();
      expect(calls.slice(3)).toEqual(switched);
      late.resolve(prepared()); await first; await settle();
      expect(calls.slice(3)).toEqual([...switched, cancel]);
      expect(c.preparingExport()).toBe(true);
      expect(c.preparedExport()).toBeUndefined();
      followup.resolve({ kind: "rejected", code: "stale_release", message: "Already cancelled" }); await second;
      expect(calls.slice(3)).toEqual([...switched, cancel, { ...prepare, take_id: b, expected_revision: "0" }]);
      expect(c.preparedExport()).toEqual(prepared(older));
      expect(c.exportError()).toBe("");
    });
  }
  test("a late prepare is cancelled immediately and cannot overwrite or revoke the next clip", async () => {
    const { c, open, overrides, calls } = fixture(); await open();
    const late = deferred(), revoking = deferred();
    overrides.prepare_export = late.promise; overrides.cancel_export = revoking.promise;
    const first = c.prepareExport(); await c.nextTake();
    delete overrides.prepare_export;
    const second = c.prepareExport();
    expect(calls.slice(3)).toEqual([prepare, cancel, { op: "open_media", take_id: b }]);
    late.resolve(prepared()); await first; await settle();
    expect(calls.slice(3)).toEqual([prepare, cancel, { op: "open_media", take_id: b }, cancel]);
    expect(c.preparedExport()).toBeUndefined();
    revoking.resolve(cancelled); await second;
    expect(c.preparedExport()).toEqual(prepared(older));
    expect(c.consentChecked()).toBe(false);
  });
  test("close shields immediately and waits for native cancellation of a late prepare", async () => {
    const { c, open, overrides, calls } = fixture(); await open();
    const late = deferred(), revoking = deferred();
    overrides.prepare_export = late.promise; overrides.cancel_export = revoking.promise;
    const first = c.prepareExport();
    let closed = false; const closing = c.close().then(() => { closed = true; });
    expect(c.takes()).toEqual([]);
    expect(calls.slice(-2)).toEqual([cancel, { op: "close_media" }]);
    late.resolve(prepared()); await first; await settle();
    expect(closed).toBe(false);
    expect(c.preparedExport()).toBeUndefined();
    revoking.resolve(cancelled); await closing;
    expect(closed).toBe(true);
  });
  test("wrong take or bounds cannot substitute a copy or a receipt", async () => {
    const { c, open, overrides, calls } = fixture(); await open();
    for (const bad of [prepared(older), { ...prepared(), trim_start_ms: 0, duration_ms: 5000 }, { ...prepared(), trim_revision: "9" }]) {
      overrides.prepare_export = bad; await c.prepareExport();
      expect(calls.at(-1)).toEqual(cancel);
      expect(c.preparedExport()).toBeUndefined();
      expect(c.exportError()).toContain("verify");
    }
    delete overrides.prepare_export; overrides.confirm_export = exported(older);
    await c.prepareExport(); c.setConsentChecked(true); await c.confirmExport();
    expect(c.exportReceipt()).toBeUndefined();
    expect(c.selectedTake()).toEqual(newer);
    expect(c.exportError()).toBeTruthy();
  });
});

describe("private playlist", () => {
  test("opens newest first, advances once without wrapping, and never auto-advances while trimming", async () => {
    const { c, open, calls } = fixture();
    await open();
    expect(c.takes()).toEqual([newer, older]);
    expect(c.autoAdvance()).toBe(true);
    expect(c.speed()).toBe(1);
    expect(c.trimOpen()).toBe(false);
    expect(c.currentTimeMs()).toBe(1000);
    expect(c.mediaUrl()).toBe(reviewMediaUrl(token, a));
    await c.prevTake();
    c.setSpeed(0.5);
    c.setPlaying(true);
    await c.playbackEnded();
    expect(c.playing()).toBe(false);
    expect(c.selectedTake()).toEqual(older);
    expect(c.speed()).toBe(0.5);
    expect([c.draftStartMs(), c.draftEndMs()]).toEqual([0, 6000]);
    await c.nextTake();
    await c.prevTake();
    c.toggleTrim();
    await c.playbackEnded();
    c.toggleTrim();
    c.setAutoAdvance(false);
    await c.playbackEnded();
    expect(c.selectedId()).toBe(a);
    expect(calls.filter(r => r.op === "open_media").map(r => r.take_id)).toEqual([a, b, a]);
  });
  for (const result of [grant(b), denied]) {
    test(`serializes opens, coalesces pending choices and ignores a superseded ${result.kind}`, async () => {
      const { c, open, calls, overrides } = fixture();
      await open();
      const late = deferred();
      overrides.open_media = late.promise;
      const first = c.selectTake(b);
      delete overrides.open_media;
      const pending = [c.selectTake(a), c.selectTake(b), c.selectTake(a)];
      await settle();
      const opened = () => calls.filter(r => r.op === "open_media").map(r => r.take_id);
      expect(opened()).toEqual([a, b]);
      expect(c.selectedId()).toBe(a);
      expect(c.mediaUrl()).toBeUndefined();
      c.toggleTrim(); c.nudgeStart(500);
      late.resolve(result); await Promise.all([first, ...pending]);
      expect(opened()).toEqual([a, b, a]);
      expect(c.mediaGrant()).toEqual(grant(a));
      expect(c.draftStartMs()).toBe(1500);
      expect(c.loading()).toBe(false);
      expect(c.availability()).toBe("ready");
    });
  }
  test("close clears immediately, revokes even a late grant, and ignores late list results", async () => {
    const { c, open, calls, overrides } = fixture();
    await open();
    const late = deferred();
    overrides.open_media = late.promise;
    const pending = c.nextTake();
    const queued = c.selectTake(a);
    let closed = false;
    const closing = c.close().then(() => { closed = true; });
    expect(c.takes()).toEqual([]);
    expect(c.mediaUrl()).toBeUndefined();
    await settle();
    expect(closed).toBe(false);
    expect(calls.at(-1)).toEqual({ op: "open_media", take_id: b });
    late.resolve(grant(b)); await pending; await queued; await closing;
    expect(calls.map(r => r.op)).toEqual(["describe", "list", "open_media", "open_media", "close_media"]);
    expect(c.mediaGrant()).toBeNull();
    await c.checkAvailability();
    const list = deferred(); overrides.list = list.promise;
    const listing = c.list(); await c.close();
    list.resolve({ kind: "takes", takes: [newer] }); await listing;
    expect(c.takes()).toEqual([]);
    expect(c.selectedId()).toBeUndefined();
  });
  test("a failed close keeps private content cleared and reports the missing confirmation", async () => {
    const { c, open, overrides } = fixture();
    await open();
    overrides.close_media = { kind: "rejected", code: "busy", message: "Unexpected refusal" };
    await c.close();
    expect(c.availability()).toBe("blocked");
    expect(c.blockMessage()).toContain("Could not confirm");
    expect(c.mediaGrant()).toBeNull();
    expect(c.takes()).toEqual([]);
  });
  test("a grant for the wrong clip is not rendered", async () => {
    const { c, open, overrides } = fixture();
    overrides.open_media = grant(b); await open();
    expect(c.mediaUrl()).toBeUndefined();
    expect(c.error()).toBeTruthy();
  });
  for (const op of ["open_media", "list", "reset_trim", "describe"] as const) {
    test(`current ${op} denial clears all private state and closes media`, async () => {
      const { c, calls, overrides, open } = fixture();
      await open(); c.setPlaying(true); c.toggleTrim();
      overrides[op] = denied;
      await ({ open_media: () => c.selectTake(b), list: c.list, reset_trim: c.resetTrim, describe: c.checkAvailability })[op]();
      expect(c.availability()).toBe("blocked");
      expect(c.blockMessage()).toBe(denied.message);
      expect(c.takes()).toEqual([]);
      expect(c.selectedId()).toBeUndefined();
      expect(c.mediaGrant()).toBeNull();
      expect(c.mediaUrl()).toBeUndefined();
      expect(c.playing() || c.loading() || c.savingTrim() || c.trimOpen()).toBe(false);
      expect(calls.at(-1)).toEqual({ op: "close_media" });
    });
  }
  for (const block of [mirrored, active, denied]) {
    test(`${block.code} refuses listing and purges all state including pending edits`, async () => {
      const { c, calls, overrides, open } = fixture();
      overrides.describe = block;
      await open();
      expect(calls).toEqual([{ op: "describe" }]);
      expect(c.availability()).toBe("blocked");
      delete overrides.describe;
      await open(); c.toggleTrim(); c.setPlaying(true);
      overrides.set_trim = block;
      await c.saveTrim();
      expect(c.blockMessage()).toBe(block.message);
      expect(c.availability()).toBe("blocked");
      expect(c.takes()).toEqual([]);
      expect(c.mediaGrant()).toBeNull();
      expect(c.mediaUrl()).toBeUndefined();
      expect(c.playing() || c.savingTrim() || c.trimOpen()).toBe(false);
      expect(calls.at(-1)).toEqual({ op: "close_media" });
    });
  }
  test("a privacy block during list refresh still revokes the previous grant", async () => {
    const { c, open, overrides, calls } = fixture();
    await open();
    overrides.list = mirrored;
    await c.list();
    expect(c.availability()).toBe("blocked");
    expect(c.mediaUrl()).toBeUndefined();
    expect(calls.at(-1)).toEqual({ op: "close_media" });
    await c.list();
    expect(calls.at(-1)).toEqual({ op: "close_media" });
  });
  test("a display-wide playback block cancels a queued selection and pending readiness", async () => {
    const { c, overrides, open } = fixture();
    await open();
    const stale = deferred(), describe = deferred();
    overrides.open_media = stale.promise;
    const first = c.selectTake(b);
    delete overrides.open_media;
    const queued = c.selectTake(a);
    overrides.describe = describe.promise;
    const checking = c.checkAvailability();
    stale.resolve(active); await first; await queued;
    describe.resolve(ready); await checking;
    expect(c.availability()).toBe("blocked");
    expect(c.takes()).toEqual([]);
    expect(c.mediaGrant()).toBeNull();
  });
});

function testClock() {
  let id = 0;
  const timers = new Map<number, { run: () => void; delay: number }>();
  function schedule(run: () => void, delay: number) {
    timers.set(++id, { run, delay });
    return id;
  }
  const clear = (key: number) => timers.delete(key);
  const host = Object.assign(new EventTarget(), {
    document: new EventTarget(), setInterval: schedule, clearInterval: clear, setTimeout: schedule, clearTimeout: clear,
  }) as unknown as Window;
  return { host, timers, tick(delay: number) {
    expect(timers.size).toBe(1);
    const [timer] = timers.values();
    expect(timer.delay).toBe(delay);
    timer.run();
  } };
}

function testVideo() {
  const target = new EventTarget();
  return Object.assign(target, {
    currentTime: 4.875, playbackRate: 1, paused: false, seeking: false,
    pause() { this.paused = true; target.dispatchEvent(new Event("pause")); },
  }) as unknown as HTMLVideoElement & { paused: boolean };
}

describe("non-destructive trim", () => {
  test("the Out timer clamps to the boundary without a timeupdate and advances exactly once", async () => {
    const { c, open, calls } = fixture(); await open();
    const clock = testClock(), video = testVideo();
    const boundary = bindClipBoundary(video, c, clock.host);
    video.dispatchEvent(new Event("play"));
    video.currentTime = 5;
    clock.tick(125);
    expect(video.paused).toBe(true);
    expect(video.currentTime).toBe(5);
    expect(clock.timers.size).toBe(0);
    video.dispatchEvent(new Event("timeupdate"));
    video.dispatchEvent(new Event("ended"));
    await settle();
    expect(c.selectedId()).toBe(b);
    expect(calls.filter(r => r.op === "open_media")).toHaveLength(2);
    boundary.dispose();
  });
  test("natural end on the last clip stops without a new seek into the AAC tail", async () => {
    const { c, open } = fixture(); await open(); await c.nextTake();
    const clock = testClock(), video = testVideo();
    const boundary = bindClipBoundary(video, c, clock.host);
    video.currentTime = 5.992;
    video.dispatchEvent(new Event("play"));
    video.dispatchEvent(new Event("ended"));
    expect(video.paused).toBe(true);
    expect(video.currentTime).toBe(5.992);
    expect(c.currentTimeMs()).toBe(6000);
    expect(c.selectedId()).toBe(b);
    expect(clock.timers.size).toBe(0);
    boundary.dispose();
  });
  test("rate, seek and draft changes rearm Out; stalls, pause, ended and disposal do not leak timers", async () => {
    const { c, open } = fixture(); await open(); c.toggleTrim();
    const clock = testClock(), video = testVideo();
    const boundary = bindClipBoundary(video, c, clock.host);
    video.dispatchEvent(new Event("play"));
    video.playbackRate = 0.5; video.dispatchEvent(new Event("ratechange"));
    clock.tick(250); // Buffering: wall time advanced but the media clock did not.
    expect(video.paused).toBe(false);
    video.currentTime = 3.25; video.dispatchEvent(new Event("seeked"));
    clock.tick(3500);
    c.setDraftEndMs(3750); boundary.schedule();
    video.currentTime = 3.752; clock.tick(1000);
    expect(video.currentTime).toBe(3.75);
    expect(c.currentTimeMs()).toBe(3750);
    expect(c.selectedId()).toBe(a);
    video.paused = false; video.currentTime = 2; video.dispatchEvent(new Event("play"));
    video.pause(); expect(clock.timers.size).toBe(0);
    video.paused = false; video.dispatchEvent(new Event("play"));
    video.dispatchEvent(new Event("ended")); expect(clock.timers.size).toBe(0);
    video.paused = false; video.dispatchEvent(new Event("play"));
    expect(clock.timers.size).toBe(1);
    boundary.dispose(); video.dispatchEvent(new Event("play"));
    expect(clock.timers.size).toBe(0);
  });
  test("Set In and Set Out prefer the live video clock over a stale timeupdate", async () => {
    const { c, open } = fixture(); await open(); c.toggleTrim();
    c.setCurrentTimeMs(1000);
    const video = testVideo();
    video.currentTime = 1.1097; c.setInAtCurrent(video);
    video.currentTime = 4.8253; c.setOutAtCurrent(video);
    expect([c.draftStartMs(), c.draftEndMs()]).toEqual([1110, 4825]);
  });
  test("once the possible places are known, only they are offered, and a step made before is kept", async () => {
    const { c, open, calls } = fixture(); await open(); c.toggleTrim();
    c.nudgeStart(500);
    expect([c.trimIsExact(), c.draftStartMs(), c.nudgeStep("start", 500)]).toEqual([false, 1500, 500]);
    c.setCuts(a, Array.from({ length: 6 }, (_, i) => ({ start_ms: i * 1000, end_ms: (i + 1) * 1000 })));
    expect([c.trimIsExact(), c.draftStartMs(), c.draftEndMs(), c.nudgeStep("start", 500)]).toEqual([true, 2000, 5000, 1000]);
    expect(c.hasUnsavedTrim()).toBe(true);
    c.setDraftEndMs(4400);
    expect([c.draftStartMs(), c.draftEndMs()]).toEqual([2000, 4000]);
    // The whole clip is a reset, because a trim would lose the sound after the last picture.
    c.setDraftStartMs(0); c.setDraftEndMs(6000); await c.saveTrim();
    expect(calls.at(-1)).toMatchObject({ op: "reset_trim", take_id: a });
  });
  test("an old trim that only lacks the sound at the end is left alone", async () => {
    const { c, open, clips } = fixture(); clips[1] = { ...newer, trim_start_ms: 0, trim_end_ms: 5980 }; await open(); c.toggleTrim();
    c.setCuts(a, Array.from({ length: 6 }, (_, i) => ({ start_ms: i * 1000, end_ms: Math.min(5980, (i + 1) * 1000) })));
    expect([c.nudgeStep("end", 500), c.nudgeStep("start", -500), c.hasUnsavedTrim()]).toEqual([0, 0, false]);
    c.nudgeStart(500); expect([c.draftStartMs(), c.draftEndMs()]).toEqual([1000, 5980]);
    c.nudgeStart(-500); expect([c.draftStartMs(), c.draftEndMs(), c.hasUnsavedTrim()]).toEqual([0, 5980, false]);
  });
  test("clamps to the original and minimum, supports playhead edits, and cancels without writing", async () => {
    const { c, open, calls } = fixture(); await open();
    c.toggleTrim();
    c.nudgeStart(-10000); c.nudgeEnd(10000);
    expect([c.activeStartMs(), c.activeEndMs()]).toEqual([0, 6000]);
    c.nudgeStart(9999); c.nudgeEnd(-5000);
    expect([c.draftStartMs(), c.draftEndMs()]).toEqual([5000, 6000]);
    c.setCurrentTimeMs(500); c.setInAtCurrent();
    c.setCurrentTimeMs(300); c.setOutAtCurrent();
    expect([c.draftStartMs(), c.draftEndMs()]).toEqual([500, 1500]);
    c.toggleTrim();
    expect([c.activeStartMs(), c.activeEndMs()]).toEqual([1000, 5000]);
    expect(c.selectedTake()).toEqual(newer);
    expect(calls).toHaveLength(3);
  });
  test("saves using the current revision, accepts confirmed bounds, then resets at the new revision", async () => {
    const { c, open, calls, overrides } = fixture(); await open();
    c.toggleTrim(); c.nudgeStart(-500); c.nudgeEnd(-1000);
    const pending = deferred(); overrides.set_trim = pending.promise;
    const writing = c.saveTrim();
    expect(c.savingTrim()).toBe(true);
    await c.saveTrim(); await c.nextTake();
    expect(calls.at(-1)).toEqual(trim);
    expect(c.selectedTake()).toEqual(newer);
    const confirmed = { ...newer, trim_start_ms: 0, trim_end_ms: 4500, trim_revision: "9007199254740996" };
    pending.resolve({ kind: "trimmed", take: confirmed }); await writing;
    expect(c.takes()).toEqual([confirmed, older]);
    expect([c.draftStartMs(), c.draftEndMs()]).toEqual([0, 4500]);
    expect([c.activeStartMs(), c.activeEndMs()]).toEqual([0, 4500]);
    expect(c.trimNotice()).toContain("saved");
    c.toggleTrim(); await c.resetTrim();
    expect(calls.at(-1)).toEqual({ op: "reset_trim", take_id: a, expected_revision: confirmed.trim_revision });
    expect([c.activeStartMs(), c.activeEndMs()]).toEqual([0, newer.duration_ms]);
    expect(c.selectedTake()?.trimmed).toBe(false);
    expect(c.mediaGrant()).toEqual(grant(a));
  });
  test("a missing clip after a stale reset never substitutes a different recording", async () => {
    const { c, open, overrides, clips } = fixture(); await open();
    clips.pop();
    overrides.reset_trim = { kind: "rejected", code: "stale_revision", message: "Stale" };
    await c.resetTrim();
    expect(c.takes()).toEqual([older]);
    expect(c.mediaGrant()).toBeNull();
    expect(c.error()).toContain("not saved");
  });
  test("stale revision reloads the same clip without replaying the edit", async () => {
    const { c, open, overrides, clips, calls } = fixture(); await open(); await c.nextTake();
    c.toggleTrim(); c.nudgeEnd(-500);
    clips[0] = { ...older, trim_revision: "1", trim_start_ms: 2000, trimmed: true };
    overrides.set_trim = { kind: "rejected", code: "stale_revision", message: "Stale" };
    await c.saveTrim();
    expect(calls.slice(-2).map(r => r.op)).toEqual(["set_trim", "list"]);
    expect(c.trimOpen()).toBe(false);
    expect(c.selectedTake()).toEqual(clips[0]);
    expect(c.draftStartMs()).toBe(2000);
    expect(c.trimNotice()).toContain("not saved");
  });
});

function session() {
  const f = fixture();
  const target: Target = { station_id: "local-program", session_id: a, reader: null, revision: "0", binding_epoch: "1" };
  let report!: StageReporter;
  const events: string[] = [];
  const s = createDelaySession({ async step() { events.push("describe"); return { kind: "described", target }; } }, target,
    { async step(request) { events.push(request.op); return { kind: "disabled" }; } }, (_target, _delay, show) => {
      report = show;
      return { async tick() {}, resume() {}, setSignalLost() {}, async stop() { events.push("stop"); return true; } };
    }, () => false, f.port);
  return { ...f, s, events, report: (status: Parameters<StageReporter>[0]) => report(status) };
}

describe("DelayStage review entry", () => {
  test("F11 consumes the native shortcut but never toggles fullscreen during review", async () => {
    const { s } = session();
    let toggles = 0;
    const key = () => {
      const event = Object.assign(new Event("keydown", { cancelable: true }), { key: "F11" }) as KeyboardEvent;
      handlePilotFullscreen(event, s.reviewing(), () => { toggles++; });
      expect(event.defaultPrevented).toBe(true);
    };
    key(); expect(toggles).toBe(1);
    await s.refreshReview(); await s.openReview(); key(); expect(toggles).toBe(1);
    await s.backToCamera(); key(); expect(toggles).toBe(2);
    s.stop();
  });
  test("resize storms share one heartbeat and Busy preserves the unsaved trim until actual privacy loss", async () => {
    const { s, calls, overrides } = session();
    await s.refreshReview(); await s.openReview(); await settle();
    s.review.toggleTrim(); s.review.setDraftStartMs(1750);
    const clock = testClock(), dispose = s.watchReview(clock.host)!;
    const checking = deferred(); overrides.describe = checking.promise;
    const before = calls.length;
    for (let i = 0; i < 30; i++) clock.host.dispatchEvent(new Event("resize"));
    clock.host.dispatchEvent(new Event("focus"));
    clock.tick(500);
    expect(calls.slice(before)).toEqual([{ op: "describe" }]);
    overrides.describe = ready;
    checking.resolve({ kind: "rejected", code: "busy", message: "Try again shortly." });
    await settle(); await new Promise(done => setTimeout(done, 150)); await settle();
    expect(s.reviewing()).toBe(true);
    expect(s.review.availability()).toBe("ready");
    expect(s.review.mediaGrant()).toEqual(grant(a));
    expect(s.review.trimOpen()).toBe(true);
    expect(s.review.draftStartMs()).toBe(1750);
    overrides.describe = mirrored;
    clock.tick(500); await settle();
    expect(s.reviewing()).toBe(false);
    expect(s.review.takes()).toEqual([]);
    dispose(); s.stop();
  });
  for (const [event, refusal] of [["visibilitychange", mirrored], ["resize", mirrored], ["focus", active], ["interval", disabled],
    ["interval", denied], ["resize", { ...mirrored, kind: "rejected" }], ["focus", { ...active, kind: "blocked", only_tv: false }]] as const) {
    test(`${event} revalidates a playing gallery and exits on ${refusal.kind} ${"code" in refusal ? refusal.code : ""}`, async () => {
      const { s, calls, overrides } = session();
      await s.refreshReview(); await s.openReview(); await settle(); expect(s.review.mediaGrant()).toEqual(grant(a));
      s.review.setPlaying(true);
      const clock = testClock(), dispose = s.watchReview(clock.host)!;
      const close = deferred(); overrides.close_media = close.promise;
      overrides.describe = refusal;
      if (event === "interval") clock.tick(500);
      else if (event === "visibilitychange") clock.host.document.dispatchEvent(new Event(event));
      else clock.host.dispatchEvent(new Event(event));
      await settle();
      expect(calls.slice(-2)).toEqual([{ op: "describe" }, { op: "close_media" }]);
      expect(s.review.availability()).toBe(refusal.kind === "disabled" ? "disabled" : "blocked");
      expect(s.review.takes()).toEqual([]);
      expect(s.review.mediaGrant()).toBeNull();
      expect(s.review.mediaUrl()).toBeUndefined();
      expect(s.review.playing()).toBe(false);
      close.resolve({ kind: "closed" }); await settle();
      expect(s.reviewing()).toBe(false);
      expect(s.reviewRefused()).toBe(true);
      expect(s.status()).toBe("identify");
      dispose(); expect(clock.timers.size).toBe(0);
      const count = calls.length;
      clock.host.dispatchEvent(new Event("focus")); clock.host.dispatchEvent(new Event("resize"));
      expect(calls).toHaveLength(count);
      s.stop();
    });
  }
  test("revocation shields immediately while a late grant drains, then closes before returning to camera", async () => {
    const { s, calls, overrides, events } = session();
    const late = deferred(); overrides.open_media = late.promise;
    await s.refreshReview(); await s.openReview(); await settle();
    expect(s.review.loading()).toBe(true);
    overrides.describe = mirrored;
    await s.refreshReview();
    expect(s.review.takes()).toEqual([]);
    expect(s.review.availability()).toBe("blocked");
    expect(calls.at(-1)).toEqual({ op: "describe" });
    expect(events).toEqual([]);
    late.resolve(grant(a)); await settle();
    expect(calls.at(-1)).toEqual({ op: "close_media" });
    expect(s.review.mediaUrl()).toBeUndefined();
    expect(s.reviewing()).toBe(false);
    expect(events).toEqual(["describe", "look"]);
    s.stop();
  });
  for (const trigger of ["timer", "Save ready"]) {
    test(`pending startup recovers via ${trigger} while idle, and the button stays while it checks on`, async () => {
      const { s, overrides, calls } = session();
      overrides.describe = { ...ready, library_ready: false };
      await s.refreshReview();
      expect(s.review.availability()).toBe("initializing");
      expect(s.canReview()).toBe(false);
      const clock = testClock(), dispose = s.watchReview(clock.host)!;
      clock.tick(1000); await settle();
      expect(s.canReview()).toBe(false);
      delete overrides.describe;
      if (trigger === "timer") clock.tick(1000);
      else s.saveStateChanged("idle");
      await settle();
      expect(s.canReview()).toBe(true);
      expect(calls.map(r => r.op)).toEqual(["describe", "describe", "describe"]);
      const slow = deferred(); overrides.describe = slow.promise;
      clock.tick(1000); await settle();
      expect(s.canReview()).toBe(true);
      slow.resolve(ready); await settle();
      dispose(); expect(clock.timers.size).toBe(0);
      s.stop();
    });
  }
  for (const reason of ["platform_unsupported", "library_temporary", "library_linked", "library_synced", "library_in_use",
    "library_unconfigured", "library_invalid"] as const) {
    test(`${reason} keeps the desk controls reachable, and losing privacy still closes them`, async () => {
      const { s, overrides, report } = session();
      try {
        const broken = { kind: "disabled", reason, only_tv: false } as const;
        overrides.describe = broken;
        await s.refreshReview(); await s.camera().refresh();
        expect(s.deskPrivate()).toBe(true);
        expect(s.review.libraryProblem()).toBe(reason);
        expect(s.canReview()).toBe(false);
        expect(s.review.availability()).toBe("disabled");
        for (const lost of [mirrored, denied, disabled, active] as const) {
          overrides.describe = lost;
          await s.refreshReview();
          expect(s.deskPrivate()).toBe(false);
          overrides.describe = broken;
          await s.refreshReview();
          expect(s.deskPrivate()).toBe(true);
        }

        // The same holds while the delay plays.
        await s.start(12000); report("playing");
        const clock = testClock(), dispose = s.watchReview(clock.host)!;
        clock.host.dispatchEvent(new Event("focus")); await settle();
        expect(s.deskPrivate()).toBe(true);
        expect(s.canReviewPlaying()).toBe(false);
        overrides.describe = mirrored;
        clock.host.dispatchEvent(new Event("focus")); await settle();
        expect(s.deskPrivate()).toBe(false);
        dispose?.();
      } finally { s.stop(); }
    });
  }
  test("a library that is still opening does not hide the desk controls", async () => {
    const { s, overrides } = session();
    overrides.describe = { ...ready, library_ready: false };
    await s.refreshReview();
    expect(s.deskPrivate()).toBe(true);
    expect(s.canReview()).toBe(false);
    s.stop();
  });
  test("hidden unless available on an idle display, including during gesture, Live Delay and Look-Back", async () => {
    const { s, report, overrides } = session();
    try {
      expect(s.canReview()).toBe(false);
      for (const blocked of [disabled, mirrored, active, { ...ready, library_ready: false }]) {
        overrides.describe = blocked; await s.refreshReview();
        expect(s.canReview()).toBe(false);
        await s.openReview(); expect(s.reviewing()).toBe(false);
      }
      delete overrides.describe;
      await s.refreshReview(); await s.camera().refresh();
      expect(s.canReview()).toBe(true);
      await s.start(12000);
      for (const status of ["warming", "gesture", "playing", "unsupported"] as const) {
        report(status);
        expect(s.canReview()).toBe(false);
        await s.openReview(); expect(s.reviewing()).toBe(false);
      }
      s.stop();
      const pending = deferred(); overrides.describe = pending.promise;
      const refreshing = s.refreshReview();
      expect(s.canReview()).toBe(false);
      pending.resolve(ready); await refreshing;
      expect(s.canReview()).toBe(true);
    } finally { s.stop(); }
  });
  test("entry rechecks the display, closes camera setup, and back revokes before refreshing the camera", async () => {
    const { s, overrides, events, calls } = session();
    await s.camera().refresh(); await s.refreshReview();
    overrides.describe = mirrored; await s.openReview();
    expect(s.reviewing()).toBe(false);
    expect(s.canReview()).toBe(false);
    delete overrides.describe; await s.refreshReview();
    const original = s.camera();
    await s.openReview();
    expect(s.reviewing()).toBe(true);
    expect(original.canStart()).toBe(false);
    await s.start(12000); expect(s.status()).toBe("identify");
    await settle(); expect(s.review.mediaGrant()).toEqual(grant(a));
    const close = deferred(); overrides.close_media = close.promise;
    const back = s.backToCamera();
    expect(calls.at(-1)).toEqual({ op: "close_media" });
    expect(s.review.mediaGrant()).toBeNull();
    expect(s.camera()).toBe(original);
    close.resolve({ kind: "closed" }); await back;
    expect(s.status()).toBe("identify");
    expect(s.reviewing()).toBe(false);
    expect(s.camera()).not.toBe(original);
    expect(events.slice(-2)).toEqual(["describe", "look"]);
    s.stop();
  });
  for (const end of ["stopped", "unsupported"] as const) {
    test(`starting again after ${end} is not private until a new check has answered`, async () => {
      const { s, overrides, report } = session();
      await s.camera().refresh(); await s.refreshReview();
      await s.start(12000); report("playing"); report(end);
      expect(s.deskPrivate()).toBe(true);
      const old = deferred(); overrides.describe = old.promise;
      const before = s.refreshReview(); // On its way while the person already presses the button.
      await settle();
      await s.switchCamera();
      expect(s.status()).toBe("identify");
      expect(s.deskPrivate()).toBe(false);
      const next = deferred(); overrides.describe = next.promise;
      const after = s.refreshReview();
      await settle();
      old.resolve(ready); await settle(); // Too old for everyone who waits.
      expect(s.deskPrivate()).toBe(false);
      next.resolve(mirrored); await before; await after;
      expect(s.deskPrivate()).toBe(false);
      overrides.describe = ready; await s.refreshReview();
      expect(s.deskPrivate()).toBe(true);
      s.stop();
    });
  }
  test("stopping during the entry check cannot resurrect the gallery", async () => {
    const { s, overrides } = session();
    await s.refreshReview();
    const check = deferred(); overrides.describe = check.promise;
    const opening = s.openReview();
    await new Promise<void>(done => setImmediate(done));
    s.stop(); check.resolve(ready); await opening;
    expect(s.reviewing()).toBe(false);
    expect(s.status()).toBe("stopped");
  });
});

function warmSession() {
  const f = fixture();
  const sim = createCaptureSim({ surface: "desk" });
  const captureCalls: CaptureRequest[] = [];
  const capturePort: CapturePort = {
    async step(request) {
      captureCalls.push(request);
      return sim.port.step(request);
    },
  };
  let revision = 0n;
  let readerOpen = false;
  const idleTarget = (): Target => ({
    station_id: "local-program",
    session_id: a,
    reader: null,
    revision: String(revision),
    binding_epoch: "1",
  });
  let report!: StageReporter;
  /** The delay that a person chose while a moment was held. */
  const picked: { delay?: number } = {};
  let hidden = false;
  const stageEvents: { op: string; delay?: StageDelay; revision?: string }[] = [];
  const sleep = { slept_ms: 0, dark: false, timers: [] as (() => void)[], reports: [] as boolean[],
    async running(on: boolean) { sleep.reports.push(on); return false; },
    async read() { return { awake_ms: 0, slept_ms: sleep.slept_ms, minimized: false, display: sleep.dark ? null : { shared: false, id: "desk" } }; } };
  const reviewPort: ReviewPort = {
    async step(request) {
      const override = f.overrides[request.op];
      if (!override && request.op === "describe" && readerOpen) {
        f.calls.push(parseReviewRequest(request));
        return { kind: "blocked", code: "playback_active", message: "Stop playback before opening private review.", only_tv: false };
      }
      return f.port.step(request);
    },
  };
  const s = createDelaySession(
    {
      async step(req) {
        stageEvents.push({ op: req.op });
        return { kind: "described", target: idleTarget() };
      },
    },
    idleTarget(),
    capturePort,
    (t, delay, show) => {
      report = show;
      readerOpen = true;
      revision++;
      stageEvents.push({ op: "stage_start", delay, revision: t.revision });
      let stopped = false;
      return {
        get delay() { return picked.delay ?? delay; },
        async tick() {},
        resume() {},
        setSignalLost() {},
        async stop() {
          if (!stopped) {
            stopped = true;
            readerOpen = false;
            revision++;
            stageEvents.push({ op: "stage_stop" });
            show("stopped");
          }
          return true;
        },
      };
    },
    () => hidden,
    reviewPort,
    { port: sleep, io: { now: () => 0, timer(_, fire) { sleep.timers.push(fire); return () => { sleep.timers = sleep.timers.filter(f => f !== fire); }; } } },
  );
  return {
    ...f,
    sleep,
    picked,
    sim,
    captureCalls,
    stageEvents,
    s,
    setHidden(value: boolean) { hidden = value; },
    report: (...args: Parameters<StageReporter>) => report(...args),
  };
}

describe("one question about the screen at a time", () => {
  test("a failed question closes at once, only busy waits", async () => {
    const { s, overrides } = session();
    await s.refreshReview(); await s.camera().refresh(); await s.openReview(); await settle();
    overrides.describe = Promise.reject(new Error("gone"));
    await s.refreshReview().then(settle);
    expect([s.reviewing(), s.deskPrivate()]).toEqual([false, false]);
    s.stop();
  }, 1000);
  test("after a change nobody gets the answer to an older question, and one new question follows", async () => {
    const calls: string[] = [], answers: ((reply: ReviewReply) => void)[] = [];
    const screen = createScreenCheck({ step(request) {
      calls.push(request.op);
      return new Promise(done => answers.push(done));
    } });
    const before = screen.step({ op: "describe" });
    screen.forget(); screen.forget();
    const after = screen.step({ op: "describe" });
    expect(calls).toHaveLength(1);
    answers[0](mirrored); await settle();
    expect(calls).toHaveLength(2);
    answers[1](ready);
    expect(await Promise.all([before, after])).toEqual([ready, ready]);
    expect(calls).toHaveLength(2);
  });
  test("an older answer never stands in for a new one that does not come", async () => {
    const answers = [Promise.resolve(ready), new Promise<ReviewReply>(() => {})];
    const screen = createScreenCheck({ step: () => answers.shift()! });
    const asked = screen.step({ op: "describe" });
    screen.forget();
    expect(await asked).toMatchObject({ code: "denied" });
  }, 5000);
  test("a hung repeat still ends in time after busy answers", async () => {
    let asked = 0;
    const screen = createScreenCheck({ step: () => ++asked < 3 ? Promise.resolve(busy) : new Promise(() => {}) });
    const started = performance.now();
    expect(await screen.step({ op: "describe" })).toMatchObject({ kind: "rejected", code: "denied" });
    expect(performance.now() - started).toBeLessThan(3080);
  }, 5000);
  const busy = { kind: "rejected", code: "busy", message: "" } as const;
  test("busy keeps the last answer, and the same question goes on until it is answered", async () => {
    const { s, overrides, calls } = session();
    await s.refreshReview();
    expect(s.deskPrivate()).toBe(true);
    overrides.describe = busy;
    const asking = s.refreshReview();
    await settle();
    expect(s.deskPrivate()).toBe(true);
    const before = calls.length;
    void s.refreshReview(); s.ensureDeskPrivate(); await settle();
    expect(calls).toHaveLength(before);
    overrides.describe = mirrored;
    await asking;
    expect(s.deskPrivate()).toBe(false);
    s.stop();
  });
  test("busy opens nothing, and without an answer the screen stops being private", async () => {
    const { s, overrides } = session();
    overrides.describe = busy;
    const first = s.refreshReview(); await settle();
    expect([s.deskPrivate(), s.canReview()]).toEqual([false, false]);
    delete overrides.describe; await first;
    expect(s.deskPrivate()).toBe(true);
    await s.camera().refresh(); await s.openReview(); await settle();
    overrides.describe = busy;
    const started = performance.now();
    await s.refreshReview(); await settle();
    expect(performance.now() - started).toBeGreaterThan(2500);
    expect(performance.now() - started).toBeLessThan(4500);
    expect([s.deskPrivate(), s.reviewing()]).toEqual([false, false]);
    s.stop();
  }, 8000);
});

test("a dark screen after sleep closes everything, and the restarted Live Delay asks again", async () => {
  const { s, sleep, overrides, report } = warmSession();
  const tick = async () => { for (const fire of sleep.timers.splice(0)) fire(); await settle(); await settle(); };
  try {
    await s.camera().refresh(); await s.refreshReview(); await s.start(12000); report("playing");
    expect([s.deskPrivate(), s.canReviewPlaying()]).toEqual([true, true]);
    await tick();
    sleep.slept_ms += 3_600_000; sleep.dark = true; await tick();
    expect(s.status()).toBe("waking");
    overrides.describe = mirrored;
    const clock = testClock(), dispose = s.watchReview(clock.host)!;
    clock.tick(500); await settle();
    expect(s.deskPrivate()).toBe(false);
    dispose();
    sleep.dark = false; delete overrides.describe; s.shown(); await settle(); await settle();
    expect(s.status()).toBe("warming");
    s.ensureDeskPrivate(); await settle(); // DelayStage asks when it starts to fill.
    report("playing");
    expect([s.deskPrivate(), s.canReviewPlaying()]).toEqual([true, true]);
  } finally { s.stop(); }
});

test("clips that closed while the window was hidden lead back to the start screen, not to an empty list", async () => {
  const { s, overrides, setHidden } = warmSession();
  await s.camera().refresh(); await s.refreshReview(); await s.openReview(); await settle();
  expect(s.reviewing()).toBe(true);
  setHidden(true); overrides.describe = mirrored;
  await s.refreshReview(); await settle();
  expect(s.review.takes()).toEqual([]);
  setHidden(false); delete overrides.describe;
  await s.refreshReview(); await settle();
  expect([s.reviewing(), s.status()]).toEqual([false, "identify"]);
  await s.refreshReview(true); await s.openReview(); await settle();
  expect(s.review.takes().length).toBeGreaterThan(0);
  s.stop();
});

test("switching the camera during warming drops a screen check from before", async () => {
  const { s, overrides, report } = warmSession();
  await s.camera().refresh(); await s.refreshReview();
  const old = deferred(); overrides.describe = old.promise;
  const before = s.refreshReview(); // The TV is not connected yet.
  await settle();
  await s.start(12000); report("warming", pictureLost);
  expect(s.canSwitch()).toBe(true);
  overrides.describe = mirrored; // Now it is.
  await s.switchCamera();
  expect(s.status()).toBe("identify");
  const after = s.refreshReview();
  old.resolve(ready); await before; await after;
  expect(s.deskPrivate()).toBe(false);
  expect(s.canReview()).toBe(false);
  s.stop();
});

describe("DelayStage background-ingest parking and warm Live Delay return", () => {
  test("opening Review while playing parks reader without stopping capture and Back to camera resumes warm", async () => {
    const { s, sleep, sim, captureCalls, stageEvents, report } = warmSession();
    try {
      await s.camera().refresh();
      await s.refreshReview();
      expect(s.canReview()).toBe(true);
      await s.start(45000);
      expect(s.camera().running()).toBe(true);
      const runId = sim.getActiveRun()?.runId;
      expect(runId).toBeTruthy();

      report("playing");
      expect(s.canReview()).toBe(false);
      expect(s.canReviewPlaying()).toBe(true);

      await s.openReviewPlaying();
      await settle();
      expect(s.reviewing()).toBe(true);
      expect(s.status()).toBe("parked");
      expect(sleep.reports).toEqual([true, false]); // The screen may go dark over saved clips.
      expect(s.camera().running()).toBe(true);
      expect(sim.getActiveRun()?.runId).toBe(runId);
      expect(captureCalls.filter(c => c.op === "stop")).toHaveLength(0);
      expect(s.review.mediaGrant()).toEqual(grant(a));

      await s.backToCamera();
      expect(s.reviewing()).toBe(false);
      expect(s.status()).toBe("warming");
      expect(sleep.reports).toEqual([true, false, true]);
      expect(s.camera().running()).toBe(true);
      expect(sim.getActiveRun()?.runId).toBe(runId);
      expect(captureCalls.filter(c => c.op === "start")).toHaveLength(1);
      expect(captureCalls.filter(c => c.op === "stop")).toHaveLength(0);
      expect(stageEvents.filter(e => e.op === "stage_start").map(e => e.delay)).toEqual([45000, 45000]);
      expect(stageEvents.filter(e => e.op === "describe")).toHaveLength(1);

      report("playing");
      expect(s.canReviewPlaying()).toBe(true);
    } finally { s.stop(); }
  });

  test("a chosen delay is the same after Saved clips, and after a sleep that follows", async () => {
    const { s, sleep, picked, stageEvents, report } = warmSession();
    const delays = () => stageEvents.filter(e => e.op === "stage_start").map(e => e.delay);
    try {
      await s.camera().refresh(); await s.refreshReview(); await s.start(45000);
      picked.delay = 7250; report("playing");
      await s.openReviewPlaying(); await settle(); expect(s.reviewing()).toBe(true);
      await s.backToCamera(); expect(delays()).toEqual([45000, 7250]);
      report("playing"); await settle();
      sleep.slept_ms += 3_600_000;
      for (const fire of sleep.timers.splice(0)) fire();
      for (let i = 0; i < 10; i++) await settle();
      expect(delays()).toEqual([45000, 7250, 7250]);
    } finally { s.stop(); }
  });

  test("sleep leaves private review and a parked camera as they were, and restarts what Back to camera resumed", async () => {
    const { s, sleep, sim, stageEvents, report } = warmSession();
    const wakeUp = async () => {
      sleep.slept_ms += 3_600_000;
      for (const fire of sleep.timers.splice(0)) fire();
      await settle(); await settle();
    };
    const launched = () => stageEvents.filter(e => e.op === "stage_start").length;
    try {
      await s.camera().refresh(); await s.refreshReview(); await s.start(12000); report("playing");
      await s.openReviewPlaying(); await settle();
      await wakeUp();
      expect(s.reviewing()).toBe(true); expect(s.status()).toBe("parked");
      expect(sleep.timers).toEqual([]); expect(launched()).toBe(1);
      const run = sim.getActiveRun()?.runId;
      await s.backToCamera(); await settle(); report("playing");
      expect(launched()).toBe(2); expect(sim.getActiveRun()?.runId).toBe(run);
      await wakeUp();
      expect(launched()).toBe(3); expect(s.status()).toBe("warming"); expect(s.reviewing()).toBe(false);
    } finally { s.stop(); }
  });

  for (const [label, refusal] of [
    ["mirrored_display", mirrored],
    ["denied", denied],
    ["disabled", disabled],
  ] as const) {
    test(`${label} precheck while playing never interrupts playback and hides the playing review trigger`, async () => {
      const { s, sim, captureCalls, stageEvents, overrides, report } = warmSession();
      try {
        await s.camera().refresh();
        await s.refreshReview();
        await s.start(12000);
        const runId = sim.getActiveRun()?.runId;
        report("playing");
        expect(s.canReviewPlaying()).toBe(true);

        overrides.describe = refusal;
        await s.openReviewPlaying();
        expect(s.status()).toBe("playing");
        expect(s.reviewing()).toBe(false);
        expect(s.canReviewPlaying()).toBe(false);
        expect(sim.getActiveRun()?.runId).toBe(runId);
        expect(stageEvents.filter(e => e.op === "stage_stop")).toHaveLength(0);
        expect(captureCalls.filter(c => c.op === "stop")).toHaveLength(0);
      } finally { s.stop(); }
    });
  }

  test("mid-review revocation while parked keeps capture warm and never auto-resumes playback", async () => {
    const { s, sim, captureCalls, stageEvents, overrides, report } = warmSession();
    try {
      await s.camera().refresh();
      await s.refreshReview();
      await s.start(12000);
      const runId = sim.getActiveRun()?.runId;
      report("playing");
      await s.openReviewPlaying();
      await settle();
      expect(s.reviewing()).toBe(true);

      overrides.describe = mirrored;
      await s.refreshReview();
      await settle();
      expect(s.reviewing()).toBe(false);
      expect(s.reviewRefused()).toBe(true);
      expect(s.status()).toBe("parked");
      expect(s.camera().running()).toBe(true);
      expect(sim.getActiveRun()?.runId).toBe(runId);
      expect(captureCalls.filter(c => c.op === "stop")).toHaveLength(0);
      expect(stageEvents.filter(e => e.op === "stage_start")).toHaveLength(1);

      await s.start(12000);
      expect(s.status()).toBe("warming");
      expect(s.reviewRefused()).toBe(false);
      expect(sim.getActiveRun()?.runId).toBe(runId);
      expect(captureCalls.filter(c => c.op === "start")).toHaveLength(1);
      expect(stageEvents.filter(e => e.op === "stage_start")).toHaveLength(2);
      report("playing");
      expect(s.canReviewPlaying()).toBe(false);
    } finally { s.stop(); }
  });

  test("capture loss during parked Review keeps Library open and falls back to identify on Back to camera", async () => {
    const { s, sim, captureCalls, report } = warmSession();
    try {
      await s.camera().refresh();
      await s.refreshReview();
      const original = s.camera();
      await s.start(12000);
      report("playing");
      await s.openReviewPlaying();
      await settle();
      expect(s.reviewing()).toBe(true);

      sim.resetRun();
      await s.checkCamera();
      expect(s.reviewing()).toBe(true);
      expect(s.status()).toBe("parked");
      expect(original.running()).toBe(false);

      await s.backToCamera();
      expect(s.reviewing()).toBe(false);
      expect(s.status()).toBe("identify");
      expect(s.camera()).not.toBe(original);
      expect(captureCalls.filter(c => c.op === "list")).toHaveLength(2);
    } finally { s.stop(); }
  });

  test("hidden window during parked Review stops reader, review and background capture", async () => {
    const { s, sim, captureCalls, setHidden, report } = warmSession();
    await s.camera().refresh();
    await s.refreshReview();
    await s.start(12000);
    report("playing");
    await s.openReviewPlaying();
    await settle();
    expect(s.reviewing()).toBe(true);
    expect(sim.getActiveRun()).toBeDefined();

    setHidden(true);
    s.stop();
    await settle();
    expect(s.reviewing()).toBe(false);
    expect(s.status()).toBe("stopped");
    expect(s.camera().running()).toBe(false);
    expect(sim.getActiveRun()).toBeUndefined();
    expect(captureCalls.filter(c => c.op === "stop")).toHaveLength(1);
  });
});

describe("broken clips in private review", () => {
  test("parses broken clips alongside healthy takes and matches total savedCount", async () => {
    const missingId = "3".repeat(32);
    const unreadableId = "4".repeat(32);
    const reply: ReviewReply = {
      kind: "takes",
      takes: [newer],
      broken: [
        { take_id: missingId, created_at_utc: "2026-12-18T00:00:00.000Z", problem: "missing" },
        { take_id: unreadableId, problem: "unreadable" },
      ],
    };
    expect(parseReviewReply(reply)).toEqual(reply);
    expect(() => parseReviewReply({
      kind: "takes",
      takes: [newer],
      broken: [{ take_id: missingId, problem: "unknown" }],
    })).toThrow();

    const { c, open, overrides } = fixture();
    overrides.list = reply;
    await open();
    expect(c.takes()).toEqual([newer]);
    expect(c.brokenTakes()).toEqual([
      { take_id: missingId, created_at_utc: "2026-12-18T00:00:00.000Z", problem: "missing" },
      { take_id: unreadableId, problem: "unreadable" },
    ]);
    expect(c.savedCount()).toBe(3);
    expect(c.selectedTake()).toEqual(newer);
    expect(c.error()).toBe("");
  });

  test("disk_full on trim and export reports drive full without claiming a copy may exist", async () => {
    const { c, open, overrides } = fixture();
    await open();

    overrides.set_trim = { kind: "rejected", code: "disk_full", message: "The drive is full. Free up space and try again." };
    c.toggleTrim();
    c.setDraftStartMs(1500);
    expect(await c.saveTrim()).toBe(false);
    expect(c.trimError()).toContain("drive is full");
    expect(c.error()).toContain("drive is full");
    c.toggleTrim();
    expect(c.trimError()).toBe("");
    expect(c.error()).toBe("");

    c.toggleTrim();
    c.setDraftStartMs(1500);
    expect(await c.saveTrim()).toBe(false);
    expect(c.trimError()).toContain("drive is full");
    expect(c.error()).toContain("drive is full");
    c.discardTrim();
    expect(c.trimError()).toBe("");
    expect(c.error()).toBe("");

    await c.prepareExport();
    c.setConsentChecked(true);
    overrides.confirm_export = { kind: "rejected", code: "disk_full", message: "The drive is full. Free up space and try again." };
    await c.confirmExport();
    expect(c.exportError()).toContain("drive is full");
    expect(c.exportError()).not.toContain("already exist");
  });

  test("openExportFolder sends no path, works after export, and reports missing command plainly", async () => {
    const { c, open, overrides, calls } = fixture();
    await open();
    // Ignored before an export receipt exists.
    await c.openExportFolder();
    expect(calls.filter(r => r.op === "open_export_folder")).toHaveLength(0);

    await c.prepareExport();
    c.setConsentChecked(true);
    await c.confirmExport();
    expect(c.exportReceipt()).toBeDefined();

    await c.openExportFolder();
    expect(calls.at(-1)).toEqual({ op: "open_export_folder" });
    expect(c.openFolderError()).toBe("");

    overrides.open_export_folder = {
      kind: "rejected",
      code: "export_unavailable",
      message: "Could not open the export folder because this computer has no file manager command for it.",
    };
    await c.openExportFolder();
    expect(c.openFolderError()).toContain("no file manager command");
  });
});
