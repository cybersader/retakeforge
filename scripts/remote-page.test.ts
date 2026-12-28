import { describe, expect, test } from "bun:test";
import { canonicalSaveOperationId } from "../src/lib/sha256";

// The page that the station serves to a phone, src-tauri/src/delay/remote_ui.html. Its own script runs here
// against a small stand-in for the browser, with a clock that the test moves.
const html = await Bun.file(new URL("../src-tauri/src/delay/remote_ui.html", import.meta.url)).text();
const script = html.match(/<script[^>]*>([\s\S]*?)<\/script>/)![1];

type Body = { op: string; operation_id: string; nonce: string; run?: string; start_ms: number; end_ms: number; paused?: boolean; revision?: string };
/** `silent` never answers, like a phone that has just lost its Wi-Fi. A number is an HTTP status. */
type Reply = { save_status?: unknown; accepted?: boolean } | "offline" | "silent" | number;
type Answer = Reply | Promise<Reply>;
const state = { station_label: "Display 1", mode: "live_delay", configured_delay_ms: 12000, lookback_offset_ms: null, paused: false,
  speed: 1, can_control: true, can_save: true, signal_lost: false,
  save_window: { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16), run: "2:5:1",
    source_mode: "live_delay", start_ms: 16000, end_ms: 22000, available_ms: 6000, revision: "7" } };

/** One phone. `open` loads or reloads the page and keeps what the phone's session storage holds. */
function phone(answer: (body: Body, ms: number) => Answer, hash = "") {
  const stored = new Map<string, string>(), posts: Body[] = [];
  let now = 1_000_000, id = 0, online: boolean | "silent" = true, saves: unknown[] = [], current: unknown = state, sessions = 0, session = 200, slow = 0, hidden = false;
  const began = now;
  let timers = new Map<number, { at: number; run: () => void }>();
  let elements = new Map<string, any>(), events = new Map<string, (e: unknown) => void>(), source: any;
  let writes = 0, listeners = new Map<string, () => void>();
  function element(name: string) {
    let text = "", hide = false;
    return {
      name, className: "", disabled: false, value: "", get hide() { return hide; }, classList: { toggle(_: string, on: boolean) { hide = on; } }, setAttribute() {}, getAttribute: () => null,
      get textContent() { return text; },
      set textContent(next: string) { if (name === "receipt") writes++; text = next; },
      appendChild(child: { textContent: string }) { if (name === "receipt") writes++; text += child.textContent; },
    };
  }
  const settle = async () => { for (let i = 0; i < 60; i++) await Promise.resolve(); };
  async function open() {
    timers = new Map(); elements = new Map(); events = new Map(); listeners = new Map();
    const listen = (name: string, run: () => void) => { listeners.set(name, run); };
    const document = {
      get hidden() { return hidden; }, addEventListener: listen,
      getElementById(name: string) { if (!elements.has(name)) elements.set(name, element(name)); return elements.get(name); },
      querySelectorAll: () => [], createElement: element,
    };
    const never = (signal?: AbortSignal) => new Promise<never>((_, reject) => signal?.addEventListener("abort", () => reject(new Error("aborted"))));
    const fetch = async (path: string, init?: { body?: string; signal?: AbortSignal }) => {
      if (path.endsWith("/session")) sessions++;
      if (online === "silent") return never(init?.signal);
      if (!online) throw new Error("offline");
      if (path.endsWith("/session")) {
        if (slow) await new Promise<void>(resolve => { setTimeout(() => resolve(), slow); });
        return { ok: session === 200, status: session, json: async () => session === 200 ? { csrf_token: "c", state: current, saves } : { error: "no" } };
      }
      if (path.endsWith("/pair")) return { ok: false, status: 401, json: async () => ({ error: "pairing expired" }) };
      const body = JSON.parse(init!.body!) as Body;
      posts.push(body);
      const reply = await Promise.race([answer(body, now - began), never(init?.signal)]);
      if (reply === "offline") throw new Error("offline");
      if (reply === "silent") return never(init?.signal);
      if (typeof reply === "number") return { ok: false, status: reply, json: async () => ({ error: "no" }) };
      return { ok: true, status: 200, json: async () => reply };
    };
    class EventSource {
      constructor() { source = this; events = new Map(); }
      addEventListener(name: string, run: (e: unknown) => void) { events.set(name, run); }
      close() {}
    }
    const storage = { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => stored.set(k, v),
      removeItem: (k: string) => stored.delete(k) };
    const setTimeout = (run: (...args: unknown[]) => void, ms = 0, ...args: unknown[]) => { timers.set(++id, { at: now + ms, run: () => run(...args) }); return id; };
    new Function("document", "window", "sessionStorage", "fetch", "EventSource", "location", "history", "setTimeout", "clearTimeout", "Date", "addEventListener", script)(
      document, { crypto }, storage, fetch, EventSource, { hash }, { replaceState() {} }, setTimeout,
      (timer: number) => timers.delete(timer), { now: () => now }, listen);
    await settle();
  }
  return {
    text: (name: string) => elements.get(name)?.textContent as string,
    hidden: (name: string) => elements.get(name)?.hide as boolean,
    sessions: () => sessions,
    /** What the station answers when the phone asks for its session from now on. */
    station(next: unknown, status = 200, afterMs = 0) { current = next; session = status; slow = afterMs; },
    /** The network takes everything and answers nothing. */
    silence() { online = "silent"; },
    async show(on: boolean) { hidden = !on; listeners.get("visibilitychange")?.(); await settle(); },
    open, posts, stored,
    writes: () => writes,
    receipt: () => elements.get("receipt")?.textContent as string,
    saveOff: () => elements.get("btnSave").disabled as boolean,
    async press(button = "btnSave") { void elements.get(button).onclick(); await settle(); },
    async send(name: string, data: unknown) { events.get(name)!({ data: JSON.stringify(data) }); await settle(); },
    async network(next: boolean) { online = next; if (!next) source.onerror(); await settle(); },
    remember(next: unknown[]) { saves = next; },
    /** The phone was locked. No timer ran. */
    sleep(ms: number) { now += ms; },
    /** Let time pass, with every timer at its own moment. */
    async wait(ms: number) {
      const until = now + ms;
      for (;;) {
        const next = [...timers].filter(([, t]) => t.at <= until).sort((a, b) => a[1].at - b[1].at)[0];
        if (!next) break;
        now = Math.max(now, next[1].at); timers.delete(next[0]); next[1].run(); await settle();
      }
      now = until; await settle();
    },
  };
}
const saving = ({ operation_id }: Body): Answer => ({ accepted: true, save_status: { kind: "saving", operation_id } });
const unsure = "The station did not confirm this clip. Look for it in the saved clips.";

describe("the phone page", () => {
  // The page has the limit of `ONE_PRESS_MS` as a number, because it cannot import anything.
  test("a double tap makes one clip, a later tap or one after another button makes the next", async () => {
    const p = phone(({ operation_id }) => ({ accepted: true, save_status: { kind: "saved", operation_id, duration_ms: 6000, reused: false } }));
    const clips = () => p.posts.filter(b => b.op === "save_6s").length;
    await p.open();
    await p.press(); await p.wait(120); await p.press(); await p.wait(400); await p.press();
    expect(clips()).toBe(1); expect(p.receipt()).toBe("Saved clip");
    await p.wait(200); await p.press(); // The ignored taps do not count.
    expect(clips()).toBe(2);
    await p.wait(100); await p.press("btnRew"); await p.press();
    expect(clips()).toBe(3);
  });
  test("after a refusal the next tap works at once", async () => {
    const p = phone(({ operation_id }) => ({ accepted: true, save_status: p.posts.length > 1 ? { kind: "saved", operation_id }
      : { kind: "rejected", operation_id, reason: "invalid_range" } }));
    await p.open(); await p.press();
    expect(p.receipt()).toBe("Nothing was saved. Press Save again.");
    await p.press();
    expect(p.receipt()).toBe("Saved clip");
  });
  test("the page stays within its limit, also with Windows line endings", () => {
    expect(html.replace(/\r?\n/g, "\r\n").length).toBeLessThanOrEqual(18_432 - 100);
  });
  test("a reload during an open Save keeps asking about that clip and shows when it is saved", async () => {
    const p = phone(saving);
    await p.open(); await p.press();
    expect(p.receipt()).toBe("Saving on station");
    // After a reload the station first repeats what it knows, which is only that the Save is running.
    p.remember([{ kind: "saving", operation_id: p.posts[0].operation_id }]);
    await p.wait(10_000); await p.open(); await p.wait(9000);
    expect(p.receipt()).toMatch(/^(Saving on station|Checking if the clip was saved)$/);
    expect(p.saveOff()).toBe(true);
    await p.send("save_status", { kind: "saved", operation_id: p.posts[0].operation_id, duration_ms: 6000, reused: false });
    expect(p.receipt()).toBe("Saved clip");
    expect(p.stored.size).toBe(0);
    expect(new Set(p.posts.map(b => JSON.stringify(b))).size).toBe(1);
  });
  test("a Save that is never confirmed ends about 90 seconds after the press, also with reloads", async () => {
    const p = phone(saving);
    await p.open(); await p.press();
    p.remember([{ kind: "saving", operation_id: p.posts[0].operation_id }]);
    for (let i = 0; i < 4; i++) { await p.wait(20_000); await p.open(); }
    expect(p.saveOff()).toBe(true);
    await p.wait(19_000);
    expect(p.receipt()).toBe(unsure); expect(p.saveOff()).toBe(false);
    const asked = p.posts.length;
    await p.wait(30_000); expect(p.posts).toHaveLength(asked);
    await p.press();
    expect(p.posts.at(-1)!.operation_id).not.toBe(p.posts[0].operation_id);
  });
  test("a page that wakes up long after the limit asks once more before it gives up", async () => {
    let done = false;
    const p = phone(body => done ? { accepted: true, save_status: { kind: "saved", operation_id: body.operation_id } } : saving(body));
    await p.open(); await p.press();
    done = true; p.sleep(600_000); await p.wait(0);
    expect(p.receipt()).toBe("Saved clip");
    done = false; await p.wait(5000); await p.press();
    p.sleep(600_000); await p.wait(0);
    expect(p.receipt()).toBe("Saving on station");
    await p.wait(4000);
    expect(p.receipt()).toBe(unsure);
  });
  test("offline after the station got the Save: it never says 'Queued', and the time limit stays", async () => {
    const p = phone(saving);
    await p.open(); await p.press(); await p.wait(2000); await p.network(false); await p.wait(6000);
    expect(p.receipt()).toBe("Checking if the clip was saved");
    await p.wait(60_000); await p.network(true); await p.wait(10_000);
    expect(p.receipt()).toMatch(/^(Saving on station|Checking if the clip was saved)$/);
    await p.wait(22_000);
    expect(p.receipt()).toBe(unsure);
  });
  test("a Save that never left the phone waits, and says that the video is gone when it is", async () => {
    const p = phone(saving);
    await p.open(); await p.network(false); await p.press();
    expect(p.receipt()).toBe("Queued on phone");
    await p.wait(95_000);
    expect(p.receipt()).toBe("Nothing was saved. That video is gone.");
    expect(p.posts).toHaveLength(0); expect(p.saveOff()).toBe(false);
  });
  test("the last answer may take longer than one pause, and a lost one still ends the Save", async () => {
    for (const lost of [false, true]) {
      let late: ((reply: Reply) => void) | undefined;
      const p = phone(body => p.posts.length > 1 ? new Promise<Reply>(resolve => { late = resolve; }) : saving(body));
      await p.open(); await p.press(); p.sleep(600_000); await p.wait(4500);
      expect(p.receipt()).toBe("Checking if the clip was saved"); expect(p.posts).toHaveLength(2);
      if (lost) await p.wait(13_000);
      else { late!({ accepted: true, save_status: { kind: "saved", operation_id: p.posts[0].operation_id } }); await p.wait(1000); }
      expect(p.receipt()).toBe(lost ? unsure : "Saved clip"); expect(p.saveOff()).toBe(false);
    }
  });
  test("a Save that was too old before the phone could send it is never sent", async () => {
    const p = phone(saving);
    await p.open(); await p.network(false); await p.press(); p.sleep(100_000); await p.network(true); await p.wait(2000);
    expect(p.receipt()).toBe("Nothing was saved. That video is gone.");
    await p.send("state", state);
    expect(p.posts).toHaveLength(0); expect(p.saveOff()).toBe(false);
  });
  test("the spoken line changes only when its text changes", async () => {
    const p = phone(saving);
    await p.open(); await p.press();
    const before = p.writes();
    for (let i = 0; i < 8; i++) await p.send("state", state);
    await p.wait(9000);
    expect(p.writes()).toBe(before);
  });

  test("a Save names the run of the stream it was pressed on, and says so when that run is over", async () => {
    let refuse = false;
    const p = phone(({ operation_id }) => ({ accepted: !refuse, save_status: refuse ? { kind: "rejected", operation_id, reason: "stale_session" }
      : { kind: "saved", operation_id, duration_ms: 6000, reused: false } }));
    await p.open(); await p.press();
    const { available_ms: _, source_mode: __, revision: ___, ...fields } = state.save_window;
    expect(p.posts[0]).toMatchObject(fields);
    expect(p.posts[0].operation_id).toBe(canonicalSaveOperationId({ ...fields, nonce: p.posts[0].nonce }));
    // Offline at the press. The camera starts again before the phone is back, with the same times.
    await p.wait(5000); await p.send("state", state); await p.network(false); await p.press();
    expect(p.receipt()).toBe("Queued on phone");
    refuse = true; p.station({ ...state, save_window: { ...state.save_window, run: "3:6:1" } });
    await p.network(true); await p.wait(3000);
    expect(p.posts).toHaveLength(2); expect(p.posts[1].run).toBe("2:5:1");
    expect(p.receipt()).toBe("Nothing was saved. The TV picture changed before the clip was ready.");
    expect(p.stored.size).toBe(0); expect(p.saveOff()).toBe(false);
  });
  const kept = ({ operation_id }: Body): Answer => ({ accepted: true, save_status: { kind: "saved", operation_id, duration_ms: 6000, reused: false } });
  const windowOf = (start_ms: number, change = {}) => ({ ...state, save_window: { ...state.save_window, start_ms, end_ms: start_ms + 6000, revision: "8", ...change } });
  test("a Save right after the phone was locked asks the TV first, also if someone changed the delay or looked back", async () => {
    // Live went on, 45 seconds became 12, and Look-Back. What the TV shows counts, and nothing that the phone works out.
    for (const now of [windowOf(26_000), windowOf(59_000), { ...windowOf(12_000, { source_mode: "look_back" }), mode: "look_back" }]) {
      const p = phone(kept);
      await p.open(); p.sleep(10_300); p.station(now, 200, 200); await p.press();
      expect(p.receipt()).toBe("Queued on phone"); expect(p.saveOff()).toBe(true); expect(p.posts).toHaveLength(0);
      await p.wait(300);
      const { start_ms, end_ms } = now.save_window;
      expect(p.posts).toMatchObject([{ start_ms, end_ms }]); expect(p.posts[0].revision).toBeUndefined();
      expect(p.receipt()).toBe("Saved clip");
    }
    // The answer took a while. The oldest video is where the window starts, so nothing may go further back.
    for (const start_ms of [0, 27_000]) {
      const p = phone(kept);
      await p.open(); p.sleep(10_300); p.station(windowOf(start_ms), 200, 1200); await p.press(); await p.wait(1300);
      expect(p.posts).toMatchObject([{ start_ms, end_ms: start_ms + 6000 }]);
    }
    // Saved clips are open on the TV by now.
    const q = phone(kept);
    await q.open(); q.sleep(10_300); q.station({ ...state, mode: "idle", can_save: false, save_window: null }); await q.press();
    expect(q.receipt()).toBe("Nothing was saved. The TV cannot save right now."); expect(q.posts).toHaveLength(0);
  });
  test("a Save far from the TV carries what it takes for granted, or is refused at once", async () => {
    for (const quiet of [true, false]) {
      const p = phone(kept);
      await p.open(); p.sleep(10_300); if (quiet) p.silence(); else await p.network(false);
      await p.press(); expect(p.receipt()).toBe("Queued on phone");
      await p.wait(1600); await p.network(true);
      for (let i = 0; i < 20 && p.receipt() !== "Saved clip"; i++) await p.wait(500);
      expect(p.posts[0]).toMatchObject({ start_ms: 26_000, end_ms: 32_000, revision: "7" });
      expect(p.receipt()).toBe("Saved clip");
    }
    // Look-Back can be anywhere by now.
    const p = phone(kept);
    await p.open(); await p.send("state", { ...state, mode: "look_back", save_window: { ...state.save_window, source_mode: "look_back" } });
    await p.network(false); p.sleep(10_300); await p.press();
    expect(p.receipt()).toBe("Nothing was saved. This phone cannot tell what the TV shows.");
    await p.network(true); await p.wait(3000); expect(p.posts).toHaveLength(0);
  });
  test("quick presses reach the TV in their order, and Pause always means Pause", async () => {
    const open: ((reply: Reply) => void)[] = [];
    const p = phone(() => new Promise<Reply>(resolve => { open.push(resolve); }));
    await p.open(); await p.press("btnRew"); await p.press("btnPlay"); await p.press("btnPlay"); await p.press("btnLive");
    expect(p.posts.map(b => b.op)).toEqual(["rewind_10s"]);
    for (let i = 0; i < 4; i++) { open[i]({ accepted: true }); await p.wait(1); }
    expect(p.posts.map(b => b.op)).toEqual(["rewind_10s", "set_paused", "set_paused", "return_live"]);
    expect(p.posts.map(b => b.paused)).toEqual([undefined, true, true, undefined]);
    expect(p.receipt()).toBe("");
    await p.wait(1100);
    // Another phone pauses just before this finger lands on Pause. A moment later the button is Play.
    await p.send("state", { ...state, paused: true }); await p.wait(200); await p.press("btnPlay");
    expect(p.posts.at(-1)!.paused).toBe(true); open.at(-1)!({ accepted: true });
    await p.wait(400); await p.press("btnPlay");
    expect(p.posts.at(-1)!.paused).toBe(false);
  });
  test("a press without an answer says that it waits, and then that no answer came", async () => {
    let reply: Reply = "silent";
    const p = phone(() => reply);
    await p.open(); await p.press("btnRew"); await p.press("btnLive"); await p.wait(800);
    expect(p.receipt()).toBe("Waiting for the TV");
    await p.wait(4500);
    expect(p.receipt()).toBe("No answer. Look at the TV before you press again.");
    expect(p.posts).toHaveLength(1); // The presses behind it do not arrive late.
    // The buttons work again before the message has gone, and a Save neither hides it nor is hidden by it.
    reply = { accepted: false }; await p.network(true); await p.wait(2000); await p.press("btnRew");
    reply = saving({} as Body) as Reply; await p.press();
    expect(p.receipt()).toBe("Saving on station\nThe TV did not take that press. Try again.");
    await p.send("save_status", { kind: "saved", operation_id: p.posts.at(-1)!.operation_id });
    expect(p.receipt()).toBe("Saved clip\nThe TV did not take that press. Try again.");
    for (reply of [{ accepted: false }, 429] as Reply[]) {
      await p.wait(8000); await p.press("btnRew");
      expect(p.receipt()).toBe("The TV did not take that press. Try again.");
    }
  });
  test("a connection that goes quiet is noticed, also right after the phone was locked", async () => {
    const p = phone(saving);
    await p.open(); expect(p.sessions()).toBe(1);
    for (let i = 0; i < 5; i++) { await p.wait(4000); await p.send("state", state); }
    expect(p.sessions()).toBe(1);
    p.silence(); await p.wait(16_000);
    expect(p.text("connText")).toBe("Connection lost");
    await p.network(true); await p.wait(3000);
    expect(p.text("connText")).toBe("Connected");
    const asked = p.sessions();
    // Locked for five minutes. A page that nobody sees leaves the station alone.
    await p.show(false); await p.wait(300_000); expect(p.sessions()).toBe(asked);
    await p.show(true); await p.wait(0);
    expect(p.sessions()).toBe(asked + 1); expect(p.text("connText")).toBe("Connected");
  });
  test("an old link leads to the code, or straight in if this phone is still paired", async () => {
    const p = phone(saving, "#t=old");
    p.station(state, 401); await p.open();
    expect(p.hidden("pairView")).toBe(false); expect(p.hidden("ctrlView")).toBe(true);
    expect(p.text("pairErr")).toBe("This code is wrong or too old. Use the one on the screen now.");
    p.station(state); await p.open();
    expect(p.hidden("ctrlView")).toBe(false);
  });
  test("a phone that was removed says what became of its open Save", async () => {
    for (const sent of [true, false]) {
      const p = phone(saving);
      await p.open(); if (!sent) await p.network(false);
      await p.press(); p.station(state, 401);
      if (sent) await p.send("revoked", {}); else { await p.network(true); await p.wait(2000); }
      expect(p.hidden("revokedView")).toBe(false);
      expect(p.text("lastSave")).toBe(sent ? unsure : "Nothing was saved, because this phone was disconnected.");
      expect(p.stored.size).toBe(0);
    }
  });
  test("two Saves soon after each other are both saved without a long wait", async () => {
    const p = phone(({ operation_id }) => p.posts.length === 2 ? 429 : { accepted: true, save_status: { kind: "saved", operation_id, duration_ms: 6000, reused: false } });
    await p.open(); await p.press(); await p.wait(800); await p.press();
    expect(p.receipt()).toBe("Queued on phone");
    await p.wait(1600);
    expect(p.receipt()).toBe("Saved clip"); expect(p.posts).toHaveLength(3);
    expect(p.posts[2]).toEqual(p.posts[1]);
  });
  test("it does not claim that Live Delay runs while it does not", async () => {
    const p = phone(saving);
    await p.open();
    for (const [change, time, context] of [
      [{}, "12s", "Behind the camera"],
      [{ mode: "stopped" }, "Off", "Live Delay is not on the TV now."],
      [{ mode: "idle" }, "Off", "Live Delay is not on the TV now."],
      [{ signal_lost: true }, "12s", "Waiting for video that the TV can play."],
      [{ mode: "warming" }, "12s", "Buffering delayed video"],
      [{ mode: "look_back", lookback_offset_ms: 31_240 }, "31 s back", "Behind Live Delay"],
    ] as const) {
      await p.send("state", { ...state, ...change });
      expect(p.text("timeLabel")).toBe(time); expect(p.text("ctxLabel")).toBe(context);
    }
    await p.network(false); await p.wait(2000);
    expect(p.text("ctxLabel")).toBe("Replay does not answer. If it was restarted, scan the code on its screen again.");
  });
  test("Pause right after another press on this phone means what the button says", async () => {
    const p = phone(() => ({ accepted: true }));
    await p.open(); await p.send("state", { ...state, paused: true }); await p.wait(5000);
    // -10s plays again, so the button turns into Pause because of this phone.
    await p.press("btnRew"); await p.send("state", { ...state, paused: false }); await p.wait(200); await p.press("btnPlay");
    expect(p.posts.at(-1)!.paused).toBe(true);
    await p.send("state", { ...state, paused: true }); await p.wait(200); await p.press("btnPlay");
    expect(p.posts.at(-1)!.paused).toBe(false);
  });
  test("a Save that the station had no time for was never sent, and is asked again", async () => {
    let reply: (body: Body) => Answer = () => 429;
    const p = phone(body => reply(body));
    await p.open(); await p.press(); expect(p.receipt()).toBe("Queued on phone");
    await p.network(false); await p.wait(95_000);
    expect(p.receipt()).toBe("Nothing was saved. That video is gone.");
    // The station had this one, and then the phone was locked past the limit. One 429 does not end it.
    await p.network(true); await p.wait(12_000); reply = saving; await p.press();
    let turn = 0; reply = body => turn++ > 1 ? kept(body) : 429;
    p.sleep(600_000); await p.wait(0); expect(turn).toBeGreaterThan(0); expect(p.receipt()).not.toContain("Look for it");
    await p.wait(1600); expect(p.receipt()).toBe("Saved clip");
  });
  test("a Save that the station refused unseen says that nothing was saved, and one it may have does not", async () => {
    for (const before of [false, true]) {
      let reply: Answer = "offline";
      const p = phone(() => reply);
      await p.open(); if (before) { await p.press(); reply = 401; await p.wait(6000); } else { reply = 401; await p.press(); }
      expect(p.hidden("revokedView")).toBe(false);
      expect(p.text("lastSave")).toBe(before ? unsure : "Nothing was saved, because this phone was disconnected.");
    }
    const p = phone(() => 400);
    await p.open(); await p.press();
    expect(p.receipt()).toBe("Nothing was saved. Press Save again."); expect(p.saveOff()).toBe(false);
    await p.wait(9000); expect(p.posts).toHaveLength(1);
  });
  test("one question about a Save at a time, also when the station answers just after the limit", async () => {
    const open: ((reply: Reply) => void)[] = [];
    const p = phone(() => new Promise<Reply>(resolve => { open.push(resolve); }));
    await p.open(); p.sleep(5000); p.station(windowOf(21_000), 200, 1600); await p.press();
    await p.wait(1500); expect(p.posts).toHaveLength(1);
    await p.wait(400); await p.send("state", state); expect(p.posts).toHaveLength(1);
    // The station did not look at it, and then the phone is away for too long.
    open[0](429); await p.wait(1); await p.network(false); await p.wait(95_000);
    expect(p.receipt()).toBe("Nothing was saved. That video is gone.");
  });
  test("an error of the station is no session, and the phone keeps trying", async () => {
    for (const status of [500, 503]) {
      const p = phone(saving);
      await p.open(); p.station(state, status); await p.network(false); await p.network(true); await p.wait(6000);
      expect(p.hidden("ctrlView")).toBe(false); expect(p.text("connText")).toBe("Connection lost");
      p.station(state); await p.wait(2500);
      expect(p.text("connText")).toBe("Connected");
    }
  });
});
