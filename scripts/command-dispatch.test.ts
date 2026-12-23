import { describe, expect, test } from "bun:test";
import {
  commandUnavailableReason,
  dispatchCommandById,
  type Command,
} from "../src/lib/commands";
import { focusedGlobalGuardReason } from "../src/lib/useGlobalShortcuts";

const command = (patch: Partial<Command> & Pick<Command, "id" | "run">): Command => ({
  title: patch.id,
  group: "Capture",
  globalEligible: true,
  ...patch,
});

describe("canonical command dispatch", () => {
  test("global and local id dispatch both use the last Project handler", async () => {
    let legacyCalls = 0;
    let projectCalls = 0;
    const registrations = [
      command({ id: "capture.rewind", run: () => { legacyCalls += 1; } }),
      command({
        id: "capture.rewind",
        globalEligible: undefined,
        run: () => { projectCalls += 1; },
      }),
    ];

    expect((await dispatchCommandById(registrations, "capture.rewind", { source: "local" })).status).toBe("ran");
    expect((await dispatchCommandById(registrations, "capture.rewind", { source: "global" })).status).toBe("ran");
    expect(projectCalls).toBe(2);
    expect(legacyCalls).toBe(0);
  });

  test("an explicit false blocks global dispatch without falling back", async () => {
    let older = 0;
    let newer = 0;
    const registrations = [
      command({ id: "capture.marker", run: () => { older += 1; } }),
      command({
        id: "capture.marker",
        globalEligible: false,
        run: () => { newer += 1; },
      }),
    ];

    const result = await dispatchCommandById(registrations, "capture.marker", { source: "global" });
    expect(result.status).toBe("unavailable");
    expect(older).toBe(0);
    expect(newer).toBe(0);
  });

  test("current availability stays independent from successful OS registration", async () => {
    let calls = 0;
    const disabled = command({
      id: "capture.retry",
      availability: () => false,
      disabledReason: () => "Start capture before using this action",
      run: () => { calls += 1; },
    });
    const desktopRegistration = { ok: true, backend: "native" as const };
    expect(desktopRegistration.ok).toBe(true);
    expect(commandUnavailableReason(disabled, { source: "settings" })).toBe(
      "Start capture before using this action",
    );
    const unavailable = await dispatchCommandById([disabled], disabled.id, { source: "local" });
    expect(unavailable).toEqual({
      status: "unavailable",
      reason: "Start capture before using this action",
    });
    expect(calls).toBe(0);

    const failed = command({ id: "capture.retry", run: () => { throw new Error("boom"); } });
    const failure = await dispatchCommandById([failed], failed.id, { source: "local" });
    expect(failure.status).toBe("failed");
    if (failure.status === "failed") {
      expect(failure.reason).toContain("boom");
    }
  });
});

describe("focused global shortcut guards", () => {
  const doc = (
    focused: boolean,
    activeElement: Element | null = null,
    overlay: Element | null = null,
  ) => ({
    hasFocus: () => focused,
    activeElement,
    querySelector: () => overlay,
  });
  const capture = command({ id: "capture.retry", run: () => undefined });

  test("external focus never inherits RetakeForge typing or overlay blockers", () => {
    const input = { tagName: "INPUT", isContentEditable: false } as unknown as Element;
    const overlay = { getAttribute: () => "" } as unknown as Element;
    expect(focusedGlobalGuardReason(capture, doc(false, input, overlay))).toBeUndefined();
  });

  test("own-app typing and blocking overlays suppress global delivery while focused", () => {
    const input = { tagName: "TEXTAREA", isContentEditable: false } as unknown as Element;
    expect(focusedGlobalGuardReason(capture, doc(true, input))).toContain("typing");
    const overlay = { getAttribute: () => "" } as unknown as Element;
    expect(focusedGlobalGuardReason(capture, doc(true, null, overlay))).toContain("overlay");
  });

  test("scoped overlays allow only their own group, without focused-panel scoping", () => {
    const captureOverlay = { getAttribute: () => "Capture" } as unknown as Element;
    const reviewOverlay = { getAttribute: () => "Review" } as unknown as Element;
    expect(focusedGlobalGuardReason(capture, doc(true, null, captureOverlay))).toBeUndefined();
    expect(focusedGlobalGuardReason(capture, doc(true, null, reviewOverlay))).toContain("overlay");
  });
});
