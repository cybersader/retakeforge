import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const page = (name: string) => readFileSync(
  new URL(`../docs-site/src/content/docs/getting-started/${name}.md`, import.meta.url), "utf8",
);

test("the first recording starts after streaming and has new footage after Retry", () => {
  const steps = page("first-recording");
  let previous = -1;
  for (const action of ["Create my first project", "**Start Streaming**", "Click **Start Recording** in RetakeForge", "10 to 20 seconds", "**R**", "10 seconds", "Press **N** (or click **+ Segment**) to start Segment 2", "Stop Streaming", "**Export**", "Export MP4", "**Save**"]) {
    const next = steps.indexOf(action, previous + 1);
    expect(next).toBeGreaterThan(previous);
    previous = next;
  }
});

test("OBS control explains authentication without making it a recording requirement", () => {
  const setup = page("obs-setup");
  expect(setup).toMatch(/Show Connect Info[\s\S]*\*\*OK\*\*[\s\S]*\*\*OBS\*\* button[^\n]*password needed[^\n]*\*\*OBS\*\* status row[^\n]*WebSocket password/);
  expect(setup).toContain("record and export without connecting OBS WebSocket");
});
