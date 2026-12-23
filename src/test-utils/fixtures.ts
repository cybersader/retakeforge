/**
 * Fixture factories for the domain data primitives (`src/types/primitives.ts`).
 *
 * Build valid sample entities for tests, previews, and dev seeding. Every factory
 * accepts an optional `overrides` partial so tests only specify relevant fields.
 */

import type {
  Workspace,
  Project,
  Segment,
  Take,
  Marker,
  Tag,
  TagLibrary,
  Note,
  TakeState,
  ScopedSettings,
  SettingsValues,
} from "../types/primitives";

const ISO = "2026-05-26T00:00:00.000Z"; // fixed timestamp — deterministic tests

export const defaultSettings: SettingsValues = {
  viewport: { size: "m", forceAspect: "auto", statsOverlay: true },
  layout: { force2Col: false, theme: "dark" },
  buffer: { sizeSeconds: 30, nonDestructive: true },
  markers: { defaultColor: {} as SettingsValues["markers"]["defaultColor"], customTypes: [] },
  split: {
    defaultNotePropagation: "both",
    defaultStatePropagation: "inherit",
    skipConfirmModal: false,
  },
  obs: { websocketUrl: "ws://127.0.0.1:4455", autoConnect: false },
  hotkeys: {},
};

export const emptyScopedSettings: ScopedSettings = {};

export function makeMarker(overrides: Partial<Marker> = {}): Marker {
  return {
    id: 1,
    takeId: 1,
    positionMs: 16_000,
    type: "flag",
    label: "good intro line",
    createdAt: ISO,
    modifiedAt: ISO,
    ...overrides,
  };
}

export function makeNote(overrides: Partial<Note> = {}): Note {
  return {
    id: 1,
    target: { kind: "take", ref: { project: 1, segment: 1, take: 1 } },
    body: "strong take",
    includeInOutput: false,
    createdAt: ISO,
    modifiedAt: ISO,
    ...overrides,
  };
}

export function makeTake(overrides: Partial<Take> = {}): Take {
  return {
    id: 1,
    segmentId: 1,
    state: "active",
    durationMs: 47_000,
    bufferRange: {
      firstGopIndex: 0,
      lastGopIndex: 46,
      startTimestampMs: 0,
      endTimestampMs: 47_000,
    },
    markers: [],
    notes: [],
    tags: [],
    recordedAt: ISO,
    modifiedAt: ISO,
    ...overrides,
  };
}

export function makeSegment(overrides: Partial<Segment> = {}): Segment {
  return {
    id: 1,
    label: "Intro",
    takes: [makeTake()],
    notes: [],
    tags: [],
    order: 0,
    createdAt: ISO,
    modifiedAt: ISO,
    ...overrides,
  };
}

/**
 * A segment with `n` takes: the last is `active`, earlier ones `superseded`
 * (the natural retry-chain shape). Override states/ids as needed.
 */
export function makeSegmentWithTakes(n: number, overrides: Partial<Segment> = {}): Segment {
  const takes: Take[] = Array.from({ length: n }, (_, i) => {
    const state: TakeState = i === n - 1 ? "active" : "superseded";
    return makeTake({ id: i + 1, state, durationMs: 30_000 + i * 5_000 });
  });
  return makeSegment({ takes, ...overrides });
}

export function makeTag(overrides: Partial<Tag> = {}): Tag {
  return { id: "intro", label: "Intro", color: "#3b82f6", createdAt: ISO, ...overrides };
}

export function makeTagLibrary(overrides: Partial<TagLibrary> = {}): TagLibrary {
  return {
    workspaceId: "default-workspace",
    tags: [makeTag()],
    builtins: ["intro", "outro", "good-cut", "needs-rerecord"],
    ...overrides,
  };
}

export function makeProject(overrides: Partial<Project> = {}): Project {
  return {
    id: 1,
    workspaceId: "default-workspace",
    name: "Episode 1",
    segments: [makeSegment()],
    status: "draft",
    exportTargets: [],
    settings: emptyScopedSettings,
    createdAt: ISO,
    modifiedAt: ISO,
    lastOpenedAt: ISO,
    ...overrides,
  };
}

export function makeWorkspace(overrides: Partial<Workspace> = {}): Workspace {
  return {
    id: "default-workspace",
    name: "My Workspace",
    rootPath: "/home/user/Videos/Workspace",
    createdAt: ISO,
    modifiedAt: ISO,
    tagLibrary: makeTagLibrary(),
    settings: emptyScopedSettings,
    ...overrides,
  };
}
