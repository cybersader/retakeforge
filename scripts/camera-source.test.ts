import { afterEach, beforeEach, describe, expect, jest, test } from "bun:test";
import { createCameraSetup, type CameraMemory } from "../src/components/delay/CameraSetup";
import type { CapturePort } from "../src/ipc/capture";
import { createCaptureSim, type CaptureSimOptions } from "../src/ipc/captureSim";

/** Which picture Start uses when nobody has chosen one, and what the start screen says about it. */
function bench(options: CaptureSimOptions = {}) {
  const sim = createCaptureSim(options);
  const world = { hang: false, steps: [] as string[], fail: false, plugged: "", answer: undefined as (() => void) | undefined };
  const port: CapturePort = { async step(request) {
    world.steps.push(request.op);
    if (request.op === "list" && world.hang) await new Promise<void>(done => { world.answer = done; });
    if (request.op === "list" && world.fail) throw new Error("no answer");
    const reply = await sim.port.step(request);
    return reply.kind === "seen" && world.plugged ? { ...reply, cameras: world.plugged } : reply;
  } };
  const memory: CameraMemory = {};
  const open = () => createCameraSetup(port, memory);
  return { sim, world, memory, open, camera: open() };
}
type Bench = ReturnType<typeof bench>;
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise<void>(done => setImmediate(done)); };
async function look(b: Bench, times = 1) { for (let i = 0; i < times; i++) { await b.camera.look(); await settle(); } }
const said = (b: Bench) => b.camera.help().join(" ");

describe("the picture that Start uses without a choice", () => {
  test("a camera only: that camera", async () => {
    const b = bench();
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Studio Camera A");
    expect(b.camera.canStart()).toBe(true);
    expect(b.camera.help(true)).toEqual([]);
    expect(said(b)).toBe(""); // Nothing has to be done, so nothing is said.
    await b.camera.selectDevice(b.camera.catalog()!.devices[0]);
    expect(said(b)).toBe("");
  });

  test("video from OBS only: OBS, at once, and nothing is started for it", async () => {
    const b = bench({ noDevices: true, obs: "arriving" });
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
    expect(said(b)).toBe("");
    expect(b.camera.help(true)[0]).toBe("Video is arriving from OBS. Sound from OBS is included.");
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
    expect(said(b)).toContain("Press Start Streaming there");
    expect(said(b)).toContain("No camera was found. To use one, plug it in");
    expect(b.camera.searchHelps()).toBe(true);
  });

  test("the camera that OBS makes is never picked by itself, but a person can pick it", async () => {
    const b = bench({ names: ["OBS Virtual Camera"] });
    await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
    await b.camera.selectDevice(b.camera.catalog()!.devices[0]);
    expect(b.camera.line()).toBe("OBS Virtual Camera");
    const both = bench({ names: ["OBS Virtual Camera", "Front"] });
    await both.camera.refresh();
    expect(both.camera.line()).toBe("Front");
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
    expect(b.camera.line()).toBe("Studio Camera A");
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
    expect(b.camera.line()).toBe("Desk Angle B");
    b.camera = b.open();
    await b.camera.refresh(); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B");
    // It is gone. Nothing takes its place, and it is chosen again when it comes back.
    b.sim.setNoDevices(true); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B is not connected");
    expect(b.camera.canStart()).toBe(false);
    b.sim.setNoDevices(false); await look(b);
    expect(b.camera.line()).toBe("Desk Angle B");
    await b.camera.setBackup(true);
    b.sim.setObs("none"); await look(b); await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
  });

  test("nothing changes once Live Delay runs", async () => {
    const b = bench();
    await b.camera.refresh();
    expect(await b.camera.start()).toBe(true);
    b.sim.setObs("arriving"); await look(b);
    expect(b.camera.line()).toBe("Studio Camera A");
    const o = bench({ noDevices: true });
    await o.camera.refresh();
    expect(await o.camera.start()).toBe(true);
    o.sim.setNoDevices(false); await look(o, 3);
    expect(o.camera.fromObs()).toBe(true);
  });
});

describe("a list of cameras that is read again while one is used", () => {
  test("during a test, the camera and its picture quality stay chosen", async () => {
    const b = bench();
    await b.camera.refresh();
    const quality = b.camera.catalog()!.devices[0].modes[1];
    await b.camera.setMode(quality);
    // Something was plugged in, so the list is being read again when the test starts.
    b.world.hang = true; b.world.plugged = "77";
    const listing = look(b); await settle();
    await b.camera.startProbe();
    b.world.answer!(); await listing;
    expect(b.camera.line()).toBe("Studio Camera A, the camera test is still running");
    expect(b.camera.device()).toBe(b.camera.catalog()!.devices[0]);
    expect(b.camera.mode()?.mode_id).toBe(quality.mode_id);
    expect(await b.camera.stopTest()).toBe(true);
    expect(b.camera.line()).toBe("Studio Camera A");
    expect(b.camera.canStart()).toBe(true);
  });

  test("a camera that is gone from the list keeps its name", async () => {
    const b = bench();
    await b.camera.refresh();
    b.world.hang = true; b.world.plugged = "77";
    const listing = look(b); await settle();
    await b.camera.startProbe();
    b.sim.setNoDevices(true);
    b.world.answer!(); await listing;
    expect(b.camera.line()).not.toContain("undefined");
  });

  test("a list that fails after Live Delay from OBS began says nothing there", async () => {
    const b = bench({ obs: "arriving" });
    b.world.hang = true;
    void b.camera.refresh(); await settle();
    expect(await b.camera.start()).toBe(true);
    b.world.fail = true;
    b.world.answer!(); await settle();
    expect(b.camera.message()).toBe("");
    expect(b.camera.fromObs()).toBe(true);
  });
});

describe("after a sleep", () => {
  const wanted = { source: "direct", device_id: "cam-desk-b", mode_id: "b-h264-1080p30", name: "Desk Angle B" } as const;
  test("the same camera comes back although OBS sends, and nothing is chosen by that", async () => {
    const b = bench({ obs: "arriving" });
    expect(await b.camera.restore(wanted)).toBe(true);
    expect(b.sim.getActiveRun()?.deviceName).toBe("Desk Angle B");
    expect(b.memory).toEqual({});
  });
  test("a slow list is waited for", async () => {
    jest.useFakeTimers();
    try {
      const b = bench();
      b.world.hang = true;
      let back: boolean | undefined;
      void b.camera.restore(wanted).then(done => { back = done; });
      await settle(); jest.advanceTimersByTime(5000); await settle();
      expect(back).toBeUndefined();
      b.world.answer!(); await settle();
      expect(back).toBe(true);
    } finally { jest.clearAllTimers(); jest.useRealTimers(); }
  });
});

describe("OBS asks while a camera runs", () => {
  test("the way to OBS is said if nobody chose the camera, and OBS is next", async () => {
    const b = bench();
    await b.camera.refresh(); await b.camera.start();
    await b.camera.check(); await settle();
    expect(b.camera.obsWaited()).toBe(false);
    b.sim.setObs("arriving");
    await b.camera.check(); await settle();
    expect(b.camera.obsWaited()).toBe(true);
    await b.camera.stop();
    expect(b.camera.obsWaited()).toBe(false);
    b.camera = b.open(); await b.camera.refresh();
    expect(b.camera.line()).toBe("Video from OBS");
    await b.camera.stop();
  });
  test("nothing is said about a camera that a person chose", async () => {
    const b = bench();
    await b.camera.refresh(); await b.camera.selectDevice(b.camera.catalog()!.devices[0]); await b.camera.start();
    b.sim.setObs("arriving");
    await b.camera.check(); await settle();
    expect(b.camera.obsWaited()).toBe(false);
    await b.camera.stop();
  });
});

test("where listing opens the drivers, OBS that sends makes it wait for the window", async () => {
  const b = bench({ system: "windows", obs: "arriving" });
  await b.camera.refresh(); await settle();
  expect(b.world.steps).not.toContain("list");
  expect(b.camera.canStart()).toBe(true);
  b.camera.listForWindow(); await settle();
  expect(b.camera.catalog()?.devices).toHaveLength(2);
  expect(b.camera.line()).toBe("Video from OBS");
});

describe("OBS was used last time", () => {
  test("OBS is there from the first moment, and the camera can still be chosen", async () => {
    const b = bench();
    b.memory.obsSeen = true;
    b.camera = b.open();
    expect(b.camera.line()).toBe("Video from OBS");
    await b.camera.refresh(); await settle();
    expect(b.camera.line()).toBe("Video from OBS");
    expect(said(b)).toBe("No video is coming from OBS yet. Press Start Streaming there.");
    await b.camera.selectDevice(b.camera.catalog()!.devices[0]);
    expect(b.camera.line()).toBe("Studio Camera A");
    await look(b, 2);
    expect(b.camera.line()).toBe("Studio Camera A");
  });
});

describe("nothing is left without a way on", () => {
  test("a camera that goes away during a test is not connected afterwards", async () => {
    const b = bench();
    await b.camera.refresh();
    b.world.hang = true; b.world.plugged = "78";
    const listing = look(b); await settle();
    const testing = b.camera.startProbe(); // It waits for the list, and gives up waiting if that takes too long.
    await Promise.race([testing, new Promise(done => setTimeout(done, 2300))]);
    b.sim.setNoDevices(true); b.world.answer!(); await listing;
    expect(b.camera.probing()).toBe(true);
    await b.camera.stopTest();
    expect(b.camera.line()).toBe("Studio Camera A is not connected");
    expect(b.camera.unset()).toBe("Studio Camera A is not connected");
  });

  test("a chosen camera with a list that fails leaves an entry, so OBS can be chosen", async () => {
    const b = bench();
    await b.camera.refresh(); await b.camera.selectDevice(b.camera.catalog()!.devices[0]);
    expect(b.camera.unset()).toBe("");
    b.world.fail = true;
    await b.camera.searchAll();
    expect(b.camera.unset()).toBe("No camera is ready");
    await b.camera.setBackup(true);
    expect([b.camera.unset(), b.camera.canStart(), b.camera.line()]).toEqual(["", true, "Video from OBS"]);
  });

  test("OBS that arrives during the picture before the start says nothing over its own video", async () => {
    const b = bench();
    await b.camera.refresh(); await b.camera.startPreview();
    expect(b.camera.previewing()).toBe(true);
    b.sim.setObs("arriving");
    await b.camera.check(); await settle();
    expect(b.camera.obsWaited()).toBe(false);
    await look(b);
    expect(b.camera.line()).toBe("Video from OBS");
    expect(await b.camera.start()).toBe(true);
    await b.camera.check(); await settle();
    expect(b.camera.obsWaited()).toBe(false);
    await b.camera.stop();
  });

  for (const what of ["start", "startProbe"] as const) {
    test(`${what} waits for a list that is under way, and a second press does nothing`, async () => {
      const b = bench();
      await b.camera.refresh();
      b.world.hang = true; b.world.plugged = "79";
      const listing = look(b); await settle();
      const op = what === "start" ? "start" : "probe_start";
      const first = b.camera[what]();
      expect([b.camera.canStart(), b.camera.busy()]).toEqual([false, true]);
      const second = b.camera[what](); await settle();
      expect(b.world.steps).not.toContain(op);
      b.world.answer!();
      expect(await first).toBe(true);
      expect(await second).toBe(false);
      await listing;
      expect(b.world.steps.filter(step => step === op)).toHaveLength(1);
      await b.camera.stop();
    });
  }

  test("a start does not wait for ever, and a window that closes meanwhile starts no test", async () => {
    jest.useFakeTimers();
    try {
      const b = bench();
      await b.camera.refresh();
      b.world.hang = true; b.world.plugged = "79";
      void look(b); await settle();
      const testing = b.camera.startProbe(); await settle();
      const stopped = b.camera.stopTest();
      jest.advanceTimersByTime(2000); await settle();
      expect([await testing, await stopped, b.world.steps.includes("probe_start")]).toEqual([false, true, false]);
      const starting = b.camera.start(); await settle();
      jest.advanceTimersByTime(2000); await settle();
      expect(await starting).toBe(true); // The simulator is not busy. The real one answers as before.
      await b.camera.stop();
    } finally { jest.clearAllTimers(); jest.useRealTimers(); }
  });

  test("the camera that was pressed is gone after the wait, so nothing starts", async () => {
    const b = bench();
    await b.camera.refresh();
    b.world.hang = true; b.world.plugged = "79"; b.sim.setNoDevices(true);
    const listing = look(b); await settle();
    const starting = b.camera.start(); await settle();
    b.world.answer!(); await listing;
    expect(await starting).toBe(false);
    expect(b.world.steps).not.toContain("start");
    expect(b.camera.message()).toBe("");
  });

  test("the camera window says what the cameras do, also while OBS sends", async () => {
    jest.useFakeTimers();
    try {
      const b = bench({ obs: "arriving" });
      b.world.hang = true;
      void b.camera.refresh(); await settle();
      expect(b.camera.help(true)[1]).toBe("Looking for cameras");
      jest.advanceTimersByTime(2000); await settle();
      expect(b.camera.help(true)[1]).toBe("The cameras have not answered yet.");
      expect(b.camera.help()).toHaveLength(0); // OBS sends, so nobody has to do anything.
      b.sim.setNoDevices(true); b.world.answer!(); await settle();
      expect(b.camera.help(true)[1]).toContain("No camera was found");
      expect(b.camera.help()).toHaveLength(0); // OBS sends, so nobody has to do anything.
    } finally { jest.clearAllTimers(); jest.useRealTimers(); }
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
    expect(b.camera.line()).toBe("Studio Camera A");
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

    test(`on ${system}, preview failure before opening keeps the permission hint`, async () => {
      const b = bench({ system, refused: true });
      await b.camera.refresh();
      expect(await b.camera.startPreview()).toBe(true);
      expect(await b.camera.check()).toBe(false);
      await b.camera.releasePreview(true);
      expect(b.camera.message()).toContain("The camera did not open.");
      expect(b.camera.message()).toContain(place);
    });

    test(`on ${system}, when no camera is listed, the help also names camera privacy settings`, async () => {
      const b = bench({ system, noDevices: true });
      await b.camera.refresh();
      expect(said(b)).toContain("No camera was found.");
      expect(said(b)).toContain(place);
    });
  }
});
