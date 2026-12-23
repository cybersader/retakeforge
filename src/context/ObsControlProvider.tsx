import { createContext, useContext, type ParentProps } from "solid-js";
import { useCommands, type Command, type CommandInvocation } from "../lib/commands";
import {
  createObsControl,
  type CreateObsControlOptions,
  type ObsControlApi,
  type ObsResource,
} from "../lib/useObsControl";
import { resolveSceneSlot, sceneSlotConfig, SCENE_SLOT_COUNT } from "../lib/sceneSlots";

const ObsControlContext = createContext<ObsControlApi>();

type ObsCommandSpec = {
  id: string;
  title: string;
  resource: ObsResource;
  run: () => Promise<unknown>;
};

/** Number of fixed OBS scene-switch hotkey slots. */
export { SCENE_SLOT_COUNT as OBS_SCENE_SLOT_COUNT };

/** Pure command registrations so Settings and tests see the same assignable operations. */
export function obsControlCommands(obs: ObsControlApi): Command[] {
  const specs: ObsCommandSpec[] = [
    { id: "obs.stream.start", title: "Start OBS streaming", resource: "stream", run: obs.startStream },
    { id: "obs.stream.stop", title: "Stop OBS streaming", resource: "stream", run: obs.stopStream },
    { id: "obs.stream.toggle", title: "Toggle OBS streaming", resource: "stream", run: obs.toggleStream },
    { id: "obs.record.start", title: "Start OBS recording", resource: "record", run: obs.startRecord },
    { id: "obs.record.stop", title: "Stop OBS recording", resource: "record", run: obs.stopRecord },
    { id: "obs.record.toggle", title: "Toggle OBS recording", resource: "record", run: obs.toggleRecord },
    { id: "obs.vcam.start", title: "Start OBS virtual camera", resource: "vcam", run: obs.startVirtualCam },
    { id: "obs.vcam.stop", title: "Stop OBS virtual camera", resource: "vcam", run: obs.stopVirtualCam },
    { id: "obs.vcam.toggle", title: "Toggle OBS virtual camera", resource: "vcam", run: obs.toggleVirtualCam },
  ];
  const resourceCommands = specs.map((spec) => ({
    id: spec.id,
    title: spec.title,
    group: "OBS",
    keys: [],
    globalEligible: true,
    availability: (_invocation: CommandInvocation) => obs.commandStatus(spec.resource).available,
    disabledReason: (_invocation: CommandInvocation) => obs.commandStatus(spec.resource).reason,
    run: () => spec.run().then(() => undefined),
  }));
  // Fixed scene slots: the id stays stable (what a global bind holds); the target scene is
  // resolved at invocation via the configurable axis (position vs remembered name,
  // lib/sceneSlots). A slot that resolves to nothing disables itself with the reason.
  const sceneCommands: Command[] = Array.from({ length: SCENE_SLOT_COUNT }, (_, i) => {
    const slot = i + 1;
    return {
      id: `obs.scene.slot.${slot}`,
      title: `Switch OBS to scene ${slot}`,
      group: "OBS",
      keys: [],
      globalEligible: true,
      // A scene switch is independent of stream/record/vcam mutation holds; the only gate is
      // reaching OBS at all plus the slot resolving to a scene.
      availability: () => obs.status().connected && resolveSceneSlot(sceneSlotConfig(), slot, obs.scenes()).ok,
      disabledReason: () => {
        if (!obs.status().connected) {
          return obs.status().error || "OBS WebSocket is not connected";
        }
        const resolved = resolveSceneSlot(sceneSlotConfig(), slot, obs.scenes());
        return resolved.ok ? undefined : resolved.error;
      },
      run: () => {
        const resolved = resolveSceneSlot(sceneSlotConfig(), slot, obs.scenes());
        if (!resolved.ok) return Promise.resolve();
        return obs.switchScene(resolved.scene).then(() => undefined);
      },
    };
  });
  return [...resourceCommands, ...sceneCommands];
}

/** App-shell owner for one shared OBS poll/control/lock instance. */
export function ObsControlProvider(props: ParentProps<CreateObsControlOptions>) {
  const obs = createObsControl(props);
  useCommands(obsControlCommands(obs));
  return <ObsControlContext.Provider value={obs}>{props.children}</ObsControlContext.Provider>;
}

export function useObsControl(): ObsControlApi {
  const context = useContext(ObsControlContext);
  if (!context) throw new Error("OBS controls require ObsControlProvider");
  return context;
}
