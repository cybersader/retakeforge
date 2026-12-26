import { describe, expect, test } from "bun:test";
import { createRoot } from "solid-js";
import { createDivingEditor } from "../src/packs/diving-forge/editor";
import golden from "./fixtures/delay-packs.json";
import { backToCameraDisabled } from "../src/lib/reviewPlayback";
import { createPrivateReview } from "../src/lib/privateReview";
import { createReviewPacks } from "../src/lib/packs";
import { reviewPacks } from "../src/packs/registry";
import { boards, groupDives, isDivingData, isDivingInput, normalizeDraft, parseFinaDiveCodePreview } from "../src/packs/diving-forge/types";
import { parsePackReply, parsePackRequest, type PackAnnotationDto, type PackCode, type PackReply, type PackRequest, type SummaryFormat } from "../src/types/packs";
import type { ReviewTakeDto } from "../src/types/review";

const pack_id = "diving-forge";
const a = "a".repeat(32), b = "b".repeat(32), c = "c".repeat(32);
const info = { pack_id, name: "Diving Forge", summary: "Private notes", enabled: false };
const payload = { dive_code: "105B", board: "3m", note: "Hold entry" } as const;
const data = { ...payload, code_scheme: "fina", dive_label: "Forward 2.5 Somersaults Pike" };
const annotation: PackAnnotationDto = { pack_id, take_id: a, revision: "1", updated_at_utc: "2026-12-18T09:00:00Z", data };
const target = { pack_id, take_id: a, expected_revision: "0" };
const saved = { kind: "annotation_saved", annotation } as const;
const list = (...annotations: PackAnnotationDto[]): PackReply => ({ kind: "annotations", pack_id, annotations });
const rejected = (code: PackCode): PackReply => ({ kind: "rejected", code, message: "Refused" });
const codes: PackCode[] = ["mirrored_display", "playback_active", "not_ready", "unknown_pack", "pack_disabled", "not_found",
  "invalid_payload", "stale_revision", "busy", "storage_error", "denied", "consent_required", "stale_export", "export_unavailable", "nothing_to_export"];
const prepared = (format: SummaryFormat = "json", clip_count = 1) => ({ kind: "summary_export_prepared", pack_id,
  format, clip_count, export_token: format === "json" ? a : b, suggested_filename: `notes.${format}`, export_location: "Local exports folder" } as const);
const exported = (format: SummaryFormat = "json", clip_count = 1) => ({ kind: "summary_exported", pack_id, format,
  clip_count, export_id: c, filename: `notes.${format}`, exported_bytes: "1248" } as const);
const cancelled = { kind: "summary_export_cancelled", pack_id } as const;

describe("pack_step v1", () => {
  test("round-trips every request and reply in the Rust golden fixture", () => {
    for (const request of golden.requests) expect(parsePackRequest(request)).toEqual(request);
    for (const reply of golden.replies) expect(parsePackReply(reply)).toEqual(reply);
  });
  const requests: PackRequest[] = [{ op: "describe" }, { op: "set_enabled", pack_id, enabled: true },
    { op: "list_annotations", pack_id }, { op: "set_annotation", ...target, payload }, { op: "clear_annotation", ...target },
    { op: "prepare_summary_export", pack_id, format: "json" }, { op: "prepare_summary_export", pack_id, format: "csv" },
    { op: "confirm_summary_export", pack_id, export_token: a, consent_confirmed: false }, { op: "cancel_summary_export", pack_id }];
  const replies: PackReply[] = [{ kind: "disabled", reason: "not_pilot" }, { kind: "disabled", reason: "library_invalid" },
    { kind: "disabled", reason: "library_unconfigured" }, { kind: "blocked", code: "mirrored_display", message: "" },
    { kind: "blocked", code: "playback_active", message: "" }, { kind: "packs", packs: [info], library_ready: true },
    { kind: "pack_updated", pack: info }, list(annotation), saved, { kind: "annotation_cleared", pack_id, take_id: a },
    prepared(), prepared("csv"), exported(), cancelled, ...codes.map(rejected)];
  test("summary format, IDs, consent, count and byte size are exact wire types", () => {
    for (const value of [prepared(), exported()]) {
      for (const clip_count of [0, 0xffffffff]) expect(parsePackReply({ ...value, clip_count })).toMatchObject({ clip_count });
      for (const clip_count of [-1, 1.1, NaN, Infinity, 0x100000000, "1", null]) {
        expect(() => parsePackReply({ ...value, clip_count })).toThrow();
      }
      expect(() => parsePackReply({ ...value, format: "JSON" })).toThrow();
    }
    expect(() => parsePackRequest({ op: "prepare_summary_export", pack_id, format: "pdf" })).toThrow();
    expect(() => parsePackRequest({ op: "confirm_summary_export", pack_id, export_token: a, consent_confirmed: 1 })).toThrow();
    for (const token of ["", "0".repeat(32), "A".repeat(32)]) {
      expect(() => parsePackRequest({ op: "confirm_summary_export", pack_id, export_token: token, consent_confirmed: true })).toThrow();
      expect(() => parsePackReply({ ...prepared(), export_token: token })).toThrow();
      expect(() => parsePackReply({ ...exported(), export_id: token })).toThrow();
    }
    for (const exported_bytes of [1, "01", "-1", "18446744073709551616"]) {
      expect(() => parsePackReply({ ...exported(), exported_bytes })).toThrow();
    }
  });
  test("requires every key and rejects extras on every request and reply", () => {
    for (const value of [...requests, ...replies]) {
      const parse = "op" in value ? parsePackRequest : parsePackReply;
      expect(parse(value)).toEqual(value);
      expect(() => parse({ ...value, path: "private" })).toThrow();
      for (const field of Object.keys(value)) {
        const copy: Record<string, unknown> = { ...value };
        delete copy[field];
        expect(() => parse(copy)).toThrow();
      }
    }
  });
  test("checks nested DTOs, enums and opaque object boundaries", () => {
    for (const bad of [null, [], {}, { kind: "disabled", reason: "unavailable" }, { kind: "rejected", code: "other", message: "" },
      { kind: "blocked", code: "denied", message: "" }, { kind: "packs", packs: [{ ...info, extra: true }], library_ready: true },
      { kind: "pack_updated", pack: { ...info, enabled: 1 } }, { ...saved, annotation: { ...annotation, extra: true } },
      { kind: "annotations", pack_id, annotations: [{ ...annotation, data: [] }] }]) {
      expect(() => parsePackReply(bad)).toThrow();
    }
    for (const value of [[], null, "text", 1, new Date()]) {
      expect(() => parsePackRequest({ op: "set_annotation", ...target, payload: value })).toThrow();
    }
    expect(parsePackRequest({ op: "set_annotation", ...target, payload: { arbitrary: [1] } }).op).toBe("set_annotation");
  });
  test("keeps decimal u64 revisions lossless and matches the native Take ID constraint", () => {
    const max = "18446744073709551615";
    expect(parsePackReply({ ...saved, annotation: { ...annotation, revision: max } }).kind).toBe("annotation_saved");
    for (const revision of [0, null, "", "00", "-1", "1e3", "18446744073709551616"]) {
      expect(() => parsePackRequest({ op: "clear_annotation", ...target, expected_revision: revision })).toThrow();
      expect(() => parsePackReply({ ...saved, annotation: { ...annotation, revision } })).toThrow();
    }
    for (const take_id of ["", "0".repeat(32), "A".repeat(32), "../clip"]) {
      expect(() => parsePackRequest({ op: "set_annotation", ...target, payload, take_id })).toThrow();
      expect(() => parsePackReply({ kind: "annotation_cleared", pack_id, take_id })).toThrow();
    }
  });
});

describe("Diving Forge vocabulary", () => {
  test("matches the native preview grammar, including flying, twisting and armstand dives", () => {
    for (const [code, label] of Object.entries({
      "101A": "Forward Dive Straight", "105b": data.dive_label, "113B": "Flying Forward 1.5 Somersaults Pike",
      "215C": "Flying Back 2.5 Somersaults Tuck", "313C": "Flying Reverse 1.5 Somersaults Tuck",
      "405C": "Inward 2.5 Somersaults Tuck", "419D": "Flying Inward 4.5 Somersaults Free",
      "5111A": "Forward Dive 0.5 Twist Straight", "5132D": "Forward 1.5 Somersaults 1 Twist Free",
      "5231D": "Back 1.5 Somersaults 0.5 Twist Free", "5499a": "Inward 4.5 Somersaults 4.5 Twists Straight",
      "610A": "Armstand Forward Cutthrough Straight", "611A": "Armstand Forward Dive Straight",
      "612B": "Armstand Forward 1 Somersault Pike", "6243D": "Armstand Back 2 Somersaults 1.5 Twists Free",
      "6399D": "Armstand Reverse 4.5 Somersaults 4.5 Twists Free",
    })) expect(parseFinaDiveCodePreview(code)).toBe(label);
  });
  test("accepts the scalar limits without splitting emoji and strips boundary BOMs", () => {
    const max = { ...payload, dive_code: "🌊".repeat(24), note: "🌊".repeat(500) };
    expect(normalizeDraft(max)).toEqual(max);
    expect(normalizeDraft({ ...payload, dive_code: "\uFEFF105B", note: "\uFEFF Hold entry \uFEFF" })).toEqual(payload);
  });
  test("custom drills survive normalization, invalid text and forged labels do not", () => {
    for (const code of ["hurdle drill", "200A", "121A", "105E", "513D", "5531D", "5101D", "5230D", "642B", "6120D", "１０５Ｂ"]) {
      expect(parseFinaDiveCodePreview(code)).toBeNull();
      expect(normalizeDraft({ ...payload, dive_code: ` ${code} ` })?.dive_code).toBe(code);
      expect(isDivingData({ ...data, dive_code: code, code_scheme: "custom", dive_label: null })).toBe(true);
    }
    for (const invalid of [{ dive_code: "105B\n" }, { dive_code: String.fromCodePoint(0x2028) }, { dive_code: "🌊".repeat(25) },
      { note: "a\rb" }, { note: "\t" }, { note: "🌀".repeat(501) }, { board: "2m" }, { extra: 1 },
      { note: " ", dive_code: null, board: null }]) expect(isDivingInput({ ...payload, ...invalid })).toBe(false);
    expect(isDivingInput({ ...payload, dive_code: "🌊".repeat(24), note: "🌀".repeat(500) })).toBe(true);
    expect(normalizeDraft({ ...payload, dive_code: " 105b ", note: " a\r\nb " })).toEqual({ ...payload, note: "a\nb" });
    for (const board of boards) expect(isDivingInput({ board, dive_code: null, note: null })).toBe(true);
    expect(isDivingData({ ...data, dive_label: "wrong" })).toBe(false);
    expect(isDivingData({ ...data, extra: 1 })).toBe(false);
  });
});

function delayed() {
  let resolve!: (reply: PackReply) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<PackReply>((done, fail) => { resolve = done; reject = fail; });
  return { resolve, reject, promise };
}
const settle = () => new Promise<void>(done => setImmediate(done));

async function fixture(enabled = false, annotations: PackAnnotationDto[] = []) {
  const takes: ReviewTakeDto[] = [a, b, c].map((take_id, i) => ({ take_id, created_at_utc: `2026-12-1${8 - i}T09:00:00Z`,
    duration_ms: 6000, bytes: "100", audio_origin: "synthetic_silence", trim_start_ms: 0, trim_end_ms: 6000,
    trimmed: false, trim_revision: "0", release_authorized: false, release_count: 0 }));
  let checks = 0, busy = false, opens = 0;
  const reviewCalls: string[] = [];
  const review = createPrivateReview({ async step(request) {
    reviewCalls.push(request.op);
    switch (request.op) {
      case "describe":
        checks++;
        if (busy) return { kind: "rejected", code: "busy", message: "Busy" };
        return { kind: "ready", saved_count: 3, min_trim_ms: 1000, library_ready: true, only_tv: false };
      case "list": return { kind: "takes", takes };
      case "open_media": return { kind: "media_grant", take_id: request.take_id, media_token: (++opens).toString(16).padStart(32, "0"), duration_ms: 6000, bytes: "100" };
      case "close_media": return { kind: "closed" };
      case "prepare_export": return { kind: "export_prepared", take_id: request.take_id, release_token: c,
        trim_revision: "0", trim_start_ms: 0, trim_end_ms: 6000, original_duration_ms: 6000, duration_ms: 6000,
        trimmed: false, audio_origin: "synthetic_silence", suggested_filename: "copy.mp4", export_location: "Exports" };
      case "confirm_export": return { kind: "exported", release_id: c, filename: "copy.mp4", exported_bytes: "100",
        take: { ...takes[0], release_authorized: true, release_count: 1 }, trim_start_ms: 0, trim_end_ms: 6000,
        exported_duration_ms: 6000, confirmed_at_utc: "2026-12-18T10:00:00Z" };
      case "cancel_export": return { kind: "export_cancelled" };
      default: throw new Error(`Unexpected review op: ${request.op}`);
    }
  } });
  await review.checkAvailability();
  await review.list();
  const calls: PackRequest[] = [];
  const overrides: Partial<Record<PackRequest["op"], PackReply | Promise<PackReply>>> = {};
  const packs = createReviewPacks(review, reviewPacks, { async step(request) {
    calls.push(parsePackRequest(request));
    const override = overrides[request.op];
    if (override) return override;
    switch (request.op) {
      case "describe": return { kind: "packs", library_ready: true, packs: [{ ...info, enabled }] };
      case "set_enabled": return { kind: "pack_updated", pack: { ...info, enabled: request.enabled } };
      case "list_annotations": return list(...annotations);
      case "prepare_summary_export": return prepared(request.format, annotations.length);
      case "confirm_summary_export": return exported(request.export_token === a ? "json" : "csv", annotations.length);
      case "cancel_summary_export": return cancelled;
      case "set_annotation": return { kind: "annotation_saved", annotation: { ...annotation, take_id: request.take_id,
        revision: String(BigInt(request.expected_revision) + 1n), data: { ...data, ...request.payload } } };
      case "clear_annotation": return { kind: "annotation_cleared", pack_id, take_id: request.take_id };
    }
  } });
  await packs.syncAvailability();
  return { packs, review, slot: packs.slots[0], calls, overrides, checks: () => checks, reviewCalls, busyProbe: () => { busy = true; } };
}

describe("Private Review pack slots", () => {
  test("off makes no annotation calls, enabling waits for native confirmation and disabling erases local state", async () => {
    const { packs, slot, calls, overrides } = await fixture(false, [annotation]);
    expect(packs.available()).toBe(true);
    expect(packs.active()).toEqual([]);
    await slot.write(a, payload, "0");
    expect(calls).toEqual([{ op: "describe" }]);
    const update = delayed();
    overrides.set_enabled = update.promise;
    const enabling = slot.setEnabled(true);
    expect(packs.active()).toEqual([]);
    update.resolve({ kind: "pack_updated", pack: { ...info, enabled: true } });
    await enabling;
    expect(packs.active()).toHaveLength(1);
    expect(slot.annotation(a)).toEqual(annotation);
    slot.changeFilter({ code: "105B" });
    delete overrides.set_enabled;
    await slot.setEnabled(false);
    expect(slot.filter()).toBeUndefined();
    expect(slot.annotation(a)).toBeUndefined();
    expect(packs.active()).toEqual([]);
    expect(calls.map(r => r.op)).toEqual(["describe", "set_enabled", "list_annotations", "set_enabled"]);
  });
  test("create, update, clear and conflict recovery use the server revision without reopening media", async () => {
    const { review, slot, calls, overrides } = await fixture(true);
    const grant = review.mediaGrant();
    await slot.write(a, payload, "0");
    expect(slot.outcome()).toBe("saved");
    expect(slot.annotation(a)).toEqual(annotation);
    await slot.write(a, { ...payload, note: "Changed" }, "1");
    expect(slot.annotation(a)?.data.note).toBe("Changed");
    await slot.write(a, null, "2");
    expect(slot.outcome()).toBe("cleared");
    expect(slot.annotation(a)).toBeUndefined();
    expect(calls.slice(-3).map(r => "expected_revision" in r && r.expected_revision)).toEqual(["0", "1", "2"]);
    overrides.set_annotation = rejected("stale_revision");
    overrides.list_annotations = list({ ...annotation, revision: "9007199254740993" });
    await slot.write(a, payload, "0");
    expect(slot.outcome()).toBe("stale");
    delete overrides.set_annotation;
    await slot.write(a, payload, "9007199254740993");
    expect(calls.at(-1)).toMatchObject({ expected_revision: "9007199254740993" });
    expect(review.mediaGrant()).toBe(grant);
  });
  test("filtered navigation and auto-next skip non-matches without wrapping or renumbering the gallery", async () => {
    const { review, packs, slot } = await fixture(true, [annotation, { ...annotation, take_id: c },
      { ...annotation, take_id: b, data: { ...data, board: "1m" } }]);
    slot.changeFilter({ board: "3m", code: "105b" });
    expect(packs.clips().map(t => t.take_id)).toEqual([a, c]);
    await packs.player.playbackEnded();
    expect(review.selectedId()).toBe(c);
    expect(packs.player.hasNext()).toBe(false);
    await packs.player.prevTake();
    expect(review.selectedId()).toBe(a);
    review.toggleTrim();
    await packs.player.playbackEnded();
    expect(review.selectedId()).toBe(a);
    review.toggleTrim();
    slot.changeFilter({ board: "1m" });
    packs.reconcile();
    expect(review.selectedId()).toBe(b);
    slot.changeFilter({ code: "drill" });
    packs.reconcile();
    expect(packs.noMatches()).toBe(true);
    expect(review.selectedId()).toBeUndefined();
    packs.clearFilters();
    expect(packs.clips()).toEqual(review.takes());
    expect(packs.clips()).toHaveLength(3);
  });
  for (const filtered of [false, true]) test(`open draft suspends Auto-next (filtered: ${filtered})`, async () => {
    const { review, packs, slot } = await fixture(true, [annotation, { ...annotation, take_id: c }]);
    if (filtered) slot.changeFilter({ board: "3m" });
    const grant = review.mediaGrant();
    slot.toggleDrawer({ focus() {} } as HTMLButtonElement);
    review.setPlaying(true);
    await packs.player.playbackEnded();
    expect(review.playing()).toBe(false);
    expect(review.selectedId()).toBe(a);
    // The editor's local draft lives in the keyed grant subtree.
    expect(review.mediaGrant()).toBe(grant);
    expect(packs.editorOpen()).toBe(true);
    expect(slot.drawerOpen()).toBe(true);
    slot.dismiss();
    await packs.player.playbackEnded();
    expect(review.selectedId()).toBe(filtered ? c : b);
  });
  test("a pending Trim In locks filter changes and reselection", async () => {
    const { review, packs, slot } = await fixture(true, [{ ...annotation, take_id: b }]);
    review.toggleTrim();
    review.setDraftStartMs(1500);
    expect(slot.locked()).toBe(true);
    slot.changeFilter({ board: "3m" });
    await packs.reconcile();
    expect(slot.filter()).toBeUndefined();
    expect(review.selectedId()).toBe(a);
    expect(review.draftStartMs()).toBe(1500);
    expect(review.hasUnsavedTrim()).toBe(true);
  });
  test("zero matches retire the grant and clearing the filter opens a fresh one", async () => {
    const { review, packs, slot, reviewCalls } = await fixture(true, [annotation]);
    const token = review.mediaGrant()!.media_token;
    review.setPlaying(true);
    slot.changeFilter({ board: "1m" });
    await packs.reconcile();
    await packs.reconcile();
    expect(review.mediaGrant()).toBeNull();
    expect(review.playing()).toBe(false);
    expect(review.selectedId()).toBeUndefined();
    packs.clearFilters();
    await packs.reconcile();
    expect(review.selectedId()).toBe(a);
    expect(review.mediaGrant()!.media_token).not.toBe(token);
    expect(reviewCalls).toEqual(["describe", "list", "open_media", "close_media", "open_media"]);
  });
  test("a busy opt-out preserves the active editor, annotations and filter", async () => {
    const { slot, overrides } = await fixture(true, [annotation]);
    slot.toggleDrawer({ focus() {} } as HTMLButtonElement);
    slot.changeFilter({ board: "3m" });
    overrides.set_enabled = rejected("busy");
    await slot.setEnabled(false);
    expect(slot.info()?.enabled).toBe(true);
    expect(slot.active()).toBe(true);
    expect(slot.toggling()).toBe(false);
    expect(slot.drawerOpen()).toBe(true);
    expect(slot.filter()).toEqual({ board: "3m" });
    expect(slot.annotation(a)).toEqual(annotation);
    await slot.write(a, payload, "1");
    expect(slot.annotation(a)?.revision).toBe("2");
  });
  test("an in-flight update cannot switch the clip or accept filter changes during export confirmation", async () => {
    const { review, packs, slot, overrides } = await fixture(true, [annotation, { ...annotation, take_id: c }]);
    slot.changeFilter({ board: "3m" });
    const update = delayed();
    overrides.clear_annotation = update.promise;
    const clearing = slot.write(a, null, "1");
    await review.prepareExport();
    expect(review.preparedExport()).toBeDefined();
    update.resolve({ kind: "annotation_cleared", pack_id, take_id: a });
    await clearing;
    slot.changeFilter({ board: "1m" });
    packs.reconcile();
    await packs.player.playbackEnded();
    expect(slot.filter()).toEqual({ board: "3m" });
    expect(review.selectedId()).toBe(a);
    expect(review.preparedExport()).toBeDefined();
    await review.cancelExport();
    packs.reconcile();
    expect(review.selectedId()).toBe(c);
  });
  test("target and payload mismatches never become badges or edits", async () => {
    const { slot, overrides, calls } = await fixture(true);
    await slot.write(b, payload, "0");
    await slot.write(a, { ...payload, extra: true }, "0");
    expect(calls).toHaveLength(2);
    overrides.set_annotation = { ...saved, annotation: { ...annotation, take_id: b } };
    await slot.write(a, payload, "0");
    expect(slot.annotation(a)).toBeUndefined();
    expect(slot.annotation(b)).toBeUndefined();
    overrides.list_annotations = list({ ...annotation, pack_id: "another" });
    await slot.refresh();
    expect(slot.active()).toBe(false);
  });
});

describe("privacy and async fences", () => {
  const losses: PackReply[] = [{ kind: "blocked", code: "mirrored_display", message: "" }, rejected("mirrored_display"),
    rejected("playback_active"), rejected("denied"), { kind: "disabled", reason: "library_invalid" }];
  for (const loss of losses) test(`${loss.kind} ${"code" in loss ? loss.code : "disabled"} purges private state`, async () => {
    const { packs, slot, overrides, checks, review } = await fixture(true, [annotation]);
    slot.toggleDrawer({ focus() {} } as HTMLButtonElement);
    packs.setMenuOpen(true);
    slot.changeFilter({ code: "105B" });
    overrides.clear_annotation = loss;
    await slot.write(a, null, "1");
    expect(slot.annotation(a)).toBeUndefined();
    expect(slot.info()).toBeUndefined();
    expect(slot.filter()).toBeUndefined();
    expect(slot.drawerOpen()).toBe(false);
    expect(packs.menuOpen()).toBe(false);
    expect(packs.available()).toBe(false);
    expect(checks()).toBe(loss.kind === "disabled" ? 2 : 1);
    if (loss.kind !== "disabled") expect(review.availability()).toBe("blocked");
  });
  test("mirror refusal revokes immediately and a busy heartbeat cannot restore private data", async () => {
    const { review, slot, overrides, reviewCalls, busyProbe, checks } = await fixture(true, [annotation]);
    await review.prepareExport();
    expect(review.preparedExport()).toBeDefined();
    busyProbe();
    overrides.list_annotations = { kind: "blocked", code: "mirrored_display", message: "Display mirrored" };
    await slot.refresh();
    expect(checks()).toBe(1);
    expect(review.blockMessage()).toBe("Display mirrored");
    expect(review.availability()).toBe("blocked");
    expect(reviewCalls.slice(-2)).toEqual(["cancel_export", "close_media"]);
    expect(await review.checkAvailability()).toBe(false);
    expect(review.availability()).not.toBe("ready");
    expect(review.takes()).toHaveLength(0);
    expect(review.mediaGrant()).toBeNull();
    expect(review.selectedId()).toBeUndefined();
    expect(review.preparedExport()).toBeUndefined();
    expect(slot.annotation(a)).toBeUndefined();
  });
  for (const boundary of ["disable", "availability", "back"]) {
    for (const op of ["list_annotations", "set_annotation"] as const) {
      test(`late ${op} cannot restore a note after ${boundary}`, async () => {
        const { packs, slot, review, overrides } = await fixture(true);
        const response = delayed();
        overrides[op] = response.promise;
        slot.toggleDrawer({ focus() {} } as HTMLButtonElement);
        const pending = op === "list_annotations" ? slot.refresh() : slot.write(a, payload, "0");
        delete overrides[op];
        let disabling: Promise<void> | undefined;
        switch (boundary) {
          case "disable": disabling = slot.setEnabled(false); break;
          case "availability": await review.close(); await packs.syncAvailability(); break;
          case "back": packs.close(); break;
        }
        response.resolve(op === "list_annotations" ? list(annotation) : saved);
        await Promise.all([pending, disabling]);
        expect(slot.annotation(a)).toBeUndefined();
        expect(slot.drawerOpen()).toBe(false);
        expect(slot.saving()).toBe(false);
        expect(slot.outcome()).toBeUndefined();
      });
    }
  }
  test("late opt-in confirmation after Back cannot restore metadata or fetch annotations", async () => {
    const { packs, slot, overrides, calls } = await fixture();
    const response = delayed();
    overrides.set_enabled = response.promise;
    const pending = slot.setEnabled(true);
    packs.close();
    response.resolve({ kind: "pack_updated", pack: { ...info, enabled: true } });
    await pending;
    expect(slot.info()).toBeUndefined();
    expect(calls.map(r => r.op)).toEqual(["describe", "set_enabled"]);
  });
  for (const op of ["list_annotations", "set_annotation"] as const) {
    test(`clip changes preserve the in-flight ${op} and never restart the scan`, async () => {
      const { packs, slot, review, overrides, calls } = await fixture(true, [annotation]);
      const response = delayed();
      overrides[op] = response.promise;
      const pending = op === "list_annotations" ? slot.refresh() : slot.write(a, payload, "1");
      overrides.list_annotations = rejected("busy");
      const coalesced = op === "list_annotations" ? slot.refresh() : undefined;
      await review.selectTake(b);
      packs.selectionChanged();
      await settle();
      expect(calls.slice(2).map(r => r.op)).toEqual([op]);
      const updated = { ...annotation, revision: "2" };
      response.resolve(op === "list_annotations" ? list(updated) : { ...saved, annotation: updated });
      await Promise.all([pending, coalesced]);
      expect(slot.annotation(a)).toEqual(updated);
      expect(slot.error()).toBe("");
      expect(slot.saving()).toBe(false);
      expect(slot.outcome()).toBeUndefined();
      expect(review.selectedId()).toBe(b);
    });
  }
  test("opening B during A's pending save shows B's fields even if A fails", async () => {
    const { packs, slot, review, overrides } = await fixture(true, [{ ...annotation, take_id: b }]);
    const trigger = { focus() {} } as HTMLButtonElement;
    slot.toggleDrawer(trigger);
    const response = delayed();
    overrides.set_annotation = response.promise;
    const pending = slot.write(a, { ...payload, dive_code: "101A", board: "1m", note: "Take A" }, "0");
    await review.selectTake(b);
    packs.selectionChanged();
    slot.toggleDrawer(trigger);
    expect(slot.drawerOpen()).toBe(true);
    expect(slot.saving()).toBe(true);
    await createRoot(async dispose => {
      const editor = createDivingEditor(slot, () => review.selectedId()!);
      const fields = () => ({ dive_code: editor.code(), board: editor.board(), note: editor.note() });
      try {
        expect(fields()).toEqual(payload);
        response.resolve(rejected("storage_error"));
        await pending;
        expect(slot.saving()).toBe(false);
        expect(slot.error()).not.toBe("");
        expect(fields()).toEqual(payload);
      } finally {
        dispose();
      }
    });
  });
  test("a refresh waits for a pending write and a busy scan keeps the last confirmed data", async () => {
    const { slot, calls, overrides } = await fixture(true);
    const response = delayed();
    overrides.set_annotation = response.promise;
    const writing = slot.write(a, payload, "0");
    overrides.list_annotations = rejected("busy");
    const refresh = slot.refresh();
    await settle();
    expect(calls.at(-1)?.op).toBe("set_annotation");
    response.resolve(saved);
    await Promise.all([writing, refresh]);
    expect(calls.at(-1)?.op).toBe("list_annotations");
    expect(slot.annotation(a)).toEqual(annotation);
    expect(slot.active()).toBe(true);
  });
  test("a privacy refusal on a superseded request still revokes the current selection", async () => {
    const { packs, slot, review, overrides } = await fixture(true, [annotation]);
    const response = delayed();
    overrides.set_annotation = response.promise;
    const pending = slot.write(a, payload, "1");
    await review.selectTake(b);
    packs.selectionChanged();
    await settle();
    response.resolve(rejected("denied"));
    await pending;
    expect(packs.available()).toBe(false);
    expect(slot.annotation(a)).toBeUndefined();
  });
  test("cancel restores focus, selection change drops the trigger without focusing the old clip", async () => {
    const { packs, slot } = await fixture(true);
    let focused = 0;
    const trigger = { focus() { focused++; } } as HTMLButtonElement;
    slot.toggleDrawer(trigger);
    slot.dismiss();
    expect(focused).toBe(1);
    slot.toggleDrawer(trigger);
    packs.selectionChanged();
    expect(slot.drawerOpen()).toBe(false);
    expect(focused).toBe(1);
  });
});


describe("opt-in dive list", () => {
  test("orders all six groups, boards, custom drills and uncoded notes, preserving attempt order", async () => {
    const { review } = await fixture();
    const rows = new Map<string, Record<string, unknown>>();
    const takes: ReviewTakeDto[] = [];
    function add(dive_code?: string | null, board: string | null = null) {
      const take_id = (takes.length + 1).toString(16).padStart(32, "0");
      takes.push({ ...review.takes()[0], take_id });
      if (dive_code !== undefined) {
        const dive_label = dive_code && parseFinaDiveCodePreview(dive_code);
        rows.set(take_id, { dive_code, board, dive_label, code_scheme: dive_label ? "fina" : dive_code ? "custom" : null, note: "Hold" });
      }
      return take_id;
    }
    add(); add(null); add(null, "3m"); add("Hurdle"); add("balance", "5m"); add("balance", "3m");
    add("6243D"); add("5132D"); add("405C"); add("313C"); add("201C"); add("107B");
    const first = add("105B", "3m");
    for (const board of [...boards, null].reverse()) add("105B", board);
    add("101A"); add(); add("BALANCE", "3m");
    const groups = groupDives(takes, id => rows.get(id));
    expect(groups.map(g => g.title)).toEqual(["101A", "105B (1m)", "105B (3m)", "105B (5m)", "105B (7.5m)",
      "105B (10m)", "105B (Dryland)", "105B", "107B", "201C", "313C", "405C", "5132D", "6243D",
      "balance (3m)", "balance (5m)", "Hurdle", "3m notes", "Notes only", "Untagged"]);
    expect(groups[2].subtitle).toBe(data.dive_label);
    expect(groups[2].takes).toHaveLength(2);
    expect(groups[2].takes[0].take_id).toBe(first);
    expect(groups.find(g => g.title === "balance (3m)")?.takes).toHaveLength(2);
    expect(groups.at(-1)?.takes).toHaveLength(2);
    expect(groups.flatMap(g => g.takes)).toHaveLength(takes.length);
  });
  test("rail, Previous, Next and Auto-next share the grouped and filtered sequence", async () => {
    const { packs, slot, review } = await fixture(true, [annotation, { ...annotation, take_id: c }]);
    const ids = () => packs.clips().map(t => t.take_id);
    expect(packs.groups()).toBeUndefined();
    expect(ids()).toEqual([a, b, c]);
    const grant = review.mediaGrant();
    slot.changeGrouping(true);
    expect(review.mediaGrant()).toBe(grant);
    expect(packs.groups()?.map(g => g.title)).toEqual(["105B (3m)", "Untagged"]);
    expect(ids()).toEqual([a, c, b]);
    expect(packs.player.hasPrev()).toBe(false);
    await packs.player.playbackEnded();
    expect(review.selectedId()).toBe(c);
    await packs.player.nextTake();
    expect(review.selectedId()).toBe(b);
    expect(packs.player.hasNext()).toBe(false);
    await packs.player.playbackEnded();
    expect(review.selectedId()).toBe(b);
    await packs.player.prevTake();
    expect(review.selectedId()).toBe(c);
    slot.changeFilter({ board: "3m" });
    expect(ids()).toEqual([a, c]);
    expect(packs.player.hasNext()).toBe(false);
    packs.clearFilters();
    expect(ids()).toEqual([a, c, b]);
    slot.changeGrouping(false);
    expect(ids()).toEqual([a, b, c]);
    expect(review.selectedId()).toBe(c);
    expect(packs.player.hasNext()).toBe(false);
  });
  test("Trim and release confirmation lock the grouping control; disabling resets the view", async () => {
    const { review, slot } = await fixture(true, [annotation]);
    review.toggleTrim();
    review.setDraftStartMs(1500);
    slot.changeGrouping(true);
    expect(slot.grouped()).toBe(false);
    review.toggleTrim();
    await review.prepareExport();
    slot.changeGrouping(true);
    expect(slot.grouped()).toBe(false);
    expect(slot.summary.canStart()).toBe(false);
    await review.cancelExport();
    slot.changeGrouping(true);
    expect(slot.grouped()).toBe(true);
    await slot.setEnabled(false);
    await slot.setEnabled(true);
    expect(slot.grouped()).toBe(false);
  });
});

describe("portable pack summaries", () => {
  test("Back to camera is disabled only during summary or video confirmation", async () => {
    const ui = await Bun.file(new URL("../src/components/library/LibraryShell.tsx", import.meta.url)).text();
    expect(ui).toMatch(/disabled=\{backToCameraDisabled\(packs\)\}/);
    expect(ui).toMatch(/backDisabled=\{backToCameraDisabled\(packs\)\}/);
    const { packs, slot, review, overrides } = await fixture(true, [annotation]);
    expect(backToCameraDisabled(packs)).toBe(false);
    const result = delayed();
    overrides.confirm_summary_export = result.promise;
    await slot.summary.prepare();
    slot.summary.check(true);
    expect(backToCameraDisabled(packs)).toBe(false);
    const summary = slot.summary.confirm();
    expect(backToCameraDisabled(packs)).toBe(true);
    result.resolve(exported());
    await summary;
    expect(slot.summary.receipt()).toEqual(exported());
    expect(backToCameraDisabled(packs)).toBe(false);

    await review.prepareExport();
    review.setConsentChecked(true);
    expect(backToCameraDisabled(packs)).toBe(false);
    const video = review.confirmExport();
    expect(backToCameraDisabled(packs)).toBe(true);
    await video;
    expect(review.exportReceipt()?.filename).toBe("copy.mp4");
    expect(backToCameraDisabled(packs)).toBe(false);
  });
  test("voluntary opt-out cannot lose the confirmation receipt, but a privacy refusal purges immediately", async () => {
    for (const revoked of [false, true]) {
      const { packs, slot, calls, overrides, review } = await fixture(true, [annotation]);
      const result = delayed();
      overrides.confirm_summary_export = result.promise;
      await slot.summary.prepare();
      slot.summary.check(true);
      const confirming = slot.summary.confirm();
      expect(packs.summaryConfirming()).toBe(true);
      await slot.setEnabled(false);
      expect(slot.active()).toBe(true);
      expect(calls.at(-1)?.op).toBe("confirm_summary_export");
      if (revoked) {
        review.revokePrivacy("mirrored_display", "Mirrored");
        await packs.syncAvailability();
        expect(slot.annotatedCount()).toBe(0);
        expect(slot.summary.consent()).toBe(false);
        expect(packs.available()).toBe(false);
      }
      result.resolve(exported());
      await confirming;
      expect(packs.summaryConfirming()).toBe(false);
      expect(slot.summary.receipt()).toEqual(revoked ? undefined : exported());
      expect(calls.some(call => call.op === "set_enabled")).toBe(false);
    }
  });
  test("rail and both transport directions are locked for confirmation in either order", async () => {
    for (const grouped of [false, true]) {
      const { packs, slot, overrides, review, reviewCalls } = await fixture(true, [annotation]);
      slot.changeGrouping(grouped);
      const { player } = packs;
      await player.selectTake(packs.clips()[1].take_id);
      expect(player.hasNext() && player.hasPrev()).toBe(true);
      const current = review.selectedId(), before = reviewCalls.length;
      const result = delayed();
      overrides.confirm_summary_export = result.promise;
      await slot.summary.prepare();
      slot.summary.check(true);
      const confirming = slot.summary.confirm();
      expect(player.navigationDisabled()).toBe(true);
      await player.nextTake();
      await player.prevTake();
      await player.selectTake(packs.clips()[0].take_id);
      expect(reviewCalls).toHaveLength(before);
      expect(review.selectedId()).toBe(current);
      result.resolve(exported());
      await confirming;
      expect(player.navigationDisabled()).toBe(false);
      await player.nextTake();
      expect(review.selectedId()).not.toBe(current);
    }
  });
  test("a dirty draft blocks prepare until cancelled; every summary stage locks editing and clearing filters", async () => {
    const { packs, slot, calls, overrides } = await fixture(true, [annotation]);
    const trigger = { focus() {} } as HTMLButtonElement;
    slot.toggleDrawer(trigger);
    await createRoot(async dispose => {
      try {
        const editor = createDivingEditor(slot, () => a);
        editor.setNote("Unsaved");
        editor.setEdited();
        expect(slot.dirty()).toBe(true);
        expect(slot.summary.canStart()).toBe(false);
        await slot.summary.prepare();
        expect(calls.map(r => r.op)).toEqual(["describe", "list_annotations"]);
        slot.dismiss();
      } finally { dispose(); }
    });
    expect(slot.dirty()).toBe(false);
    slot.changeFilter({ code: "no matches" });
    expect(packs.noMatches()).toBe(true);
    const checkLocked = async () => {
      expect(slot.locked()).toBe(true);
      slot.toggleDrawer(trigger);
      expect(slot.drawerOpen()).toBe(false);
      packs.clearFilters();
      expect(packs.noMatches()).toBe(true);
      await slot.write(a, payload, "1");
      await slot.write(a, null, "1");
      expect(slot.summary.open()).toBe(true);
      expect(calls.some(r => r.op === "set_annotation" || r.op === "clear_annotation")).toBe(false);
    };
    const preparing = slot.summary.prepare();
    await checkLocked();
    await preparing;
    await checkLocked();
    const result = delayed();
    overrides.confirm_summary_export = result.promise;
    slot.summary.check(true);
    const confirming = slot.summary.confirm();
    await checkLocked();
    result.resolve(exported());
    await confirming;
    expect(slot.locked()).toBe(false);
  });
  test("a revision-1 draft cannot adopt revision 2 during stale_export recovery", async () => {
    const { slot, overrides, calls } = await fixture(true, [annotation]);
    await slot.summary.prepare();
    slot.summary.check(true);
    const reload = delayed();
    overrides.confirm_summary_export = rejected("stale_export");
    overrides.list_annotations = reload.promise;
    const confirming = slot.summary.confirm();
    await settle();
    expect(calls.at(-1)?.op).toBe("list_annotations");
    // Simulate an edit as stale-export recovery reloads the saved data.
    slot.toggleDrawer({ focus() {} } as HTMLButtonElement);
    await createRoot(async dispose => {
      try {
        const editor = createDivingEditor(slot, () => a);
        editor.setNote("My draft");
        editor.setEdited();
        expect(editor.baseRevision()).toBe("1");
        reload.resolve(list({ ...annotation, revision: "2", data: { ...data, note: "Newer" } }));
        await confirming;
        expect(slot.annotation(a)?.revision).toBe("2");
        expect(editor.note()).toBe("My draft");
        expect(editor.stale()).toBe(true);
        expect(editor.baseRevision()).toBe("1");
        await slot.write(a, { ...payload, note: editor.note() }, editor.baseRevision());
        expect(slot.outcome()).toBe("stale");
        expect(calls.some(r => r.op === "set_annotation")).toBe(false);
      } finally { dispose(); }
    });
  });
  for (const count of [1, 2]) test(`preflight requires review of ${count} updated notes before dispatch`, async () => {
    const { slot, overrides, calls } = await fixture(true, [annotation]);
    const latest = { ...annotation, revision: "2", data: { ...data, note: "External edit" } };
    overrides.list_annotations = count === 1 ? list(latest) : list(latest, { ...annotation, take_id: b });
    overrides.prepare_summary_export = prepared("json", count);
    await slot.summary.prepare();
    expect(slot.annotation(a)).toEqual(latest);
    expect(slot.annotatedCount()).toBe(count);
    expect(slot.summary.warning()).toBe("Notes updated. Review and click Export notes again.");
    expect(slot.summary.open()).toBe(false);
    expect(calls.some(r => r.op === "prepare_summary_export")).toBe(false);
    await slot.summary.prepare();
    expect(slot.summary.prepared()?.clip_count).toBe(count);
    expect(slot.summary.consent()).toBe(false);
  });
  test("a same-count change during token issuance cancels the unseen snapshot", async () => {
    const { slot, overrides, calls } = await fixture(true, [annotation]);
    const result = delayed();
    overrides.prepare_summary_export = result.promise;
    const preparing = slot.summary.prepare();
    await settle();
    expect(calls.at(-1)?.op).toBe("prepare_summary_export");
    overrides.list_annotations = list({ ...annotation, revision: "2", data: { ...data, note: "New" } });
    result.resolve(prepared());
    await preparing;
    expect(slot.summary.warning()).toContain("Notes updated");
    expect(slot.summary.prepared()).toBeUndefined();
    expect(calls.at(-1)?.op).toBe("cancel_summary_export");
  });
  async function retireDuringPrepare(first: Awaited<ReturnType<typeof fixture>>) {
    const late = delayed(), follow = delayed();
    first.overrides.prepare_summary_export = late.promise;
    const retiring = first.slot.summary.prepare();
    await settle();
    expect(first.calls.at(-1)?.op).toBe("prepare_summary_export");
    first.packs.close();
    expect(first.calls.at(-1)?.op).toBe("cancel_summary_export");
    first.overrides.cancel_summary_export = follow.promise;
    return { late, follow, retiring };
  }
  test("remount waits for the retired prepare and both cancels, then retries a busy describe", async () => {
    const first = await fixture(true, [annotation]);
    const { late, follow, retiring } = await retireDuringPrepare(first);
    const calls: string[] = [];
    const next = createReviewPacks(first.review, reviewPacks, { async step(request) {
      calls.push(request.op);
      if (request.op === "describe") return calls.length === 1 ? rejected("busy") :
        { kind: "packs", library_ready: true, packs: [{ ...info, enabled: true }] };
      return list(annotation);
    } });
    const mounting = next.syncAvailability();
    await settle();
    const duringPrepare = calls.length;
    late.resolve(prepared());
    await retiring;
    await settle();
    const duringCancel = calls.length;
    follow.resolve(cancelled);
    await mounting;
    expect(duringPrepare).toBe(0);
    expect(duringCancel).toBe(0);
    expect(calls).toEqual(["describe", "describe", "list_annotations"]);
    expect(next.available()).toBe(true);
    expect(next.active()[0].annotation(a)).toEqual(annotation);
  });
  test("persistent contention leaves a manual retry, and privacy loss preempts the retry delay", async () => {
    const { review } = await fixture();
    let attempts = 0, busy = true;
    const packs = createReviewPacks(review, reviewPacks, { async step() {
      attempts++;
      return busy ? rejected("busy") : { kind: "packs", library_ready: true, packs: [info] };
    } });
    await packs.syncAvailability();
    expect(attempts).toBe(3);
    expect(packs.discoveryBusy()).toBe(true);
    busy = false;
    await packs.syncAvailability();
    expect(packs.available()).toBe(true);
    expect(packs.discoveryBusy()).toBe(false);

    busy = true;
    const pending = packs.syncAvailability();
    await settle();
    review.revokePrivacy("playback_active", "Playback active");
    await packs.syncAvailability();
    expect(packs.available()).toBe(false);
    await pending;
    expect(attempts).toBe(5);
    expect(packs.discoveryBusy()).toBe(false);
  });
  test("an already mounted review waits for a retired controller's late cancellation before preparing", async () => {
    const first = await fixture(true, [annotation]);
    const second = await fixture(true, [annotation]);
    const { late, follow, retiring } = await retireDuringPrepare(first);
    const preparing = second.slot.summary.prepare("csv");
    await settle();
    expect(second.calls.some(r => r.op === "prepare_summary_export")).toBe(false);
    late.resolve(prepared());
    await retiring;
    await settle();
    expect(first.calls.filter(r => r.op === "cancel_summary_export")).toHaveLength(2);
    expect(second.calls.some(r => r.op === "prepare_summary_export")).toBe(false);
    follow.resolve(cancelled);
    await preparing;
    expect(second.slot.summary.prepared()).toEqual(prepared("csv"));
    second.slot.summary.check(true);
    await second.slot.summary.confirm();
    expect(second.slot.summary.receipt()).toEqual(exported("csv"));
    expect(second.calls.some(r => r.op === "cancel_summary_export")).toBe(false);
  });
  test("opt-in, a saved annotation and an idle writer are prerequisites", async () => {
    const { slot, overrides, calls } = await fixture(false);
    await slot.summary.prepare();
    expect(slot.summary.canStart()).toBe(false);
    await slot.setEnabled(true);
    await slot.summary.prepare();
    expect(slot.summary.canStart()).toBe(false);
    expect(calls.some(r => r.op === "prepare_summary_export")).toBe(false);
    await slot.write(a, payload, "0");
    expect(slot.summary.canStart()).toBe(true);
    const save = delayed();
    overrides.set_annotation = save.promise;
    const writing = slot.write(a, payload, "1");
    expect(slot.summary.canStart()).toBe(false);
    await slot.summary.prepare();
    expect(calls.at(-1)?.op).toBe("set_annotation");
    save.resolve(saved);
    await writing;
    expect(slot.summary.canStart()).toBe(true);
  });
  test("prepare exports nothing and explicit consent admits exactly one confirm, not a video release", async () => {
    const { slot, packs, calls, overrides, review, reviewCalls } = await fixture(true, [annotation, { ...annotation, take_id: c }]);
    const summary = slot.summary;
    slot.changeFilter({ code: "105" });
    summary.check(true);
    await summary.prepare();
    expect(summary.prepared()).toEqual(prepared("json", 2));
    expect(summary.consent()).toBe(false);
    expect(summary.canConfirm()).toBe(false);
    await summary.confirm();
    expect(calls.slice(2)).toEqual([{ op: "list_annotations", pack_id },
      { op: "prepare_summary_export", pack_id, format: "json" }, { op: "list_annotations", pack_id }]);
    await packs.player.playbackEnded();
    expect(review.selectedId()).toBe(a);
    slot.changeGrouping(true);
    expect(slot.grouped()).toBe(false);
    summary.check(true);
    expect(summary.canConfirm()).toBe(true);
    const result = delayed();
    overrides.confirm_summary_export = result.promise;
    const confirming = summary.confirm();
    expect(summary.canConfirm()).toBe(false);
    await summary.confirm();
    await summary.cancel();
    await summary.prepare("csv");
    expect(calls.slice(5)).toEqual([{ op: "confirm_summary_export", pack_id, export_token: a, consent_confirmed: true }]);
    result.resolve(exported("json", 2));
    await confirming;
    expect(summary.open()).toBe(false);
    expect(summary.consent()).toBe(false);
    expect(summary.receipt()).toEqual(exported("json", 2));
    expect(reviewCalls).toEqual(["describe", "list", "open_media"]);
    packs.close();
    expect(summary.receipt()).toBeUndefined();
  });
  test("switching JSON to CSV and back drains cancellation and requires fresh consent each time", async () => {
    const { slot: { summary }, calls, overrides } = await fixture(true, [annotation]);
    await summary.prepare();
    for (const format of ["csv", "json"] as const) {
      summary.check(true);
      const barrier = delayed();
      overrides.cancel_summary_export = barrier.promise;
      const switched = summary.prepare(format);
      expect(summary.prepared()).toBeUndefined();
      expect(summary.consent()).toBe(false);
      await settle();
      expect(calls.at(-1)?.op).toBe("cancel_summary_export");
      barrier.resolve(cancelled);
      await switched;
      expect(summary.prepared()).toEqual(prepared(format));
      expect(summary.canConfirm()).toBe(false);
    }
    await summary.cancel();
    expect(summary.open()).toBe(false);
  });
  for (const late of ["token", "storage_error", "throw"] as const) test(`reversed admission drains a late ${late} before preparing again`, async () => {
    const { slot: { summary }, calls, overrides } = await fixture(true, [annotation]);
    const pending = delayed(), follow = delayed();
    overrides.prepare_summary_export = pending.promise;
    const preparing = summary.prepare();
    await settle();
    const cancellation = summary.cancel();
    expect(summary.open()).toBe(false);
    expect(calls.at(-1)?.op).toBe("cancel_summary_export");
    delete overrides.prepare_summary_export;
    overrides.cancel_summary_export = follow.promise;
    const replacement = summary.prepare("csv");
    if (late === "throw") pending.reject(new Error("secret path"));
    else pending.resolve(late === "token" ? prepared() : rejected(late));
    await preparing;
    await settle();
    expect(calls.slice(2).map(r => r.op)).toEqual(["list_annotations", "prepare_summary_export", "cancel_summary_export", "cancel_summary_export"]);
    expect(summary.prepared()).toBeUndefined();
    follow.resolve(cancelled);
    await Promise.all([cancellation, replacement]);
    expect(summary.prepared()).toEqual(prepared("csv"));
    expect(summary.warning()).toBe("");
  });
  for (const action of ["disable", "close"] as const) test(`${action} drops consent synchronously and cancels the token`, async () => {
    const { slot, packs, calls } = await fixture(true, [annotation]);
    const summary = slot.summary;
    await summary.prepare();
    summary.check(true);
    const work = action === "close" ? packs.close() : slot.setEnabled(false);
    expect(summary.open()).toBe(false);
    expect(summary.consent()).toBe(false);
    expect(calls.at(-1)?.op).toBe("cancel_summary_export");
    await work;
    await summary.confirm();
    expect(calls.some(r => r.op === "confirm_summary_export")).toBe(false);
  });
  test("a native opt-out discards the prior view and token even without a local toggle", async () => {
    const { packs, slot, overrides, calls } = await fixture(true, [annotation]);
    slot.changeGrouping(true);
    await slot.summary.prepare();
    slot.summary.check(true);
    overrides.describe = { kind: "packs", packs: [info], library_ready: true };
    await packs.syncAvailability();
    expect(slot.active()).toBe(false);
    expect(slot.grouped()).toBe(false);
    expect(slot.annotatedCount()).toBe(0);
    expect(slot.summary.consent()).toBe(false);
    expect(slot.summary.prepared()).toBeUndefined();
    expect(calls.at(-1)?.op).toBe("cancel_summary_export");
  });
  test("disabling during a format switch never admits the queued prepare", async () => {
    const { slot, overrides, calls } = await fixture(true, [annotation]);
    const barrier = delayed();
    await slot.summary.prepare();
    overrides.cancel_summary_export = barrier.promise;
    const switching = slot.summary.prepare("csv");
    const disabling = slot.setEnabled(false);
    expect(slot.summary.open()).toBe(false);
    barrier.resolve(cancelled);
    await Promise.all([switching, disabling]);
    expect(calls.filter(r => r.op === "prepare_summary_export")).toHaveLength(1);
    expect(slot.active()).toBe(false);
    expect(slot.summary.prepared()).toBeUndefined();
  });
  test("Back still drains an unobserved native token after the session ends", async () => {
    const { slot, packs, overrides, calls } = await fixture(true, [annotation]);
    const late = delayed();
    overrides.prepare_summary_export = late.promise;
    const pending = slot.summary.prepare();
    await settle();
    packs.close();
    expect(slot.summary.open()).toBe(false);
    late.resolve(prepared());
    await pending;
    await settle();
    expect(calls.slice(-2).map(r => r.op)).toEqual(["cancel_summary_export", "cancel_summary_export"]);
    expect(slot.summary.prepared()).toBeUndefined();
    expect(slot.annotation(a)).toBeUndefined();
  });
  for (const failure of ["storage_error", "export_unavailable", "throw", "mismatched receipt"] as const) {
    test(`ambiguous confirmation (${failure}) warns a copy may exist and never retries`, async () => {
      const { slot: { summary }, calls, overrides } = await fixture(true, [annotation]);
      await summary.prepare();
      summary.check(true);
      const result = delayed();
      overrides.confirm_summary_export = result.promise;
      const confirming = summary.confirm();
      if (failure === "throw") result.reject(new Error("secret path"));
      else result.resolve(failure === "mismatched receipt" ? exported("csv") : rejected(failure));
      await confirming;
      await summary.confirm();
      expect(summary.receipt()).toBeUndefined();
      expect(summary.open()).toBe(false);
      expect(summary.consent()).toBe(false);
      expect(summary.warning()).toContain("copy may already exist in the exports folder");
      expect(summary.warning()).not.toContain("secret");
      expect(calls.filter(r => r.op === "confirm_summary_export")).toHaveLength(1);
    });
  }
  test("a changed annotation count invalidates the token and scans the full library, not just the filter", async () => {
    const { slot, overrides, calls } = await fixture(true, [annotation]);
    slot.changeFilter({ code: "non-matching" });
    const result = delayed();
    overrides.prepare_summary_export = result.promise;
    const preparing = slot.summary.prepare();
    await settle();
    overrides.list_annotations = list(annotation, { ...annotation, take_id: b });
    result.resolve(prepared("json", 2));
    await preparing;
    expect(slot.annotatedCount()).toBe(2);
    expect(slot.summary.open()).toBe(false);
    expect(slot.summary.warning()).toContain("Notes changed");
    expect(calls.slice(-2).map(r => r.op)).toEqual(["cancel_summary_export", "list_annotations"]);
    await slot.summary.prepare();
    expect(slot.summary.prepared()?.clip_count).toBe(2);
    expect(slot.summary.consent()).toBe(false);
  });
  test("stale consent refreshes saved notes; no remaining notes removes the trigger", async () => {
    const { slot, overrides } = await fixture(true, [annotation]);
    const summary = slot.summary;
    await summary.prepare();
    summary.check(true);
    overrides.confirm_summary_export = rejected("stale_export");
    overrides.list_annotations = list({ ...annotation, revision: "2" });
    await summary.confirm();
    expect(summary.warning()).toContain("Notes changed");
    expect(summary.consent()).toBe(false);
    expect(summary.open()).toBe(false);
    expect(slot.annotation(a)?.revision).toBe("2");
    overrides.prepare_summary_export = rejected("nothing_to_export");
    overrides.list_annotations = list();
    await summary.prepare();
    expect(summary.warning()).toContain("Notes updated");
    expect(summary.canStart()).toBe(false);
    expect(slot.annotatedCount()).toBe(0);
  });
  test("a refusal during cancellation revokes the gallery and blocks a replacement token", async () => {
    const { slot, overrides, calls, review } = await fixture(true, [annotation]);
    await slot.summary.prepare();
    overrides.cancel_summary_export = rejected("denied");
    await slot.summary.prepare("csv");
    expect(slot.summary.open()).toBe(false);
    expect(review.availability()).toBe("blocked");
    expect(calls.filter(r => r.op === "prepare_summary_export")).toHaveLength(1);
  });
  for (const loss of [{ kind: "blocked", code: "mirrored_display", message: "Mirrored" } as const,
    rejected("playback_active"), rejected("mirrored_display"), rejected("denied")]) {
    test(`${loss.kind} ${"code" in loss && loss.code} purges consent and private state before cancellation completes`, async () => {
      const { slot, review, overrides, packs } = await fixture(true, [annotation]);
      slot.changeGrouping(true);
      const summary = slot.summary;
      await summary.prepare();
      summary.check(true);
      const cancel = delayed();
      overrides.cancel_summary_export = cancel.promise;
      overrides.confirm_summary_export = loss;
      await summary.confirm();
      expect(review.availability()).toBe("blocked");
      expect(review.mediaGrant()).toBeNull();
      expect(packs.available()).toBe(false);
      expect(slot.grouped()).toBe(false);
      expect(slot.annotatedCount()).toBe(0);
      expect(summary.open()).toBe(false);
      expect(summary.consent()).toBe(false);
      expect(summary.receipt()).toBeUndefined();
      expect(summary.warning()).toBe("");
      cancel.resolve(cancelled);
    });
  }
});
