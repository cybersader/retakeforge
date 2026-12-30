import { describe, expect, test } from "bun:test";
import { createProjectCheck, monitorState, saveFailed, spaceMessage, stopMessage } from "../src/lib/recordingState";

describe("why recording stopped", () => {
  test("names the reason, the last saved time and what to do", () => {
    expect(stopMessage({ cause: "disk_full", saved_ms: 8_694 })).toBe(
      "Recording stopped because the disk is full. Saved up to 0:09. Make room, then press Start Recording.",
    );
    expect(stopMessage({ cause: "too_slow", saved_ms: 3_725_000 })).toContain("Saved up to 1:02:05.");
  });

  test("less than a second is not shown as 0:00", () => {
    expect(stopMessage({ cause: "disk_full", saved_ms: 400 })).toContain("Less than a second is saved.");
    expect(stopMessage({ cause: "disk_full", saved_ms: 500 })).toContain("Saved up to 0:01.");
  });

  test("promises no footage where none was saved", () => {
    for (const saved_ms of [null, undefined, 0]) {
      expect(stopMessage({ cause: "disk_full", saved_ms })).toBe(
        "Nothing is being recorded because the disk is full. Make room, then press Start Recording.",
      );
    }
  });

  test("a cause it does not know is a failed save", () => {
    const stop = { cause: "from_a_newer_version", saved_ms: 60_000 };
    expect(saveFailed(stop)).toBe(true);
    expect(stopMessage(stop)).toStartWith("Recording stopped because saving failed. Saved up to 1:00.");
  });

  test("a refused start says that nothing began", () => {
    expect(stopMessage({ cause: "disk_full", saved_ms: null, refused: true })).toBe(
      "Recording did not start because the disk is full. Make room, then press Start Recording.",
    );
  });

  test("the end of the stream is not a failure", () => {
    expect(saveFailed({ cause: "stream_ended", saved_ms: 9_000 })).toBe(false);
    expect(saveFailed(null)).toBe(false);
    expect(saveFailed(undefined)).toBe(false);
  });
});

test("the space on the disk is given in whole minutes, rounded down", () => {
  expect(spaceMessage(599)).toBe("The disk has room for about 9 more minutes of recording.");
  expect(spaceMessage(119)).toBe("The disk has room for about 1 more minute of recording.");
  expect(spaceMessage(59)).toBe("The disk has room for less than a minute of recording.");
});

test("the project is read again when the backend contradicts it twice", () => {
  const outdated = createProjectCheck();
  expect(outdated(true, true)).toBe(false);
  expect(outdated(false, true)).toBe(false);
  expect(outdated(false, true)).toBe(true);
  expect(outdated(false, true)).toBe(false);
  expect(outdated(false, false)).toBe(false);
  expect(outdated(true, false)).toBe(false);
  expect(outdated(undefined, false)).toBe(false);
  expect(outdated(true, false)).toBe(false);
});

test("nothing is live, paused or recorded without arriving video", () => {
  const all = [true, false];
  for (const paused of all) for (const recording of all) {
    expect(monitorState({ preview: false, video: false, paused, recording })).toBe("no-video");
    expect(monitorState({ preview: true, video: false, paused, recording })).toBe("preview");
  }
  expect(monitorState({ preview: false, video: true, paused: true, recording: true })).toBe("paused");
  expect(monitorState({ preview: false, video: true, paused: false, recording: true })).toBe("recording");
  expect(monitorState({ preview: false, video: true, paused: false, recording: false })).toBe("live");
});
