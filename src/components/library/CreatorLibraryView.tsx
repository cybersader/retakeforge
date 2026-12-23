import { createEffect, onCleanup, onMount } from "solid-js";
import { createCreatorLibrarySource } from "../../lib/creatorLibrarySource";
import { currentDataMode } from "../../lib/dataMode";
import { hasTauri } from "../../lib/globalKeymap";
import { createPrivateReview } from "../../lib/privateReview";
import { useProject } from "../../state/projectStore";
import { LibraryShell } from "./LibraryShell";

export interface CreatorLibraryViewProps {
  onBack: () => void;
}

export function CreatorLibraryView(props: CreatorLibraryViewProps) {
  const proj = useProject();
  const liveMedia =
    hasTauri() && typeof location !== "undefined" && currentDataMode() === "live";

  let mounted = true;
  let initialized = false;
  let localMetaDepth = 0;
  let pendingRefresh = false;
  let lastLayoutKey = "";
  let lastMetaKey = "";

  function layoutStructureKey(): string {
    const recId = proj.project.recordingTakeId;
    return [
      proj.project.id,
      proj.project.name,
      ...proj.project.segments.map(seg =>
        [
          seg.id,
          seg.label ?? "",
          ...seg.takes.map(take => {
            const hasFootage = take.durationMs > 0 ? 1 : 0;
            const durPart = take.id === recId ? hasFootage : Math.round(take.durationMs);
            return `${take.id}:${hasFootage}:${durPart}`;
          }),
        ].join("|"),
      ),
    ].join("||");
  }

  function metaStructureKey(): string {
    return proj.project.segments
      .map(seg =>
        seg.takes
          .filter(take => take.durationMs > 0)
          .map(
            take =>
              `${take.id}:${take.state}:${take.markers
                .map(m => `${m.id}:${m.positionMs}:${m.type}:${m.label}:${m.behavior?.kind ?? ""}`)
                .join(",")}`,
          )
          .join(";"),
      )
      .join("||");
  }

  const source = createCreatorLibrarySource(proj, {
    liveMedia,
    runLocalMetaWrite: fn => {
      localMetaDepth++;
      try {
        fn();
      } finally {
        lastMetaKey = metaStructureKey();
        localMetaDepth--;
      }
    },
  });
  const controller = createPrivateReview(source.reviewPort);

  function canRefreshSafely(): boolean {
    // Only refresh while on the Library gallery grid (no active Watch/Forge player or meta editor)
    return (
      controller.availability() === "ready" &&
      !controller.mediaGrant() &&
      !controller.trimOpen() &&
      !controller.savingTrim()
    );
  }

  onMount(() => {
    void (async () => {
      const ready = await controller.checkAvailability();
      if (!mounted || !ready) return;
      lastLayoutKey = layoutStructureKey();
      lastMetaKey = metaStructureKey();
      await controller.list();
      if (!mounted) return;
      initialized = true;
      const postLayout = layoutStructureKey();
      const postMeta = metaStructureKey();
      if (postLayout !== lastLayoutKey || postMeta !== lastMetaKey) {
        lastLayoutKey = postLayout;
        lastMetaKey = postMeta;
        if (canRefreshSafely()) {
          void controller.list(controller.selectedId());
        } else {
          pendingRefresh = true;
        }
      }
    })();
  });

  createEffect(() => {
    const nextLayout = layoutStructureKey();
    const nextMeta = metaStructureKey();
    const activeGrant = controller.mediaGrant();
    if (!initialized || !mounted) return;
    if (localMetaDepth > 0) {
      lastLayoutKey = nextLayout;
      lastMetaKey = nextMeta;
      return;
    }
    const layoutChanged = nextLayout !== lastLayoutKey;
    const metaChanged = nextMeta !== lastMetaKey;
    lastLayoutKey = nextLayout;
    lastMetaKey = nextMeta;
    if (layoutChanged || metaChanged) pendingRefresh = true;
    if (!pendingRefresh || activeGrant) return;
    if (!canRefreshSafely()) return;
    pendingRefresh = false;
    void controller.list(controller.selectedId());
  });

  onCleanup(() => {
    mounted = false;
    void controller.close();
  });

  function handleBack() {
    void controller.close();
    props.onBack();
  }

  return <LibraryShell controller={controller} source={source} onBack={handleBack} />;
}
