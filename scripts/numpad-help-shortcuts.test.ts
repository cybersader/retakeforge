import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  commandForKeyCandidates,
  dispatchCommand,
  fmtKeys,
  fmtKeysFor,
  IS_MAC,
  suppressLocalForGlobal,
  type Command,
} from "../src/lib/commands";
import { globalBindings, globalBindOwnsEvent, toAccelerator } from "../src/lib/globalKeymap";
import { effectiveKeys, resetBinding, setBinding } from "../src/lib/keymap";
import { shellUtilityCommands } from "../src/lib/shellCommands";
import {
  eventCombo,
  eventComboCandidates,
  globalEventCombo,
  normalize,
  numpadTokenForEvent,
} from "../src/lib/useHotkey";
import {
  HELP_COMMAND_ID,
  HELP_DEFAULT_KEYS,
  installHelpLifecycle,
  isHelpRelease,
} from "../src/components/overlays/HotkeyHelp";

function keyEvent(patch: Partial<KeyboardEvent> & Pick<KeyboardEvent, "key" | "code">): KeyboardEvent {
  return {
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    target: null,
    preventDefault: () => undefined,
    ...patch,
  } as KeyboardEvent;
}

class FakeEventTarget {
  readonly listeners = new Map<string, Set<EventListener>>();
  overlay: Element | null = null;

  addEventListener(type: string, listener: EventListener) {
    const listeners = this.listeners.get(type) ?? new Set<EventListener>();
    listeners.add(listener);
    this.listeners.set(type, listeners);
  }

  removeEventListener(type: string, listener: EventListener) {
    this.listeners.get(type)?.delete(listener);
  }

  querySelector(): Element | null {
    return this.overlay;
  }

  dispatch(type: string, event: Event) {
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }
}

function command(id: string, key: string, run: () => void, available = true): Command {
  return {
    id,
    title: id,
    group: "Test",
    keys: [key],
    availability: () => available,
    disabledReason: () => available ? undefined : "disabled for test",
    run,
  };
}

describe("shared keyboard event normalization", () => {
  test("Settings capture preserves supported numpad digits, operators, and Enter", () => {
    const cases: Array<[string, string, string]> = [
      ["1", "Numpad1", "numpad1"],
      ["+", "NumpadAdd", "numpadadd"],
      [".", "NumpadDecimal", "numpaddecimal"],
      ["/", "NumpadDivide", "numpaddivide"],
      ["Enter", "NumpadEnter", "numpadenter"],
      ["=", "NumpadEqual", "numpadequal"],
      ["*", "NumpadMultiply", "numpadmultiply"],
      ["-", "NumpadSubtract", "numpadsubtract"],
    ];
    for (const [key, code, expected] of cases) {
      const event = keyEvent({ key, code });
      expect(numpadTokenForEvent(event)).toBe(expected);
      expect(eventCombo(event)).toBe(expected);
    }
  });

  test("numpad-specific candidate precedes the unchanged legacy plain-key fallback", () => {
    expect(eventComboCandidates(keyEvent({ key: "1", code: "Numpad1" }))).toEqual(["numpad1", "1"]);
    expect(eventComboCandidates(keyEvent({ key: "Enter", code: "NumpadEnter", ctrlKey: true }))).toEqual([
      "mod+numpadenter",
      "enter+mod",
    ]);
  });

  test("space, modifiers, shifted punctuation, and F13-F24 retain stable matching", () => {
    expect(eventCombo(keyEvent({ key: " ", code: "Space" }))).toBe("space");
    expect(eventCombo(keyEvent({ key: "R", code: "KeyR", ctrlKey: true, shiftKey: true }))).toBe("mod+shift+r");
    expect(eventComboCandidates(keyEvent({ key: "<", code: "Comma", shiftKey: true }))).toEqual([
      "<+shift",
      "<",
    ]);
    expect(eventCombo(keyEvent({ key: "F13", code: "F13", altKey: true }))).toBe("alt+f13");
    expect(eventCombo(keyEvent({ key: "F24", code: "F24" }))).toBe("f24");
  });
});

describe("ordered command matching", () => {
  test("an available explicit numpad owner dispatches exactly once", async () => {
    let numpadCalls = 0;
    let plainCalls = 0;
    const commands = [
      command("plain", "1", () => { plainCalls += 1; }),
      command("numpad", "numpad1", () => { numpadCalls += 1; }),
    ];
    const match = commandForKeyCandidates(
      commands,
      eventComboCandidates(keyEvent({ key: "1", code: "Numpad1" })),
    )!;
    expect(match.command.id).toBe("numpad");
    expect(match.candidateIndex).toBe(0);
    expect((await dispatchCommand(match.command, { source: "local" })).status).toBe("ran");
    expect({ numpadCalls, plainCalls }).toEqual({ numpadCalls: 1, plainCalls: 0 });
  });

  test("a disabled explicit numpad owner blocks plain-key fallthrough", async () => {
    let numpadCalls = 0;
    let plainCalls = 0;
    const commands = [
      command("plain", "1", () => { plainCalls += 1; }),
      command("numpad", "numpad1", () => { numpadCalls += 1; }, false),
    ];
    const match = commandForKeyCandidates(
      commands,
      eventComboCandidates(keyEvent({ key: "1", code: "Numpad1" })),
    )!;
    expect(match.command.id).toBe("numpad");
    expect((await dispatchCommand(match.command, { source: "local" })).status).toBe("unavailable");
    expect({ numpadCalls, plainCalls }).toEqual({ numpadCalls: 0, plainCalls: 0 });
  });

  test("a saved plain-key binding remains the one fallback when no numpad owner exists", async () => {
    let calls = 0;
    const commands = [command("plain", "1", () => { calls += 1; })];
    const match = commandForKeyCandidates(
      commands,
      eventComboCandidates(keyEvent({ key: "1", code: "Numpad1" })),
    )!;
    expect(match.command.id).toBe("plain");
    expect(match.candidateIndex).toBe(1);
    await dispatchCommand(match.command, { source: "local" });
    expect(calls).toBe(1);
  });
});

describe("native and portal accelerator inputs", () => {
  test("maps every supported numpad token explicitly for native registration", () => {
    expect(toAccelerator("numpad0")).toBe("Numpad0");
    expect(toAccelerator("mod+numpad9")).toBe("CommandOrControl+Numpad9");
    expect(toAccelerator("numpadadd")).toBe("NumpadAdd");
    expect(toAccelerator("numpaddecimal")).toBe("NumpadDecimal");
    expect(toAccelerator("numpaddivide")).toBe("NumpadDivide");
    expect(toAccelerator("numpadenter")).toBe("NumpadEnter");
    expect(toAccelerator("numpadequal")).toBe("NumpadEqual");
    expect(toAccelerator("numpadmultiply")).toBe("NumpadMultiply");
    expect(toAccelerator("numpadsubtract")).toBe("NumpadSubtract");
  });

  test("preserves raw punctuation, modifiers, space, and macro-pad function keys", () => {
    expect(toAccelerator("mod+,")).toBe("CommandOrControl+,");
    expect(toAccelerator("shift+.")).toBe("Shift+.");
    expect(toAccelerator("alt+space")).toBe("Alt+Space");
    expect(toAccelerator("mod+shift+f13")).toBe("CommandOrControl+Shift+F13");
    expect(toAccelerator("f24")).toBe("F24");
  });
});

describe("registry-backed help and module discovery", () => {
  test("utility actions are rebindable registry commands with no global defaults", async () => {
    let help = 0;
    let labels = 0;
    const commands = shellUtilityCommands({
      openHelp: () => { help += 1; },
      toggleModuleLabels: () => { labels += 1; },
    });
    expect(commands.map((entry) => [entry.id, entry.keys, entry.globalEligible])).toEqual([
      [HELP_COMMAND_ID, HELP_DEFAULT_KEYS, undefined],
      ["view.module-labels.toggle", [], undefined],
    ]);
    await commands[0].run({ source: "local" });
    await commands[1].run({ source: "local" });
    expect({ help, labels }).toEqual({ help: 1, labels: 1 });
  });

  test("help release follows effective rebound keys rather than hardcoded defaults", () => {
    setBinding(HELP_COMMAND_ID, ["numpad1"]);
    try {
      expect(effectiveKeys(HELP_COMMAND_ID, HELP_DEFAULT_KEYS)).toEqual(["numpad1"]);
      expect(isHelpRelease(keyEvent({ key: "1", code: "Numpad1" }), effectiveKeys(HELP_COMMAND_ID, HELP_DEFAULT_KEYS))).toBe(true);
      expect(isHelpRelease(keyEvent({ key: "?", code: "Slash", shiftKey: true }), effectiveKeys(HELP_COMMAND_ID, HELP_DEFAULT_KEYS))).toBe(false);
    } finally {
      resetBinding(HELP_COMMAND_ID);
    }
    expect(normalize(HELP_DEFAULT_KEYS[0])).toBe("?");
  });

  test("hold lifecycle closes on physical-key release, blur, and unmount cleanup", () => {
    const doc = new FakeEventTarget();
    const win = new FakeEventTarget();
    let open = false;
    let closes = 0;
    const cleanup = installHelpLifecycle({
      documentTarget: doc,
      windowTarget: win,
      open: () => open,
      keys: () => HELP_DEFAULT_KEYS,
      close: () => { closes += 1; open = false; },
    });

    doc.dispatch("keydown", keyEvent({ key: "?", code: "Slash", shiftKey: true }) as unknown as Event);
    open = true;
    doc.dispatch("keyup", keyEvent({ key: "/", code: "Slash", shiftKey: false }) as unknown as Event);
    expect({ open, closes }).toEqual({ open: false, closes: 1 });

    open = true;
    win.dispatch("blur", {} as Event);
    expect({ open, closes }).toEqual({ open: false, closes: 2 });

    open = true;
    cleanup();
    expect({ open, closes }).toEqual({ open: false, closes: 3 });
    expect([...doc.listeners.values()].every((listeners) => listeners.size === 0)).toBe(true);
    expect([...win.listeners.values()].every((listeners) => listeners.size === 0)).toBe(true);
  });
});

describe("how Help says that it closes", () => {
  test("only a held key is there to be released", () => {
    const doc = new FakeEventTarget();
    let open = false;
    let held = false;
    installHelpLifecycle({
      documentTarget: doc,
      windowTarget: new FakeEventTarget(),
      open: () => open,
      keys: () => HELP_DEFAULT_KEYS,
      close: () => { open = false; },
      held: (now) => { held = now; },
    });
    // From the menu.
    open = true;
    expect(held).toBe(false);
    doc.dispatch("keydown", keyEvent({ key: "Escape", code: "Escape" }) as unknown as Event);
    expect(open).toBe(false);
    // With its key.
    doc.dispatch("keydown", keyEvent({ key: "F1", code: "F1" }) as unknown as Event);
    open = true;
    expect(held).toBe(true);
    doc.dispatch("keyup", keyEvent({ key: "F1", code: "F1" }) as unknown as Event);
    expect({ open, held }).toEqual({ open: false, held: false });
    // A key that opened nothing is forgotten.
    doc.dispatch("keydown", keyEvent({ key: "F1", code: "F1" }) as unknown as Event);
    doc.dispatch("keyup", keyEvent({ key: "F1", code: "F1" }) as unknown as Event);
    expect(held).toBe(false);
  });
});

/**
 * OS-global capture keeps physical Control and Meta apart so Meta does not collapse
 * into Control on Linux/Windows. The in-app `mod` shorthand is unchanged: only the
 * global Settings branch reads the physical helper.
 */
describe("physical modifier capture for OS-global binds", () => {
  test("Control, Meta, and Control+Meta stay distinct all the way to the accelerator", () => {
    const ctrlOnly = keyEvent({ key: "R", code: "KeyR", ctrlKey: true });
    const metaOnly = keyEvent({ key: "R", code: "KeyR", metaKey: true });
    const both = keyEvent({ key: "R", code: "KeyR", ctrlKey: true, metaKey: true });

    expect(globalEventCombo(ctrlOnly)).toBe("ctrl+r");
    expect(globalEventCombo(metaOnly)).toBe("meta+r");
    expect(globalEventCombo(both)).toBe("ctrl+meta+r");

    expect(toAccelerator(globalEventCombo(ctrlOnly))).toBe("Control+R");
    expect(toAccelerator(globalEventCombo(metaOnly))).toBe("Super+R");
    expect(toAccelerator(globalEventCombo(both))).toBe("Control+Super+R");
  });

  test("Shift and Alt ride along without reintroducing the mod collapse", () => {
    expect(globalEventCombo(keyEvent({ key: "R", code: "KeyR", metaKey: true, shiftKey: true }))).toBe("meta+shift+r");
    expect(globalEventCombo(keyEvent({ key: "R", code: "KeyR", ctrlKey: true, altKey: true, shiftKey: true }))).toBe(
      "ctrl+alt+shift+r",
    );
    expect(globalEventCombo(keyEvent({ key: "R", code: "KeyR", ctrlKey: true, metaKey: true, altKey: true, shiftKey: true }))).toBe(
      "ctrl+meta+alt+shift+r",
    );
    expect(toAccelerator(globalEventCombo(keyEvent({ key: "R", code: "KeyR", metaKey: true, shiftKey: true })))).toBe(
      "Super+Shift+R",
    );
  });

  test("function keys, numpad identity, space, and punctuation reuse the existing key derivation", () => {
    expect(globalEventCombo(keyEvent({ key: "F13", code: "F13", metaKey: true }))).toBe("meta+f13");
    expect(globalEventCombo(keyEvent({ key: "F24", code: "F24" }))).toBe("f24");
    expect(globalEventCombo(keyEvent({ key: "1", code: "Numpad1", metaKey: true }))).toBe("meta+numpad1");
    expect(globalEventCombo(keyEvent({ key: "Enter", code: "NumpadEnter", ctrlKey: true, metaKey: true }))).toBe(
      "ctrl+meta+numpadenter",
    );
    expect(globalEventCombo(keyEvent({ key: " ", code: "Space", metaKey: true }))).toBe("meta+space");
    expect(globalEventCombo(keyEvent({ key: ",", code: "Comma", ctrlKey: true, metaKey: true }))).toBe("ctrl+meta+,");
    expect(globalEventCombo(keyEvent({ key: "<", code: "Comma", metaKey: true, shiftKey: true }))).toBe("meta+shift+<");

    expect(toAccelerator(globalEventCombo(keyEvent({ key: "F13", code: "F13", metaKey: true })))).toBe("Super+F13");
    expect(toAccelerator(globalEventCombo(keyEvent({ key: "1", code: "Numpad1", metaKey: true })))).toBe("Super+Numpad1");
    expect(toAccelerator(globalEventCombo(keyEvent({ key: ",", code: "Comma", ctrlKey: true, metaKey: true })))).toBe(
      "Control+Super+,",
    );
  });

  test("a modifier-only press yields a degenerate combo, which is why capture filters it first", () => {
    // Settings never persists these: its IS_MODIFIER guard returns before the helper runs.
    const isModifier = (k: string) => ["control", "shift", "alt", "meta"].includes(k.toLowerCase());
    for (const [key, code] of [["Meta", "MetaLeft"], ["Control", "ControlLeft"], ["Shift", "ShiftLeft"], ["Alt", "AltLeft"]] as const) {
      expect(isModifier(key)).toBe(true);
      expect(globalEventCombo(keyEvent({ key, code }))).toBe(key.toLowerCase());
    }
    // Held-down modifier state would otherwise duplicate the token.
    expect(globalEventCombo(keyEvent({ key: "Meta", code: "MetaLeft", metaKey: true }))).toBe("meta+meta");
  });

  test("local in-app capture, candidates, and legacy saved mod values are unchanged", () => {
    const metaOnly = keyEvent({ key: "R", code: "KeyR", metaKey: true });
    const both = keyEvent({ key: "R", code: "KeyR", ctrlKey: true, metaKey: true });
    expect(eventCombo(metaOnly)).toBe("mod+r");
    expect(eventCombo(both)).toBe("mod+r");
    expect(eventComboCandidates(metaOnly)).toEqual(["mod+r"]);
    expect(eventComboCandidates(keyEvent({ key: "1", code: "Numpad1", metaKey: true }))).toEqual(["mod+numpad1", "1+mod"]);
    expect(normalize("Mod+Shift+A")).toBe("a+mod+shift");

    // Saved/default `mod` values still convert exactly as before — no migration, no rewrite.
    expect(toAccelerator("mod+shift+r")).toBe("CommandOrControl+Shift+R");
    expect(globalBindings()).toEqual({
      "capture.rewind": "mod+shift+r",
      "capture.marker": "mod+shift+m",
      "capture.retry": "mod+shift+t",
      "capture.pause": "mod+shift+p",
      // Monitor-follow on/off ships as a default global hotkey bound to Meta+Shift+F for easy left-hand reach.
      "automation.monitor-follow.toggle": "meta+shift+f",
    });
  });

  /**
   * ForgeSettings is a SolidJS component whose capture effects only run inside a mounted
   * settings surface with a live command registry, so the branch wiring is asserted against
   * the source rather than a mounted render. The behavioral contracts themselves (helper
   * output, accelerator conversion, local combo shape) are covered by the tests above.
   */
  test("Settings uses the physical helper for global capture and plain eventCombo locally", () => {
    const src = readFileSync(join(import.meta.dir, "../src/components/ForgeSettings.tsx"), "utf8");
    // Global capture unions the event's own flags with physically held modifiers
    // (WebKitGTK reports Meta's keydown as "Super" or "OS"),
    // so the save line is no longer a bare globalEventCombo(e).
    expect(src).toContain("setGlobal(id, [...tokens].join(\"+\"))");
    expect(src).toContain("globalEventCombo(e).split(\"+\")");
    expect(src).toContain("setBinding(id, [eventCombo(e)])");
    expect(src).not.toContain("setGlobal(id, eventCombo(e))");
    expect(src).not.toContain("setBinding(id, [globalEventCombo(e)])");
    // Modifier-only filtering and Esc cancellation stay on both capture effects.
    expect(src.match(/if \(IS_MODIFIER\(e\.key\)\) return/g)?.length).toBe(2);
    expect(src).toContain("if (e.key === \"Escape\") return setCapturingId(null)");
    expect(src).toContain("if (e.key === \"Escape\") return setCapturingGlobalId(null)");
  });
});

/**
 * Exactly-once between the focused-app keydown and the OS `forge-command` route. Physical
 * capture made the old string comparison (`normalize(global) === match.combo`) unable to
 * ever match a captured `meta+r`, because local matching folds Ctrl and Meta into `mod`.
 */
describe("global-route suppression in the keydown dispatcher", () => {
  const boundCommand = (keys: string) => [command("suppress.test", keys, () => undefined)];
  const matchFor = (keys: string, event: KeyboardEvent) =>
    commandForKeyCandidates(boundCommand(keys), eventComboCandidates(event))!;
  const deps = (global: string | undefined, isMac = false, tauri = true) => ({
    hasTauri: () => tauri,
    globalComboFor: () => global,
    isMac,
  });

  test("a legacy saved mod bind resolves to the platform's CommandOrControl key", () => {
    const ctrlPress = keyEvent({ key: "R", code: "KeyR", ctrlKey: true, shiftKey: true });
    const metaPress = keyEvent({ key: "R", code: "KeyR", metaKey: true, shiftKey: true });
    const onCtrl = matchFor("mod+shift+r", ctrlPress);
    const onMeta = matchFor("mod+shift+r", metaPress);
    // Both presses match the same local binding, because local matching folds them.
    expect([onCtrl.combo, onMeta.combo]).toEqual(["mod+r+shift", "mod+r+shift"]);

    // Off macOS the OS registered Control+Shift+R, so only the Control press is a duplicate.
    expect(suppressLocalForGlobal(onCtrl, ctrlPress, deps("mod+shift+r", false))).toBe(true);
    expect(suppressLocalForGlobal(onMeta, metaPress, deps("mod+shift+r", false))).toBe(false);
    // On macOS it registered Command+Shift+R, so the reverse holds.
    expect(suppressLocalForGlobal(onMeta, metaPress, deps("mod+shift+r", true))).toBe(true);
    expect(suppressLocalForGlobal(onCtrl, ctrlPress, deps("mod+shift+r", true))).toBe(false);
  });

  test("newly captured physical Ctrl, Meta, and Ctrl+Meta binds suppress their own press", () => {
    const ctrlPress = keyEvent({ key: "R", code: "KeyR", ctrlKey: true });
    const metaPress = keyEvent({ key: "R", code: "KeyR", metaKey: true });
    const bothPress = keyEvent({ key: "R", code: "KeyR", ctrlKey: true, metaKey: true });
    const onCtrl = matchFor("mod+r", ctrlPress);
    const onMeta = matchFor("mod+r", metaPress);
    const onBoth = matchFor("mod+r", bothPress);

    expect(suppressLocalForGlobal(onCtrl, ctrlPress, deps(globalEventCombo(ctrlPress)))).toBe(true);
    expect(suppressLocalForGlobal(onMeta, metaPress, deps(globalEventCombo(metaPress)))).toBe(true);
    expect(suppressLocalForGlobal(onBoth, bothPress, deps(globalEventCombo(bothPress)))).toBe(true);
    // Same three binds on macOS: physical comparison does not depend on the platform.
    expect(suppressLocalForGlobal(onMeta, metaPress, deps("meta+r", true))).toBe(true);
    expect(suppressLocalForGlobal(onCtrl, ctrlPress, deps("ctrl+r", true))).toBe(true);
  });

  test("a mismatched physical modifier never swallows the local action", () => {
    const ctrlPress = keyEvent({ key: "R", code: "KeyR", ctrlKey: true });
    const metaPress = keyEvent({ key: "R", code: "KeyR", metaKey: true });
    const bothPress = keyEvent({ key: "R", code: "KeyR", ctrlKey: true, metaKey: true });
    const onCtrl = matchFor("mod+r", ctrlPress);
    const onMeta = matchFor("mod+r", metaPress);
    const onBoth = matchFor("mod+r", bothPress);

    expect(suppressLocalForGlobal(onCtrl, ctrlPress, deps("meta+r"))).toBe(false);
    expect(suppressLocalForGlobal(onMeta, metaPress, deps("ctrl+r"))).toBe(false);
    expect(suppressLocalForGlobal(onBoth, bothPress, deps("ctrl+r"))).toBe(false);
    expect(suppressLocalForGlobal(onBoth, bothPress, deps("meta+r"))).toBe(false);
    expect(suppressLocalForGlobal(onCtrl, ctrlPress, deps("ctrl+meta+r"))).toBe(false);
    expect(suppressLocalForGlobal(onMeta, metaPress, deps("ctrl+meta+r"))).toBe(false);
  });

  test("Shift, Alt, and the key itself still have to agree", () => {
    const press = keyEvent({ key: "R", code: "KeyR", metaKey: true, shiftKey: true });
    const match = matchFor("mod+shift+r", press);
    expect(suppressLocalForGlobal(match, press, deps("meta+shift+r"))).toBe(true);
    expect(suppressLocalForGlobal(match, press, deps("meta+r"))).toBe(false);
    expect(suppressLocalForGlobal(match, press, deps("meta+alt+shift+r"))).toBe(false);
    expect(suppressLocalForGlobal(match, press, deps("meta+shift+t"))).toBe(false);
    // A modifier-only or empty stored value can never own a press.
    expect(suppressLocalForGlobal(match, press, deps("meta+shift"))).toBe(false);
    expect(suppressLocalForGlobal(match, press, deps(""))).toBe(false);
  });

  test("the numpad exception and the shifted-punctuation fallback are unchanged", () => {
    const numpadPress = keyEvent({ key: "1", code: "Numpad1", metaKey: true });
    const owned = matchFor("mod+numpad1", numpadPress);
    expect([owned.combo, owned.candidateIndex]).toEqual(["mod+numpad1", 0]);
    expect(suppressLocalForGlobal(owned, numpadPress, deps("meta+numpad1"))).toBe(true);

    // A top-row registration does not own the numpad key: the legacy fallback stays local.
    const fallback = matchFor("mod+1", numpadPress);
    expect([fallback.combo, fallback.candidateIndex]).toEqual(["1+mod", 1]);
    expect(suppressLocalForGlobal(fallback, numpadPress, deps("meta+1"))).toBe(false);

    // Shifted punctuation still matches on the shift-dropped candidate, as before.
    const punctuation = keyEvent({ key: "<", code: "Comma", shiftKey: true });
    const onPunctuation = matchFor("<", punctuation);
    expect(onPunctuation.combo).toBe("<");
    expect(suppressLocalForGlobal(onPunctuation, punctuation, deps("<"))).toBe(true);
  });

  test("no OS route means no suppression: browser boots and unbound commands stay local", () => {
    const press = keyEvent({ key: "R", code: "KeyR", metaKey: true });
    const match = matchFor("mod+r", press);
    expect(suppressLocalForGlobal(match, press, deps("meta+r", false, false))).toBe(false);
    expect(suppressLocalForGlobal(match, press, deps(undefined))).toBe(false);
  });

  test("the comparison understands every accelerator alias it converts", () => {
    const press = { ctrlKey: false, metaKey: true };
    for (const alias of ["meta+r", "super+r", "cmd+r", "command+r"]) {
      expect(globalBindOwnsEvent(alias, "mod+r", press, false)).toBe(true);
      expect(toAccelerator(alias)).toBe("Super+R");
    }
    for (const alias of ["ctrl+r", "control+r"]) {
      expect(globalBindOwnsEvent(alias, "mod+r", { ctrlKey: true, metaKey: false }, false)).toBe(true);
      expect(toAccelerator(alias)).toBe("Control+R");
    }
    expect(globalBindOwnsEvent("option+meta+r", "alt+mod+r", press, false)).toBe(true);
    expect(toAccelerator("control+option+command+shift+r")).toBe("Control+Alt+Super+Shift+R");
    expect(toAccelerator("mod+shift+r")).toBe("CommandOrControl+Shift+R");
    // Token order is irrelevant on both sides — no normalization pass is required first.
    expect(globalBindOwnsEvent("r+shift+meta", "mod+shift+r", { ctrlKey: false, metaKey: true }, false)).toBe(true);
  });

  /**
   * `onKey` lives inside the CommandRegistryProvider component, so asserting the wiring by
   * mounting it would need a new SolidJS/DOM harness. The decision itself was extracted into
   * `suppressLocalForGlobal`, which the tests above exercise directly; these assertions pin
   * that the dispatcher calls it and that the OS delivery route is still live.
   */
  test("the dispatcher uses the extracted decision and the global route still dispatches", () => {
    const dispatcher = readFileSync(join(import.meta.dir, "../src/lib/commands.tsx"), "utf8");
    expect(dispatcher).toContain("if (suppressLocalForGlobal(match, e)) {");
    expect(dispatcher).not.toContain("normalize(global) === match.combo");

    const globalRoute = readFileSync(join(import.meta.dir, "../src/lib/useGlobalShortcuts.ts"), "utf8");
    expect(globalRoute).toContain("listen<{ id: string; atMs: number }>(\"forge-command\"");
    expect(globalRoute).toContain("dispatchCommand(command, invocation)");
    expect(globalRoute).toContain("focusedGlobalGuardReason(command)");
  });
});

describe("modifier labels for display", () => {
  test("literal Meta and Super are labelled off macOS without changing existing labels", () => {
    expect(fmtKeysFor("meta+r", false)).toBe("Meta+R");
    expect(fmtKeysFor("super+r", false)).toBe("Meta+R");
    expect(fmtKeysFor("ctrl+meta+shift+r", false)).toBe("Ctrl+Meta+Shift+R");
    // Function keys render uppercase (F1, F13) to match keyboard legends.
    expect(fmtKeysFor("meta+shift+f13", false)).toBe("Meta+Shift+F13");
    expect(fmtKeysFor("f1", false)).toBe("F1");
    expect(fmtKeysFor("f1", true)).toBe("F1");
    expect(fmtKeysFor("meta+numpad1", false)).toBe("Meta+Numpad 1");
    // Unchanged pre-existing behavior.
    expect(fmtKeysFor("mod+shift+a", false)).toBe("Ctrl+Shift+A");
    expect(fmtKeysFor("ctrl+alt+space", false)).toBe("Ctrl+Alt+Space");
    expect(fmtKeysFor("mod+numpad1", false)).toBe("Ctrl+Numpad 1");
  });

  test("macOS shows the Command glyph for Meta/Super and keeps its symbol form", () => {
    expect(fmtKeysFor("meta+r", true)).toBe("⌘R");
    expect(fmtKeysFor("super+r", true)).toBe("⌘R");
    expect(fmtKeysFor("ctrl+meta+shift+r", true)).toBe("⌃⌘⇧R");
    // Unchanged pre-existing behavior.
    expect(fmtKeysFor("mod+shift+a", true)).toBe("⌘⇧A");
    expect(fmtKeysFor("ctrl+alt+space", true)).toBe("⌃⌥Space");
  });

  test("the single-argument display helper stays platform-bound and map-safe", () => {
    expect(fmtKeys("ctrl+meta+r")).toBe(fmtKeysFor("ctrl+meta+r", IS_MAC));
    expect(fmtKeys.length).toBe(1);
    expect(["mod+shift+r", "meta+shift+r"].map(fmtKeys)).toEqual([
      fmtKeysFor("mod+shift+r", IS_MAC),
      fmtKeysFor("meta+shift+r", IS_MAC),
    ]);
  });
});
