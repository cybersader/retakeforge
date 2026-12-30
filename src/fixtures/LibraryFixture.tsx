import { browserStartSettings } from "../ipc/startSettings";
import { createHints } from "../lib/hint";
import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { LibraryShell, type LibraryViewMode } from "../components/library/LibraryShell";
import type { RemoteWay } from "../lib/remoteWays";
import type { RemoteShareTransportMode } from "../ipc/remoteShare";
import { createReviewSim, type ReviewSim } from "../ipc/reviewSim";
import { createFixtureRemoteShare, type FixtureRemoteShareHandle } from "../lib/fixtureRemoteShare";
import type { LibrarySourceKind } from "../lib/librarySource";
import { createPrivateReview } from "../lib/privateReview";
import type { PackRequest } from "../types/packs";
import type { ReviewRequest } from "../types/review";
import type { MetaRequest } from "../types/takeMeta";

type FixtureRequest = MetaRequest | PackRequest | ReviewRequest;
interface LibraryFixtureHandle {
  /** Answers instead of the library. Undefined lets the request through. */
  intercept?: (request: FixtureRequest) => unknown;
  /** The library itself, for changes from another window. */
  library: Pick<ReviewSim, "metaPort" | "packPort" | "reviewPort">;
  /** How many pictures of clips were read so far. */
  pictures(): number;
  /** Look at the screen again, as the app does by itself. */
  recheck(): void;
}

declare global {
  interface Window {
    __RF_REMOTE_SHARE_FIXTURE__?: FixtureRemoteShareHandle;
    __RF_LIBRARY_FIXTURE__?: LibraryFixtureHandle;
    /** A real clip as base64, for `media=real`. Set it before the page loads. */
    __RF_LIBRARY_CLIP__?: string;
  }
}

function parseTransportMode(raw: string | null): RemoteShareTransportMode {
  if (raw === "iroh" || raw === "http_mailbox") return raw;
  return "local_only";
}

export function LibraryFixture(props: { params: URLSearchParams }) {
  const rawSource = props.params.get("source");
  const kind: LibrarySourceKind = rawSource === "creator" ? "creator" : "dvr";
  const rawMode = props.params.get("mode");
  const initialMode: LibraryViewMode =
    rawMode === "watch" || rawMode === "forge" ? rawMode : "library";
  const damagedTakeIds =
    props.params.get("damaged") === "1" ? ["66666666666666666666666666666666"] : undefined;
  const shortTwoGopTake = props.params.get("short") === "1";

  const sim = createReviewSim(kind, { damagedTakeIds, shortTwoGopTake, gopMs: Number(props.params.get("gop")) || undefined });
  // `clips=200` adds older clips, and a small number leaves only the newest ones.
  const wanted = Number(props.params.get("clips") ?? NaN);
  for (let i = sim.getSavedCount(); i < wanted; i++) {
    const day = new Date();
    day.setDate(day.getDate() - 2 - Math.floor(i / 17));
    day.setHours(18, 59 - (i % 17) * 3, 0, 0);
    sim.addSavedTake({ durationMs: 6000 + (i % 5) * 1000, createdAtUtc: day.toISOString() });
  }
  if (wanted < 4) {
    const { reviewPort } = sim;
    sim.reviewPort = {
      async step(request) {
        const reply = await reviewPort.step(request);
        if (reply.kind === "takes") return { ...reply, takes: reply.takes.slice(0, wanted) };
        return reply.kind === "ready" ? { ...reply, saved_count: wanted } : reply;
      },
    };
  }
  function watched<Q extends FixtureRequest, R>(port: { step(request: Q): Promise<R> }) {
    return { step: async (request: Q) => await window.__RF_LIBRARY_FIXTURE__?.intercept?.(request) as R | undefined ?? port.step(request) };
  }
  let pictures = 0;
  const source: ReviewSim = { ...sim, thumbPort: { step: request => { if (request.op === "tile") pictures++; return sim.thumbPort.step(request); } }, metaPort: watched(sim.metaPort), packPort: watched(sim.packPort), reviewPort: watched(sim.reviewPort),
    ...(props.params.get("media") === "real" ? {
      syntheticVideo: false,
      loadMediaBlob: async () => new Blob([Uint8Array.from(atob(window.__RF_LIBRARY_CLIP__ ?? ""), char => char.charCodeAt(0))], { type: "video/mp4" }),
    } : {}) };
  const remoteShare = createFixtureRemoteShare({
    initialTransportMode: parseTransportMode(props.params.get("remoteTransport")),
    initialIrohListenerActive: props.params.get("irohListener") === "active",
    seedRetryableIrohRelease: props.params.get("seedIrohRetry") === "1",
    irohCompiled: props.params.get("irohCompiled") !== "0",
  });
  const controller = createPrivateReview(source.reviewPort);
  const hints = props.params.get("stored") === "1" ? createHints(browserStartSettings()) : undefined;
  const rawWay = props.params.get("remoteButtons");
  const remoteWay: RemoteWay = rawWay === "back_replays" || rawWay === "left_replays" ? rawWay : "as_now";
  const [ready, setReady] = createSignal(false);
  const [exited, setExited] = createSignal(false);

  async function open() {
    setExited(false);
    const ok = await controller.checkAvailability();
    if (ok) {
      setReady(true);
      await controller.list();
    }
  }

  onMount(() => {
    if (remoteShare) {
      window.__RF_REMOTE_SHARE_FIXTURE__ = remoteShare;
    }
    window.__RF_LIBRARY_FIXTURE__ = { library: sim, pictures: () => pictures, recheck: () => void controller.checkAvailability() };
    void open();
    onCleanup(() => {
      delete window.__RF_LIBRARY_FIXTURE__;
      if (remoteShare && window.__RF_REMOTE_SHARE_FIXTURE__ === remoteShare) {
        delete window.__RF_REMOTE_SHARE_FIXTURE__;
      }
    });
  });

  return (
    <Show
      when={ready() && !exited()}
      fallback={
        <main class="grid h-dvh place-items-center bg-surface p-6 text-text-primary rf-shell-surface">
          <div class="space-y-3 text-center">
            <p role="status" class="text-sm text-text-secondary">
              {exited() ? `Returned from Library (${kind}).` : "Loading Library…"}
            </p>
            <Show when={exited()}>
              <button
                type="button"
                onClick={() => void open()}
                class="rounded-lg border border-hairline-strong bg-surface-subtle px-3 py-1.5 text-xs font-medium text-text-primary hover:bg-surface-hover"
              >
                Reopen Library
              </button>
            </Show>
          </div>
        </main>
      }
    >
      <LibraryShell
        hints={hints}
        controller={controller}
        source={source}
        initialMode={initialMode}
        remoteSharePort={remoteShare?.port}
        remoteWay={() => remoteWay}
        onBack={() => {
          void controller.close();
          setReady(false);
          setExited(true);
        }}
      />
    </Show>
  );
}
