import { afterEach, beforeEach, describe, expect, jest, test } from "bun:test";
import { createCameraSetup } from "../src/components/delay/CameraSetup";
import type { CapturePort } from "../src/ipc/capture";
import { createCaptureSim, type CaptureSimOptions } from "../src/ipc/captureSim";

/** Which picture Start uses when nobody has chosen one, and what the start screen says about it. */
function bench(options: CaptureSimOptions = {}) {
  const sim = createCaptureSim(options);
  const world = { hang: false, steps: [] as string[], answer: undefined as (() => void) | undefined };
  const port: CapturePort = { async step(request) {
    world.steps.push(request.op);
    if (request.op === "list" && world.hang) await new Promise<void>(done => { world.answer = done; });
    return sim.port.step(request);
  } };
  const memory = {};
  const open = () => createCameraSetup(port, memory);
  return { sim, world, open, camera: open() };
}
type Bench = ReturnType<typeof bench>;
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise<void>(done => setImmediate(done)); };
async function look(b: Bench, times = 1) { for (let i = 0; i < times; i++) { await b.camera.look(); await settle(); } }
const said = (b: Bench) => b.camera.help().join(" ");

describe("the picture that Start uses without a choice", () => {
  test("a camera only: that camera", async () => {
    const b = bench();
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Studio Camera A, without sound");
    expect(b.camera.canStart()).toBe(true);
    expect(said(b)).toBe("");
  });

  test("video from OBS only: OBS, at once, and nothing is started for it", async () => {
    const b = bench({ noDevices: true, obs: "arriving" });
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
    expect(said(b)).toBe("Video is arriving from OBS. Sound from OBS is included.");
    expect(await b.camera.start()).toBe(true);
    expect(b.world.steps).not.toContain("start");
    expect(b.camera.audioLabel()).toBe("");
  });

  test("both: OBS, and the camera is in the list", async () => {
    const b = bench({ obs: "arriving" });
    await b.camera.refresh(); await settle();
    expect(b.camera.line()).toBe("Video from OBS");
    expect(b.camera.catalog()?.devices).toHaveLength(2);
  });

  test("neither: OBS can be started as before, and the screen says what to do for both ways", async () => {
    const b = bench({ noDevices: true });
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
    expect(b.camera.canStart()).toBe(true);
    expect(said(b)).toContain("press Start Streaming in OBS");
    expect(said(b)).toContain("No camera was found. To use one, plug it in");
    expect(b.camera.searchHelps()).toBe(true);
  });

  test("the camera that OBS makes is never picked by itself, but a person can pick it", async () => {
    const b = bench({ names: ["OBS Virtual Camera"] });
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
    await b.camera.selectDevice(b.camera.catalog()!.devices[0]);
    expect(b.camera.line()).toBe("OBS Virtual Camera, without sound");
    const both = bench({ names: ["OBS Virtual Camera", "Front"] });
    await both.camera.refresh();
    expect(both.camera.line()).toBe("Front, without sound");
  });

  test("another program holds the connection of OBS", async () => {
    const b = bench({ noDevices: true, obs: "port_busy" });
    await b.camera.refresh();
    expect(said(b)).toContain("another program uses its connection (port 1935)");
  });
});

describe("something arrives while the start screen is open", () => {
  test("OBS begins to stream: OBS, and it stays even if OBS stops for a moment", async () => {
    const b = bench();
    await b.camera.refresh();
    const before = b.camera.moves();
    b.sim.setObs("arriving"); await look(b);
    expect(b.camera.line()).toBe("Video from OBS");
    expect(b.camera.moves()).toBe(before + 1);
    b.sim.setObs("none"); await look(b, 3);
    expect(b.camera.line()).toBe("Video from OBS");
    b.camera = b.open();
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
  });

  test("a camera is plugged in: that camera. It is pulled out: OBS again", async () => {
    const b = bench({ noDevices: true });
    await b.camera.refresh(); await look(b);
    const listed = b.world.steps.filter(op => op === "list").length;
    await look(b, 3);
    expect(b.world.steps.filter(op => op === "list")).toHaveLength(listed); // Looking opens no camera.
    const before = b.camera.moves();
    b.sim.setNoDevices(false); await look(b);
    expect(b.camera.line()).toBe("Studio Camera A, without sound");
    await look(b, 4); // The list is read again to be sure, but the picture for Start changed only once.
    expect(b.camera.moves()).toBe(before + 1);
    b.sim.setNoDevices(true); await look(b);
    expect(b.camera.line()).toBe("Video from OBS");
    expect(b.world.steps).not.toContain("start");
  });

  test("a choice of a person never changes, also not after Live Delay", async () => {
    const b = bench();
    await b.camera.refresh();
    await b.camera.selectDevice(b.camera.catalog()!.devices[1]);
    b.sim.setObs("arriving"); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B, without sound");
    b.camera = b.open();
    await b.camera.refresh(); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B, without sound");
    // It is gone. Nothing takes its place, and it is chosen again when it comes back.
    b.sim.setNoDevices(true); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B is not connected");
    expect(b.camera.canStart()).toBe(false);
    b.sim.setNoDevices(false); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B, without sound");
    await b.camera.setBackup(true);
    b.sim.setObs("none"); await look(b); await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
  });

  test("nothing changes once Live Delay runs", async () => {
    const b = bench();
    await b.camera.refresh();
    expect(await b.camera.start()).toBe(true);
    b.sim.setObs("arriving"); await look(b);
    expect(b.camera.line()).toBe("Studio Camera A, without sound");
    const o = bench({ noDevices: true });
    await o.camera.refresh();
    expect(await o.camera.start()).toBe(true);
    o.sim.setNoDevices(false); await look(o, 3);
    expect(o.camera.fromObs()).toBe(true);
  });
});

describe("FFmpeg", () => {
  for (const [system, how] of [["debian", "sudo apt install ffmpeg"], ["fedora", "sudo dnf install ffmpeg-free"],
    ["arch", "sudo pacman -S ffmpeg"], ["macos", "brew install ffmpeg"], ["windows", "winget install Gyan.FFmpeg"]] as const) {
    test(`is missing on ${system}: OBS works, and the way to get it is there`, async () => {
      const b = bench({ ffmpeg: "missing", system });
      await b.camera.refresh();
      expect(b.camera.line()).toBe("Video from OBS");
      expect(b.camera.canStart()).toBe(true);
      expect(said(b)).toContain("To use a camera, install the FFmpeg program");
      expect(said(b)).toContain(how);
      expect(said(b)).not.toContain("No camera was found");
      await b.camera.selectDevice(b.camera.catalog()!.devices[0]);
      expect(b.camera.canStart()).toBe(false);
      expect(said(b)).toContain(how);
    });
  }
  test("is too old", async () => {
    const b = bench({ ffmpeg: "too_old" });
    await b.camera.refresh();
    expect(said(b)).toContain("5.1 or later");
  });
});

describe("a list of cameras that never answers", () => {
  beforeEach(() => { jest.useFakeTimers(); });
  afterEach(() => { jest.clearAllTimers(); jest.useRealTimers(); });

  test("does not hold up OBS that already sends", async () => {
    const b = bench({ obs: "arriving" });
    b.world.hang = true;
    // Not awaited: a refresh that waits for the list would hang here, and the fake clock stops the test's own limit.
    void b.camera.refresh(); await settle();
    expect(b.camera.canStart()).toBe(true);
    expect(b.camera.line()).toBe("Video from OBS");
    expect(b.camera.busy()).toBe(false);
  });

  test("lets OBS start after two seconds, and a late answer still counts", async () => {
    const b = bench();
    b.world.hang = true;
    void b.camera.refresh(); await settle();
    expect(b.camera.line()).toBe("Looking for cameras");
    jest.advanceTimersByTime(2000); await settle();
    expect(b.camera.canStart()).toBe(true);
    expect(b.camera.line()).toBe("Video from OBS");
    expect(said(b)).toContain("The cameras have not answered yet.");
    const before = b.camera.moves();
    b.world.answer!(); await settle();
    expect(b.camera.line()).toBe("Studio Camera A, without sound");
    expect(b.camera.moves()).toBe(before + 1);
  });
});

describe("a camera that does not open", () => {
  for (const [system, place] of [["macos", "System Settings, Privacy & Security, Camera"], ["windows", "Settings, Privacy & security, Camera"]] as const) {
    test(`on ${system}, the message names the place where the camera is allowed`, async () => {
      const b = bench({ system, refused: true });
      await b.camera.refresh();
      await b.camera.start();
      expect(await b.camera.check()).toBe(false);
      expect(b.camera.message()).toContain("The camera did not open.");
      expect(b.camera.message()).toContain(place);
    });
  }
});
