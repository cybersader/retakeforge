/**
 * Pure advice about the OBS keyframe interval, derived from what the capture pipeline actually
 * measured rather than from anything OBS reports.
 *
 * Why this exists: RetakeForge cuts, retries and counts footage at GOP boundaries, so the
 * keyframe interval is the granularity floor for every structural verb. A fresh OBS profile
 * streams at `keyint: 250`, which is ~8.3 s at 30 fps, and that single setting produces the two
 * symptoms that read as bugs: Retry and +Take appear dead for several seconds, and a just started
 * take shows zero duration ("an empty or interrupted take") until its first GOP closes.
 *
 * The backend already measures this: `StreamStats.last_gop_assembly_us` is the duration of the
 * last COMPLETED GOP (`rtmp/server.rs`). No re-derivation, no guessing from frame counts.
 *
 * Kept free of SolidJS so the thresholds and the "unknown is never a warning" rule are directly
 * testable.
 */
import type { StreamStats } from "./useStreamStats";

/**
 * Above this measured GOP duration the interval is long enough to be felt as latency.
 *
 * The recommended OBS keyframe interval is 1 s (see docs-site/src/content/docs/reference/obs-settings.md). OBS's "auto"
 * default is 250 frames, which is ~8.3 s at 30 fps. 2.5 s sits between the two: it leaves room
 * for someone who deliberately runs a 2 s interval without flagging them, while still catching
 * every auto profile.
 */
export const LONG_GOP_THRESHOLD_SECONDS = 2.5;

export interface KeyframeIntervalAdvice {
  longGop: true;
  /** Measured last completed GOP duration in seconds, rounded to one decimal for display. */
  seconds: number;
}

/** The fields this advice reads. Narrow on purpose so callers cannot smuggle in other evidence. */
export type KeyframeAdviceInput = Pick<
  StreamStats,
  "is_streaming" | "last_gop_assembly_us" | "gops_completed"
>;

/**
 * Advice only when a GOP has actually been measured while streaming and it ran long.
 *
 * Absence of a measurement is UNKNOWN, never a warning: before the first GOP closes,
 * `last_gop_assembly_us` is 0 and `gops_completed` is 0, which is exactly the state a long
 * interval produces. Warning on that would fire on the first poll of every session, including
 * correctly configured ones, and would be indistinguishable from a real finding.
 */
export function keyframeIntervalAdvice(stats: KeyframeAdviceInput): KeyframeIntervalAdvice | null {
  const seconds = measuredGopSeconds(stats);
  if (seconds === null || seconds <= LONG_GOP_THRESHOLD_SECONDS) return null;
  return { longGop: true, seconds: Math.round(seconds * 10) / 10 };
}

/**
 * The measured duration of the last completed GOP in seconds, or null when there is no
 * measurement to read. Null is UNKNOWN, never "short": before the first GOP closes both fields
 * are 0, which is exactly the state a long interval produces.
 */
function measuredGopSeconds(stats: KeyframeAdviceInput): number | null {
  if (!stats.is_streaming) return null;
  if (!((stats.gops_completed ?? 0) >= 1)) return null;
  const us = stats.last_gop_assembly_us ?? 0;
  if (!Number.isFinite(us) || us <= 0) return null;
  return us / 1_000_000;
}

/**
 * How many consecutive short GOPs must be measured before the warning is treated as resolved.
 *
 * One short GOP is NOT evidence of a short keyframe interval. x264 inserts a keyframe at a scene
 * change, so a user running `keyint 250` gets occasional short GOPs whenever the picture cuts.
 * Resolving on a single sample would suppress the banner for the rest of the session in exactly
 * the case it exists for. Three in a row is cheap to reach on a genuinely short interval (~3 s at
 * the recommended 1 s setting) and is not something scene cuts produce by accident.
 */
export const REQUIRED_SHORT_GOPS = 3;

/** Reducer state for the auto-resolve streak. Inert and serializable on purpose. */
export interface KeyframeResolveState {
  /** `gops_completed` of the last sample that was COUNTED, so one GOP is not counted per poll. */
  countedAt: number | null;
  /** Consecutive distinct short measurements observed so far. */
  shortRun: number;
  /** Sticky once reached: the interval was proven short. */
  resolved: boolean;
}

export const initialKeyframeResolveState = (): KeyframeResolveState => ({
  countedAt: null,
  shortRun: 0,
  resolved: false,
});

/**
 * Fold one stats sample into the auto-resolve streak.
 *
 * Three sample classes, deliberately distinct:
 *  - UNMEASURED (not streaming, no completed GOP, or a 0/nonsense duration): neither counts nor
 *    resets. A gap in evidence is not evidence of either outcome.
 *  - ALREADY COUNTED (`gops_completed` unchanged): ignored. The poll runs at 1.5 s and a long GOP
 *    lasts longer than that, so the same measurement is re-read several times.
 *  - NEW MEASUREMENT: short extends the run, long resets it to 0.
 */
export function keyframeResolveStep(
  prev: KeyframeResolveState,
  stats: KeyframeAdviceInput,
  requiredShort: number = REQUIRED_SHORT_GOPS,
): KeyframeResolveState {
  if (prev.resolved) return prev;

  const seconds = measuredGopSeconds(stats);
  if (seconds === null) return prev; // unmeasured: neither counts nor resets

  const completed = stats.gops_completed ?? 0;
  if (prev.countedAt === completed) return prev; // same GOP seen again on a later poll

  if (seconds > LONG_GOP_THRESHOLD_SECONDS) {
    return { countedAt: completed, shortRun: 0, resolved: false };
  }
  const shortRun = prev.shortRun + 1;
  return { countedAt: completed, shortRun, resolved: shortRun >= requiredShort };
}

/**
 * Stateful wrapper over `keyframeResolveStep` for a component that polls. `observe` returns
 * whether the interval has been PROVEN short yet; once true it stays true for the session.
 */
export function createKeyframeResolveTracker(requiredShort: number = REQUIRED_SHORT_GOPS): {
  observe(stats: KeyframeAdviceInput): boolean;
} {
  let state = initialKeyframeResolveState();
  return {
    observe(stats) {
      state = keyframeResolveStep(state, stats, requiredShort);
      return state.resolved;
    },
  };
}
