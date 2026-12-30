import type { ReviewPacks } from "./packs";
import type { PrivateReviewController } from "./privateReview";
import type { ExportPrepared } from "../types/review";

const seconds = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

export function releaseDetails(copy: ExportPrepared) {
  const length = seconds(copy.duration_ms);
  return {
    range: copy.trimmed
      ? `Trimmed copy (${seconds(copy.trim_start_ms)} to ${seconds(copy.trim_end_ms)}, ${length})`
      : `Full clip (${length})`,
    location: copy.export_location,
    filename: `File name: ${copy.suggested_filename}`,
  };
}

export function receiptText(receipt: { filename: string; exportedDurationMs: number; exportLocation?: string }) {
  const folder = receipt.exportLocation?.trim();
  return folder
    ? `Exported copy: ${receipt.filename} (${seconds(receipt.exportedDurationMs)}) in ${folder}`
    : `Exported copy: ${receipt.filename} (${seconds(receipt.exportedDurationMs)})`;
}

export function cancelRelease(
  c: PrivateReviewController,
  trigger: Pick<HTMLButtonElement, "focus">,
  event?: KeyboardEvent,
) {
  if ((event && event.key !== "Escape") || c.exporting() || !c.preparedExport()) return;
  event?.preventDefault();
  event?.stopPropagation();
  void c.cancelExport();
  trigger.focus();
}

export function backToCameraDisabled(packs: ReviewPacks) {
  return packs.player.exporting() || packs.summaryConfirming();
}

export function bindClipBoundary(
  video: HTMLVideoElement,
  c: PrivateReviewController,
  clock: Pick<Window, "setTimeout" | "clearTimeout"> = window,
) {
  const grant = c.mediaGrant();
  let timer: number | undefined;
  let finished = false;
  const events = new AbortController();
  const current = () => !events.signal.aborted && c.mediaGrant() === grant;
  function cancel() {
    clock.clearTimeout(timer);
    timer = undefined;
  }
  function finish() {
    cancel();
    if (!current() || finished) return;
    finished = true;
    video.pause();
    const end = c.activeEndMs();
    if (grant && end < grant.duration_ms) video.currentTime = end / 1000;
    c.setCurrentTimeMs(end);
    void c.playbackEnded();
  }
  function schedule() {
    cancel();
    const end = c.activeEndMs();
    if (!current() || finished || video.paused || video.seeking || video.playbackRate <= 0) return;
    const delay = Math.max(0, (end - video.currentTime * 1000) / video.playbackRate);
    timer = clock.setTimeout(() => {
      if (!current() || video.paused || video.seeking) return;
      if (video.currentTime * 1000 < c.activeEndMs()) schedule();
      else finish();
    }, Math.ceil(delay));
  }
  const options = { signal: events.signal };
  video.addEventListener("play", () => { finished = false; schedule(); }, options);
  for (const event of ["playing", "seeked", "ratechange"]) video.addEventListener(event, schedule, options);
  for (const event of ["pause", "waiting", "seeking"]) video.addEventListener(event, cancel, options);
  video.addEventListener("ended", finish, options);
  video.addEventListener("timeupdate", () => {
    if (!current()) return;
    const ms = video.currentTime * 1000;
    c.setCurrentTimeMs(Math.round(ms));
    if (!video.paused && ms >= c.activeEndMs()) finish();
  }, options);
  return { schedule, dispose() { events.abort(); cancel(); } };
}
