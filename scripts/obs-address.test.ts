import { expect, test } from "bun:test";
import { gettingReady, noObsPort, obsServer, obsWaiting } from "../src/lib/obsAddress";

test("the address for OBS uses the port that is really open", () => {
  expect(obsServer({ rtmp_port: 1937 })).toBe("rtmp://localhost:1937/live");
  expect(obsServer({ rtmp_port: 1935, rtmp_bind_failed: false })).toBe("rtmp://localhost:1935/live");
});

test("before a port is reported there is no address, and no guess either", () => {
  for (const stats of [{}, { rtmp_port: 0 }, { rtmp_bind_failed: false }]) {
    expect(obsServer(stats)).toBeUndefined();
    expect(obsWaiting(stats)).toBe(gettingReady);
  }
});

test("without an open port there is no address, whatever port was used before", () => {
  expect(obsServer({ rtmp_port: 1937, rtmp_bind_failed: true })).toBeUndefined();
  expect(obsWaiting({ rtmp_port: 1937, rtmp_bind_failed: true })).toBe(noObsPort);
});
