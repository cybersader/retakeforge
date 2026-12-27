// The network between the real phone page and the simulated station in `?fixture=remote`. It serves
// src-tauri/src/delay/remote_ui.html like remote_http.rs, with the same security headers and paths.
import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";

const html = readFileSync(new URL("../../src-tauri/src/delay/remote_ui.html", import.meta.url), "utf8");
const headers = { "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff", "X-Frame-Options": "DENY",
  "Referrer-Policy": "no-referrer", Connection: "close" };

export async function servePhones(tv) {
  const streams = new Map(); // response -> cookie
  let silent = false, deaf = false, limited = 0;
  const event = (res, name, data) => res.write(`event: ${name}\ndata: ${JSON.stringify(data)}\n\n`);
  const ask = (...args) => tv.evaluate((...a) => window.__RF_REMOTE_FIXTURE__.station.request(...a), ...args);
  await tv.exposeFunction("__rfPhoneEvent", (name, data) => {
    if (silent || deaf) return;
    for (const res of streams.keys()) { event(res, name, data); if (name === "revoked") res.end(); }
  });
  await tv.evaluate(() => { window.__RF_REMOTE_FIXTURE__.station.listen((name, data) => void window.__rfPhoneEvent(name, data)); });

  const server = createServer((req, res) => {
    void handle(req, res).catch(error => { if (!res.headersSent) res.writeHead(500, headers); res.end(JSON.stringify({ error: String(error) })); });
  });
  async function handle(req, res) {
    if (silent) return; // Everything is taken and nothing is answered.
    if (req.url === "/") {
      const nonce = randomBytes(16).toString("base64url");
      res.writeHead(200, { ...headers, "Content-Type": "text/html; charset=utf-8", "Content-Security-Policy":
        `default-src 'none'; script-src 'nonce-${nonce}'; style-src 'nonce-${nonce}'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'` });
      return void res.end(html.replaceAll("__RF_CSP_NONCE__", nonce));
    }
    const path = req.url.match(/^\/api\/remote\/v1\/(\w+)$/)?.[1], cookie = req.headers.cookie?.match(/rf_remote=(\w+)/)?.[1] ?? "";
    if (path === "events") {
      const session = await ask("session", cookie, "", null);
      if (session.status !== 200) { res.writeHead(session.status, headers); return void res.end("{}"); }
      res.writeHead(200, { ...headers, "Content-Type": "text/event-stream", Connection: "keep-alive" });
      streams.set(res, cookie); res.on("close", () => streams.delete(res));
      event(res, "state", session.data.state); event(res, "saves", session.data.saves);
      return;
    }
    if (!["pair", "session", "action"].includes(path)) { res.writeHead(404, headers); return void res.end("{}"); }
    let body = "";
    for await (const part of req) body += part;
    const answer = await ask(path, cookie, req.headers["x-rf-csrf"] ?? "", body ? JSON.parse(body) : null);
    if (silent) return;
    if (answer.status === 429) limited++;
    res.writeHead(answer.status, { ...headers, "Content-Type": "application/json",
      ...(answer.cookie ? { "Set-Cookie": `rf_remote=${answer.cookie}; HttpOnly; SameSite=Strict; Path=/` } : {}) });
    res.end(JSON.stringify(answer.data));
  }
  const beat = setInterval(async () => {
    if (silent || deaf || !streams.size) return;
    const state = await tv.evaluate(() => window.__RF_REMOTE_FIXTURE__.station.state()).catch(() => undefined);
    if (state && !silent) for (const res of streams.keys()) event(res, "state", state);
  }, 4000);
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    /** The network takes everything and answers nothing, without a word to the phone. */
    silence(on) { silent = on; },
    /** The phone hears no news, as while it is locked. Its questions are answered. */
    deaf(on) { deaf = on; },
    /** How often the rate limit refused something. */
    limited: () => limited,
    /** Someone uses the TV, unknown to the phones. */
    async press(action) {
      const code = await tv.evaluate(() => window.__RF_REMOTE_FIXTURE__.getState().remoteSim.manualCode);
      const paired = await ask("pair", "", "", { method: "code", code });
      return (await ask("action", paired.cookie, paired.data.csrf_token, action)).data.accepted;
    },
    state: () => tv.evaluate(() => window.__RF_REMOTE_FIXTURE__.station.state()),
    async close() {
      clearInterval(beat);
      server.closeAllConnections();
      await new Promise(done => server.close(done));
    },
  };
}
