import { MAX_GOPS, type FrameSpanDto } from "../types/takeThumb";

const DEFAULT_GOP_MS = 500;

export type SimFrameRenderer = (
  takeId: string,
  gop: number,
  startMs: number,
  durationMs: number,
  width: number,
  height: number,
) => string;

export function defaultRenderSimFrame(
  takeId: string,
  gop: number,
  startMs: number,
  durationMs: number,
  width: number,
  height: number,
): string {
  if (typeof document !== "undefined") {
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (ctx) {
      let seed = 0;
      for (let i = 0; i < takeId.length; i++) {
        seed = (seed * 31 + takeId.charCodeAt(i)) >>> 0;
      }
      const hue = (seed * 37 + gop * 19) % 360;
      const ratio = durationMs > 0 ? Math.min(1, startMs / durationMs) : 0;
      const grad = ctx.createLinearGradient(0, 0, width, height);
      grad.addColorStop(0, `hsl(${hue}, 38%, 18%)`);
      grad.addColorStop(1, `hsl(${(hue + 48) % 360}, 44%, 28%)`);
      ctx.fillStyle = grad;
      ctx.fillRect(0, 0, width, height);

      const cx = Math.round(width * (0.16 + 0.68 * ratio));
      const cy = Math.round(height * (0.58 - 0.24 * Math.sin(ratio * Math.PI)));
      ctx.fillStyle = `hsl(${(hue + 140) % 360}, 70%, 62%)`;
      ctx.beginPath();
      ctx.arc(cx, cy, Math.max(8, Math.round(height * 0.14)), 0, Math.PI * 2);
      ctx.fill();

      ctx.fillStyle = "rgba(255,255,255,0.82)";
      ctx.font = `600 ${Math.max(10, Math.round(height * 0.11))}px sans-serif`;
      ctx.fillText(`G${gop} ${(startMs / 1000).toFixed(1)}s`, 10, Math.round(height * 0.2));

      const dataUrl = canvas.toDataURL("image/jpeg", 0.78);
      const comma = dataUrl.indexOf(",");
      if (comma >= 0) return dataUrl.slice(comma + 1);
    }
  }
  const raw = new Uint8Array(24);
  raw[0] = 0xff;
  raw[1] = 0xd8;
  for (let i = 2; i < 22; i++) {
    raw[i] = (takeId.charCodeAt(i % takeId.length) + gop * 13 + width + i * 7) & 0xff;
  }
  raw[22] = 0xff;
  raw[23] = 0xd9;
  let binary = "";
  for (let i = 0; i < raw.length; i++) binary += String.fromCharCode(raw[i]);
  return btoa(binary);
}

export function buildSimFrames(durationMs: number, gopMs = DEFAULT_GOP_MS): FrameSpanDto[] {
  if (!Number.isFinite(durationMs) || durationMs <= 0) return [];
  const totalMs = Math.max(1, Math.round(durationMs));
  const stepMs =
    totalMs <= MAX_GOPS * gopMs ? gopMs : Math.ceil(totalMs / MAX_GOPS);
  const frames: FrameSpanDto[] = [];
  let cursor = 0;
  let gop = 0;
  while (cursor < totalMs && gop < MAX_GOPS) {
    const next = Math.min(totalMs, cursor + stepMs);
    frames.push({ gop, start_ms: cursor, end_ms: next });
    cursor = next;
    gop++;
  }
  return frames;
}
