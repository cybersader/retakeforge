import { onMount } from "solid-js";
import { X } from "lucide-solid";
import { requiredBufferSecondsForDelay } from "../../lib/delayLoopController";
import type { DelayTargetInfo, DivingApplianceConfig } from "../../types/delayLoop";

export function DivingForgeSetupDrawer(props: {
  config: DivingApplianceConfig;
  update: (config: DivingApplianceConfig) => void;
  target: DelayTargetInfo | undefined;
  close: () => void;
}) {
  let dialog!: HTMLDialogElement;
  onMount(() => dialog.showModal());
  const select = "mt-2 block w-full rounded-lg border border-border bg-surface-inset p-3 font-normal text-text-primary";
  const change = (key: Exclude<keyof DivingApplianceConfig, "muted">, value: string) =>
    props.update({ ...props.config, [key]: value });
  return <dialog ref={dialog} onClose={props.close} aria-labelledby="df-setup"
    class="fixed inset-y-0 right-0 left-auto m-0 h-dvh max-h-none w-[420px] max-w-full overflow-y-auto border-l border-border bg-surface-raised text-text-primary backdrop:bg-media-dim">
    <header class="sticky top-0 flex items-center justify-between border-b border-border bg-surface-raised px-6 py-3">
      <h2 id="df-setup" class="text-lg font-semibold">Appliance Setup</h2>
      <button aria-label="Close setup" class="rounded-lg p-3 hover:bg-surface-overlay" onClick={() => dialog.close()}><X size={20} /></button>
    </header>
    <div class="space-y-5 p-6 text-sm">
      <p class="text-text-secondary">Session preview only. These choices don’t connect devices or change desktop settings.</p>
      <label class="block font-semibold">Camera ingest
        <select class={select} value={props.config.camera} onChange={e => change("camera", e.currentTarget.value)}>
          <option value="obs_rtmp">OBS RTMP (ready on desktop)</option>
          <option value="uvc_usb" disabled>USB camera (planned)</option>
          <option value="hdmi_capture" disabled>HDMI capture (planned)</option>
          <option value="rtsp_ip" disabled>RTSP IP camera (planned)</option>
          <option value="phone_webrtc" disabled>Phone WebRTC (planned)</option>
        </select>
      </label>
      <p class="text-text-secondary">Set OBS keyframes to 1 second and B-frames to 0. Stream to the local RetakeForge server.</p>
      <p class={props.target == null ? "text-text-secondary" : props.target.buffer_sufficient ? "text-success" : "text-warn"}>
        {props.target == null ? "Checking buffer..." :
          `${props.target.buffer_sufficient ? "Buffer margin OK" : "Increase buffer"}: ${requiredBufferSecondsForDelay(props.target.configured_delay_ms)}s required including margin.`}
      </p>
      <label class="flex items-center gap-3 border-y border-border py-4 font-semibold">
        <input type="checkbox" class="size-5 accent-accent" checked={props.config.muted}
          onChange={e => props.update({ ...props.config, muted: e.currentTarget.checked })} /> Mute pool audio by default
      </label>
      <label class="block font-semibold">Remote and foot pedal
        <select class={select} value={props.config.remote} onChange={e => change("remote", e.currentTarget.value)}>
          <option value="keyboard">Keyboard shortcuts</option>
          <option value="flirc_tivo">TiVo remote via FLIRC IR</option>
          <option value="usb_foot_pedal">USB foot pedal</option>
          <option value="web_remote" disabled>Web remote (planned)</option>
        </select>
      </label>
      <p class="text-text-secondary">{props.config.remote !== "keyboard" && "Program the device to send these keys. "}R replays 8s, Space freezes, arrows step one frame, M marks a dive and D resumes the delay.</p>
      <h3 class="border-t border-border pt-4 font-semibold">Advanced backends</h3>
      <label class="block">Networking
        <select class={select} value={props.config.network} onChange={e => change("network", e.currentTarget.value)}>
          <option value="local_lan">Local LAN (offline)</option>
          <option value="iroh">iroh P2P (candidate)</option>
          <option value="tailscale">Tailscale / Headscale (candidate)</option>
        </select>
      </label>
      <label class="block">Media backend
        <select class={select} value={props.config.media} onChange={e => change("media", e.currentTarget.value)}>
          <option value="ffmpeg_cli">FFmpeg CLI</option>
          <option value="ffmpeg_libav">FFmpeg built in</option>
          <option value="artcraft_rust">ArtCraft pure Rust (experimental)</option>
        </select>
      </label>
      <p class="text-text-secondary">Replay needs no internet connection or account. The simulated camera has no audio track.</p>
    </div>
  </dialog>;
}
