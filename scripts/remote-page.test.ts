import { describe, expect, test } from "bun:test";

// The page that the station serves to a phone, src-tauri/src/delay/remote_ui.html. Its own script runs here
// against a small stand-in for the browser, with a clock that the test moves.
const html = await Bun.file(new URL("../src-tauri/src/delay/remote_ui.html", import.meta.url)).text();
const script = html.match(/<script[^>]*>([\s\S]*?)<\/script>/)![1];

type Body = { op: string; operation_id: string };
type Reply = { save_status?: unknown; accepted?: boolean } | "offline";
type Answer = Reply | Promise<Reply>;
const state = { station_label: "Display 1", mode: "live_delay", configured_delay_ms: 12000, lookback_offset_ms: null, paused: false,
  speed: 1, can_control: true, can_save: true, signal_lost: false,
  save_window: { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16),
    source_mode: "live_delay", start_ms: 16000, end_ms: 22000, available_ms: 6000 } };

/** One phone. `open` loads or reloads the page and keeps what the phone's session storage holds. */
function phone(answer: (body: Body, ms: number) => Answer) {
  const stored = new Map<string, string>(), posts: Body[] = [];
  let now = 1_000_000, id = 0, online = true, saves: unknown[] = [];
  const began = now;
  let timers = new Map<number, { at: number; run: () => void }>();
  let elements = new Map<string, any>(), events = new Map<string, (e: unknown) => void>(), source: any;
  let writes = 0;
  function element(name: string) {
    let text = "";
    return {
      name, className: "", disabled: false, value: "", classList: { toggle() {} }, setAttribute() {}, getAttribute: () => null,
      get textContent() { return text; },
      set textContent(next: string) { if (name === "receipt") writes++; text = next; },
      appendChild(child: { textContent: string }) { if (name === "receipt") writes++; text += child.textContent; },
    };
  }
  const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
  async function open() {
    timers = new Map(); elements = new Map(); events = new Map();
    const document = {
      getElementById(name: string) { if (!elements.has(name)) elements.set(name, element(name)); return elements.get(name); },
      querySelectorAll: () => [], createElement: element,
    };
    const fetch = async (path: string, init?: { body?: string }) => {
      if (!online) throw new Error("offline");
      if (path.endsWith("/session")) return { ok: true, status: 200, json: async () => ({ csrf_token: "c", state, saves }) };
      const body = JSON.parse(init!.body!) as Body;
      posts.push(body);
      const reply = await answer(body, now - began);
      if (reply === "offline") throw new Error("offline");
      return { ok: true, status: 200, json: async () => reply };
    };
    class EventSource {
      constructor() { source = this; events = new Map(); }
      addEventListener(name: string, run: (e: unknown) => void) { events.set(name, run); }
      close() {}
    }
    const storage = { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => stored.set(k, v),
      removeItem: (k: string) => stored.delete(k) };
    const setTimeout = (run: () => void, ms = 0) => { timers.set(++id, { at: now + ms, run }); return id; };
    new Function("document", "window", "sessionStorage", "fetch", "EventSource", "location", "history", "setTimeout", "clearTimeout", "Date", script)(
      document, { crypto }, storage, fetch, EventSource, { hash: "" }, { replaceState() {} }, setTimeout,
      (timer: number) => timers.delete(timer), { now: () => now });
    await settle();
  }
  return {
    open, posts, stored,
    writes: () => writes,
    receipt: () => elements.get("receipt")?.textContent as string,
    saveOff: () => elements.get("btnSave").disabled as boolean,
    async press(button = "btnSave") { elements.get(button).onclick(); await settle(); },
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
      now = until;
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
  test("the page has room to spare, also with Windows line endings", () => {
    expect(html.replace(/\r?\n/g, "\r\n").length).toBeLessThan(18_432 - 200);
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
      await p.open(); await p.press(); p.sleep(600_000); await p.wait(7000);
      expect(p.receipt()).toBe("Saving on station"); expect(p.posts).toHaveLength(2);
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
});
