import { createSignal, createRoot, createEffect } from "solid-js";

/**
 * Appearance variants: switchable UI and style choices surfaced in Settings > Appearance
 * so layout and interaction options remain configurable rather than hardcoded.
 *
 * Mirrors lib/theme.ts: each axis is applied as a `data-<key>` attribute on <html> and
 * persisted to localStorage. CSS targets `[data-<key>="..."]`; components read reactive
 * values via `variant(key)`.
 */
export interface VariantAxis {
  key: string; // -> attribute `data-<key>`
  label: string;
  /** Settings > Appearance section grouping. */
  group: string;
  description: string;
  options: { value: string; label: string }[];
  default: string;
}

export const VARIANT_AXES: VariantAxis[] = [
  {
    key: "style",
    group: "Design system",
    label: "Design style (experimental)",
    // First sentence doubles as the gallery subtitle.
    description:
      "Switch the whole look live. Surfaces, borders, and the accent change; take-state and tag colors stay the same, because color always means something here. Forge is orange on near-black. Carbon is strict monochrome, where the only color on screen is take state, REC, and alerts. Slate is a calm cool blue-gray. Paper is editorial ink-on-paper with warm surfaces and a vermilion accent. Contrast is accessibility-first: pure black and white, thick borders, a signal-yellow accent.",
    options: [
      { value: "forge", label: "Forge (orange)" },
      { value: "carbon", label: "Carbon (monochrome)" },
      { value: "slate", label: "Slate (cool blue)" },
      { value: "paper", label: "Paper (editorial)" },
      { value: "contrast", label: "Contrast (a11y)" },
      { value: "custom", label: "Custom (your colors)" },
    ],
    default: "forge",
  },
  {
    key: "font",
    group: "Design system",
    label: "UI font",
    // Switchable so the font can be judged in place; the headline/logo face is a later, separate axis.
    description:
      "The typeface used across the app. System uses your operating system's default font. Inter is a clean, bundled font (no internet needed) and a strong default candidate. Pick whichever reads better to you.",
    options: [
      { value: "system", label: "System (OS default)" },
      { value: "inter", label: "Inter (bundled)" },
    ],
    default: "system",
  },
  {
    key: "take-click",
    group: "Behavior (experimental)",
    label: "Take click (behavior)",
    description:
      "What a single click on a take does. Plays it starts playback right away, fastest for reviewing. Selects it just highlights the take for the inspector and leaves playback to the row's play button, handy if you click around a lot without wanting audio.",
    options: [
      { value: "play", label: "Plays it" },
      { value: "select", label: "Selects it (play with the button)" },
    ],
    default: "play",
  },
  {
    key: "space-scope",
    group: "Behavior (experimental)",
    label: "Spacebar while previewing a take",
    description:
      "What Space does when a take is up in the viewport. Plays/pauses the take always takes Space (it overrides the action bar's pause/resume) while a take is loaded, like any video player; to control capture, use the Pause button or close the preview with Esc. Depends on focused panel only plays the take when the viewport is the focused panel, otherwise Space pauses/resumes capture (Resolve/Premiere active-panel model).",
    options: [
      { value: "preview", label: "Plays/pauses the take" },
      { value: "focus", label: "Depends on focused panel" },
    ],
    default: "preview",
  },
  {
    key: "media-transport",
    group: "Behavior (experimental)",
    label: "Media transport",
    // Default stays Invoke until the rfcache protocol path is promoted to Auto.
    description:
      "How video data travels from the engine to the viewport. Invoke (classic) sends base64 over Tauri IPC. Protocol streams raw bytes over the rfcache channel (faster, less memory churn); it needs the matching desktop build and silently falls back to Invoke when unavailable. Auto prefers the protocol whenever the probe succeeds. Applies to the next take/live session you open.",
    options: [
      { value: "invoke", label: "Invoke (classic)" },
      { value: "protocol", label: "Protocol (rfcache)" },
      { value: "auto", label: "Auto" },
    ],
    default: "invoke",
  },
  {
    key: "take-dblclick",
    group: "Behavior (experimental)",
    label: "Take double click",
    // "Ensure playing" semantics (never toggle-to-pause); pairs with the Select take-click
    // variant, where a single click loads the take paused.
    description:
      "What double-clicking a take row does. Play starts playing the take (single click still follows your Take click setting). Off ignores double clicks.",
    options: [
      { value: "play", label: "Play the take" },
      { value: "off", label: "Off" },
    ],
    default: "play",
  },
  {
    key: "take-row-density",
    group: "Take rows",
    label: "Take row density",
    description:
      "How each take renders in the browser. Duration bar is the compact single-line bar (state-colored, default). Filmstrip shows the take's keyframes as a wrapped strip of thumbnails (longer takes wrap to more rows), so you can see the content at a glance. Thumbnails fill in from the GOP cache when running the desktop app.",
    options: [
      { value: "bar", label: "Duration bar" },
      { value: "filmstrip", label: "Filmstrip (keyframes)" },
    ],
    default: "bar",
  },
  {
    key: "focus",
    group: "Chrome",
    label: "Focus indicator",
    description: "How the app shows which panel your keyboard is driving (shortcuts act on the focused panel). Border outlines the whole panel. Edge bar shows a thin colored bar on its edge, quieter.",
    options: [
      { value: "border", label: "Border" },
      { value: "bar", label: "Edge bar" },
    ],
    default: "border",
  },
  {
    key: "state-glyph",
    group: "Take rows",
    label: "Take-state glyphs",
    description: "Whether take states also carry a shape, not just a color. Color only is cleanest. Color + glyph adds a small symbol to each state (check, ring, cross) so states stay readable even if the colors are hard to tell apart.",
    options: [
      { value: "off", label: "Color only" },
      { value: "on", label: "Color + glyph" },
    ],
    default: "on", // glyphs on by default so states do not rely on color alone
  },
  {
    key: "take-number",
    group: "Take rows",
    label: "Take numbers",
    description: "Whether each take shows a number. Hidden keeps rows clean, so takes read by their state and length. Show adds a take number if you like a fixed reference handle.",
    options: [
      { value: "hide", label: "Hidden" },
      { value: "show", label: "Show" },
    ],
    default: "hide",
  },
  {
    key: "badge-side",
    group: "Take rows",
    label: "Take state badge side",
    description: "Which side of the take row the state label (GOOD, ALT, SUP) sits on. Right keeps the take name and length leading. Left puts the state first.",
    options: [
      { value: "right", label: "Right" },
      { value: "left", label: "Left" },
    ],
    default: "right",
  },
  {
    key: "recording-tag",
    group: "Take rows",
    label: "Recording take label (experimental)",
    description:
      "How the take you're recording right now is labeled. REC at front shows a REC mark in place of the Good/Alt label and waits until recording stops to label it, so you decide Good or Alt after the take, not during. Good + REC chip shows the Good label now plus a separate REC chip.",
    options: [
      { value: "rec-front", label: "REC at front (label after)" },
      { value: "good-and-rec", label: "Good + REC chip" },
    ],
    default: "rec-front", // keep-status applies after capture finishes, not while recording
  },
  {
    key: "start-rec",
    group: "Behavior (experimental)",
    label: "Start Recording placement (experimental)",
    description:
      "Where the Start Recording button appears while a stream is coming in but you haven't hit record yet. Transport strip pins it next to the REC status. Segment Explorer overlay floats it over the take list. Viewport overlay centers it on the live video. Pick whichever you'll reach for fastest.",
    options: [
      { value: "transport", label: "Transport strip" },
      { value: "explorer", label: "Segment Explorer overlay" },
      { value: "viewport", label: "Viewport overlay" },
    ],
    default: "transport",
  },
  {
    key: "actionbar-keys",
    group: "Chrome",
    label: "Action bar hotkeys",
    description:
      "How the action bar shows each button's keyboard shortcut. Always prints a small key on every button so you learn them at a glance. On hover shows the key only when you point at a button, for a cleaner bar. Help overlay only hides them, and you hold ? to see all shortcuts.",
    options: [
      { value: "always", label: "Always" },
      { value: "hover", label: "On hover" },
      { value: "help", label: "Help overlay only" },
    ],
    default: "always", // keep hotkeys visible on action buttons by default for discoverability
  },
  {
    key: "audio-meter",
    group: "Viewport",
    label: "Audio level meter (experimental)",
    description:
      "Where the audio level meter sits during playback. On the video edge is a thin bar over the right side of the picture. Beside the video puts it in the gutter so it never covers the image. Hidden turns it off.",
    options: [
      { value: "overlay", label: "On the video edge" },
      { value: "beside", label: "Beside the video" },
      { value: "off", label: "Hidden" },
    ],
    default: "overlay",
  },
  {
    key: "live-monitor-source",
    group: "Viewport",
    label: "Live view source (experimental)",
    description:
      "What the live view shows while you record. Recorded video is exactly what's being saved, so you can trust it, but it runs about one keyframe interval plus a second behind OBS (about 2 to 3 seconds at a 1-second keyframe interval). The camera mirror can give you a smoother, lower-delay view for checking your framing and eye-line, but it's only a preview (it can look smooth even when the recording hiccups). Use the camera mirror to look at yourself live; switch to Recorded video to confirm what's actually captured. The mirror needs Virtual Camera started in OBS, and it shows whatever that camera carries, which is usually your composed OBS output rather than a bare camera feed. On Linux the mirror is captured by the app backend itself (the webview camera stack cannot read virtual cameras there); on Windows it uses the standard webview camera path.",
    options: [
      { value: "gop", label: "Recorded video (exact, 1 keyframe + 1 s behind)" },
      // Label makes no latency claim because mirror delay is not measured.
      { value: "virtual-camera", label: "Camera mirror" },
    ],
    default: "gop", // recorded GOP view by default; camera mirror is opt-in
  },
  {
    key: "anchor-controls",
    group: "Behavior (experimental)",
    label: "Anchor controls (experimental)",
    description:
      "How the control for where new takes land is shown. Hover to reveal shows an 'insert here' line in the gap between rows when you point there, the cleanest option. Always visible keeps small target pills on screen so the feature is obvious. Button after the take puts an anchor button at the end of each take row, shown on hover.",
    options: [
      { value: "hover", label: "Hover to reveal" },
      { value: "visible", label: "Always visible" },
      { value: "after-time", label: "Button after the take" },
    ],
    default: "hover", // keep hover-reveal default; always-visible buttons remain an opt-in variant
  },
];

function loadStored(): Record<string, string> {
  try {
    const raw = typeof localStorage !== "undefined" && localStorage.getItem("rf-appearance");
    if (raw) return JSON.parse(raw);
  } catch {
    /* ignore */
  }
  return {};
}

/**
 * Custom theme tokens: when the `style` axis is "custom", these user-chosen hex values
 * override the semantic tokens inline on <html>. Canonical take-state, tag, and alert colors
 * are excluded so functional color meaning stays consistent across styles. Defaults seed
 * from the forge-dark palette.
 */
export interface CustomToken { key: string; label: string; default: string }
export const CUSTOM_TOKENS: CustomToken[] = [
  { key: "accent", label: "Accent", default: "#f97316" },
  { key: "accent-contrast", label: "Accent text", default: "#ffffff" },
  { key: "surface", label: "Background", default: "#0a0a10" },
  { key: "surface-raised", label: "Raised surface", default: "#0f0f18" },
  { key: "surface-inset", label: "Inset surface", default: "#1a1a28" },
  { key: "border", label: "Border", default: "#2a2a3a" },
  { key: "text-primary", label: "Text", default: "#e8e8f0" },
  { key: "text-secondary", label: "Secondary text", default: "#8a8a9a" },
];

function loadCustom(): Record<string, string> {
  try {
    const raw = typeof localStorage !== "undefined" && localStorage.getItem("rf-appearance-custom");
    if (raw) return JSON.parse(raw);
  } catch { /* ignore */ }
  return {};
}

/** #rrggbb + alpha → rgba() string (for accent-soft / accent-border derivations). */
function hexAlpha(hex: string, a: number): string {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return hex;
  const n = parseInt(m[1], 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
}

const [selections, setSelections] = createSignal<Record<string, string>>(loadStored());
const [customTokens, setCustomTokensRaw] = createSignal<Record<string, string>>(loadCustom());

export function customToken(key: string): string {
  return customTokens()[key] ?? CUSTOM_TOKENS.find((t) => t.key === key)?.default ?? "";
}
export function setCustomToken(key: string, value: string) {
  setCustomTokensRaw((s) => ({ ...s, [key]: value }));
}
export function resetCustomTokens() {
  setCustomTokensRaw({});
}

const CUSTOM_INLINE_VARS = [
  "--token-accent", "--token-accent-hover", "--token-accent-contrast",
  "--token-accent-soft", "--token-accent-border", "--token-surface",
  "--token-surface-raised", "--token-surface-inset", "--token-surface-overlay",
  "--token-border", "--token-text-primary", "--token-text-secondary",
];

createRoot(() => {
  createEffect(() => {
    const s = selections();
    for (const a of VARIANT_AXES) {
      document.documentElement.setAttribute(`data-${a.key}`, s[a.key] ?? a.default);
    }
    try {
      localStorage.setItem("rf-appearance", JSON.stringify(s));
    } catch {
      /* ignore (private mode) */
    }
  });

  // Custom style → push the user's token values as inline CSS vars (they outrank the
  // [data-style] blocks); any other style → clear them so the stylesheet takes over.
  createEffect(() => {
    const style = selections()["style"] ?? "forge";
    const root = document.documentElement;
    if (style === "custom") {
      const ct = customTokens();
      const v = (k: string) => ct[k] ?? CUSTOM_TOKENS.find((t) => t.key === k)!.default;
      const accent = v("accent");
      root.style.setProperty("--token-accent", accent);
      root.style.setProperty("--token-accent-hover", accent);
      root.style.setProperty("--token-accent-contrast", v("accent-contrast"));
      root.style.setProperty("--token-accent-soft", hexAlpha(accent, 0.14));
      root.style.setProperty("--token-accent-border", hexAlpha(accent, 0.4));
      root.style.setProperty("--token-surface", v("surface"));
      root.style.setProperty("--token-surface-raised", v("surface-raised"));
      root.style.setProperty("--token-surface-inset", v("surface-inset"));
      root.style.setProperty("--token-surface-overlay", v("surface-inset"));
      root.style.setProperty("--token-border", v("border"));
      root.style.setProperty("--token-text-primary", v("text-primary"));
      root.style.setProperty("--token-text-secondary", v("text-secondary"));
      try { localStorage.setItem("rf-appearance-custom", JSON.stringify(ct)); } catch { /* ignore */ }
    } else {
      for (const p of CUSTOM_INLINE_VARS) root.style.removeProperty(p);
    }
  });
});

export { customTokens };

/** Current value for an axis (reactive). */
export function variant(key: string): string {
  return selections()[key] ?? VARIANT_AXES.find((a) => a.key === key)?.default ?? "";
}

/** Set an axis value (persists + re-applies the data attribute). */
export function setVariant(key: string, value: string) {
  setSelections((s) => ({ ...s, [key]: value }));
}

export { selections as appearance };
