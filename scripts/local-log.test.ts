import { expect, test } from "bun:test";
import { cameraMessage, invoke, watchPage } from "../src/logger";

test("page faults keep their code and line but cannot send private text or call arguments", async () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  const secret = "Test Person /home/example/movie.mp4 cookie=12345 10.20.30.40";
  const calls: { message: string; line?: number }[] = [];
  const events = new EventTarget();
  const host = Object.assign(events, { __TAURI_INTERNALS__: {
    async invoke(command: string, args: { message: string }) {
      if (command !== "log_frontend") throw new Error(secret);
      calls.push(args);
      throw new Error("Logging unavailable");
    },
  } });
  try {
    Object.defineProperty(globalThis, "window", { value: host, configurable: true });
    watchPage();
    watchPage();
    for (let i = 0; i < 2; i++) {
      events.dispatchEvent(Object.assign(new Event("error"), { message: secret, lineno: 47 }));
      events.dispatchEvent(Object.assign(new Event("unhandledrejection"), { reason: secret }));
      await expect(invoke("capture_step", { name: secret })).rejects.toThrow(secret);
    }
    let displayed = "";
    cameraMessage(text => { displayed = text; }, {})(`The camera did not open. ${secret}`);
    expect(displayed).toContain(secret);
    expect(calls.map(call => call.message)).toEqual(["page_error", "unhandled_rejection", "capture_step", "camera_open_failed"]);
    expect(calls[0].line).toBe(47);
    expect(JSON.stringify(calls)).not.toContain(secret);
  } finally {
    if (previous) Object.defineProperty(globalThis, "window", previous);
    else Reflect.deleteProperty(globalThis, "window");
  }
});
