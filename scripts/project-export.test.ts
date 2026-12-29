import { describe, expect, test } from "bun:test";
import { exportedText, normalizeExportPath } from "../src/lib/projectExport";

test("the line after an export names the file and its length", () => {
  expect(exportedText("/home/me/Videos/walk.mp4", 90_400)).toBe("Exported walk.mp4 (1:30)");
  expect(exportedText("C:\\Videos\\walk.mp4", 9_000)).toBe("Exported walk.mp4 (0:09)");
});

describe("normalizeExportPath keeps the typed name with one .mp4 and tracks dialog confirmation", () => {
  test("Linux paths: with .mp4, doubled .mp4.mp4, without ending, .MP4, and another ending", () => {
    expect(normalizeExportPath("/home/user/walk.mp4")).toEqual({
      path: "/home/user/walk.mp4",
      changed: false,
    });
    expect(normalizeExportPath("/home/user/walk.mp4.mp4")).toEqual({
      path: "/home/user/walk.mp4",
      changed: true,
    });
    expect(normalizeExportPath("/home/user/walk.mp4.mp4.mp4")).toEqual({
      path: "/home/user/walk.mp4",
      changed: true,
    });
    expect(normalizeExportPath("/home/user/walk")).toEqual({
      path: "/home/user/walk.mp4",
      changed: true,
    });
    expect(normalizeExportPath("/home/user/walk.MP4")).toEqual({
      path: "/home/user/walk.MP4",
      changed: false,
    });
    expect(normalizeExportPath("/home/user/walk.MP4.mp4")).toEqual({
      path: "/home/user/walk.MP4",
      changed: true,
    });
    expect(normalizeExportPath("/home/user/walk.mkv")).toEqual({
      path: "/home/user/walk.mkv.mp4",
      changed: true,
    });
    expect(normalizeExportPath("/home/user/exports.mp4/walk")).toEqual({
      path: "/home/user/exports.mp4/walk.mp4",
      changed: true,
    });
  });

  test("Windows paths preserve backslashes and parent folders while normalizing only the file name", () => {
    expect(normalizeExportPath("C:\\Videos\\walk.mp4")).toEqual({
      path: "C:\\Videos\\walk.mp4",
      changed: false,
    });
    expect(normalizeExportPath("C:\\Videos\\walk.mp4.mp4")).toEqual({
      path: "C:\\Videos\\walk.mp4",
      changed: true,
    });
    expect(normalizeExportPath("C:\\Videos\\walk")).toEqual({
      path: "C:\\Videos\\walk.mp4",
      changed: true,
    });
    expect(normalizeExportPath("C:\\Videos\\walk.MP4")).toEqual({
      path: "C:\\Videos\\walk.MP4",
      changed: false,
    });
    expect(normalizeExportPath("C:\\Videos\\walk.mov")).toEqual({
      path: "C:\\Videos\\walk.mov.mp4",
      changed: true,
    });
    expect(normalizeExportPath("C:\\clips.mp4\\episode.1")).toEqual({
      path: "C:\\clips.mp4\\episode.1.mp4",
      changed: true,
    });
  });

  test("macOS paths handle spaces, uppercase .MP4, and other endings", () => {
    expect(normalizeExportPath("/Users/alex/Movies/My Take.mp4")).toEqual({
      path: "/Users/alex/Movies/My Take.mp4",
      changed: false,
    });
    expect(normalizeExportPath("/Users/alex/Movies/My Take")).toEqual({
      path: "/Users/alex/Movies/My Take.mp4",
      changed: true,
    });
    expect(normalizeExportPath("/Users/alex/Movies/My Take.MP4.mp4")).toEqual({
      path: "/Users/alex/Movies/My Take.MP4",
      changed: true,
    });
    expect(normalizeExportPath("/Users/alex/Movies/My Take.mov")).toEqual({
      path: "/Users/alex/Movies/My Take.mov.mp4",
      changed: true,
    });
  });

  test("allowOverwrite is only true when the dialog confirmed the exact final path", () => {
    const confirmed = normalizeExportPath("/tmp/existing.mp4");
    expect(!confirmed.changed).toBe(true);

    const addedExt = normalizeExportPath("/tmp/existing");
    expect(!addedExt.changed).toBe(false);

    const strippedDup = normalizeExportPath("/tmp/existing.mp4.mp4");
    expect(!strippedDup.changed).toBe(false);
  });
});
