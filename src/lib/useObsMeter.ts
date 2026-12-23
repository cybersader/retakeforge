/**
 * useObsMeter polls live audio levels from the backend OBS metering session.
 * While `active`, starts `obs_meter_start` (reusing the persisted WebSocket password) and
 * polls `get_audio_levels` at 200 ms while keeping the 50 ms OBS event stream inside Rust.
 *
 * `level()` is 0..1 on a -48..0 dBFS logarithmic scale matching the preview meter.
 * `fresh()` is true only while OBS has recently delivered levels so a stale bar never
 * hides a dead microphone.
 *
 * The active gate is memoized as a boolean because `useStreamStats` replaces its object
 * every 300 ms poll; without memoization, the effect would restart `obs_meter_start` on
 * every poll and leak WebSocket file descriptors until hitting the OS limit.
 */
import { createSignal, createEffect, createMemo, onCleanup } from "solid-js";
import { hasTauri } from "./globalKeymap";

const PW_KEY = "rf-obs-password"; // same key useObsControl persists

interface AudioLevelWire { name: string; magnitude_db: number; peak_db: number }
interface AudioLevelsWire { running: boolean; stale: boolean; levels: AudioLevelWire[] }

const dbTo01 = (db: number) => Math.min(1, Math.max(0, (db + 48) / 48));

export function useObsMeter(active: () => boolean) {
  const [level, setLevel] = createSignal(0);
  const [peak, setPeak] = createSignal(0);
  const [fresh, setFresh] = createSignal(false);

  // Memoize the gate so this effect depends only on the boolean, not on the
  // stats object that `useStreamStats` replaces every 300 ms poll.
  const gate = createMemo(() => active() && hasTauri());

  createEffect(() => {
    if (!gate()) {
      setFresh(false);
      return;
    }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    void (async () => {
      const { invoke } = await import("@tauri-apps/api/core");
      const password = (() => {
        try { return localStorage.getItem(PW_KEY) || null; } catch { return null; }
      })();
      try {
        await invoke("obs_meter_start", { password });
      } catch {
        // OBS unreachable — keep polling anyway; the poll reports stale and a later
        // re-activation (effect rerun) retries the connect.
      }
      const poll = async () => {
        if (stopped) return;
        try {
          const r = await invoke<AudioLevelsWire>("get_audio_levels");
          const ok = r.running && !r.stale && r.levels.length > 0;
          setFresh(ok);
          if (ok) {
            setLevel(dbTo01(Math.max(...r.levels.map((l) => l.magnitude_db))));
            setPeak(dbTo01(Math.max(...r.levels.map((l) => l.peak_db))));
          }
        } catch {
          setFresh(false);
        }
        timer = setTimeout(() => void poll(), 200);
      };
      void poll();
    })();
    onCleanup(() => {
      stopped = true;
      clearTimeout(timer);
      setFresh(false);
      void import("@tauri-apps/api/core").then(({ invoke }) => invoke("obs_meter_stop").catch(() => {}));
    });
  });

  return { level, peak, fresh };
}
