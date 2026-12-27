import { expect, test } from "bun:test";
import { noObsPort, obsServer } from "../src/lib/obsAddress";

test("the address for OBS uses the port that is really open", () => {
  expect(obsServer({ rtmp_port: 1937 })).toBe("rtmp://localhost:1937/live");
  expect(obsServer({ rtmp_port: 1935, rtmp_bind_failed: false })).toBe("rtmp://localhost:1935/live");
  // An older backend does not name a port, and then it uses the usual one.
  expect(obsServer({})).toBe("rtmp://localhost:1935/live");
});

test("without an open port there is no address, whatever port was used before", () => {
  expect(obsServer({ rtmp_port: 1937, rtmp_bind_failed: true })).toBeUndefined();
  expect(noObsPort).not.toContain("rtmp://");
});
