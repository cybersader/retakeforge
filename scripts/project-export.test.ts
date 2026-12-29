import { expect, test } from "bun:test";
import { exportedText } from "../src/lib/projectExport";

test("the line after an export names the file and its length", () => {
  expect(exportedText("/home/me/Videos/walk.mp4", 90_400)).toBe("Exported walk.mp4 (1:30)");
  expect(exportedText("C:\\Videos\\walk.mp4", 9_000)).toBe("Exported walk.mp4 (0:09)");
});
