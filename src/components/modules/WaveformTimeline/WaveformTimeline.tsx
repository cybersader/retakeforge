/**
 * WaveformTimeline: procedural waveform visualization module.
 *
 * Renders a waveform using <canvas>. Accepts an optional `data` prop
 * (Float32Array) and generates procedural bars when null.
 *
 * Variants:
 * - full: canvas with waveform bars and "Waveform Timeline" label
 * - compact: thin strip with mini bars
 * - hidden: null
 */

import { Switch, Match, createSignal, createEffect, onMount, onCleanup } from "solid-js";
import type { JSX } from "solid-js";
import { useLayout } from "../../../context/LayoutProvider";

export interface WaveformTimelineProps {
  /** Real audio data. When null/undefined, generates fake waveform. */
  data?: Float32Array | null;
}

/** Generate a natural-looking fake waveform. */
function generateFakeWaveform(width: number): Float32Array {
  const data = new Float32Array(width);
  for (let i = 0; i < width; i++) {
    // Sine wave + noise for natural look
    data[i] = Math.sin(i * 0.05) * 0.3 + Math.random() * 0.4 + 0.1;
  }
  return data;
}

/** Get a CSS variable value from the document. */
function getCSSVar(name: string, fallback: string): string {
  if (typeof document === "undefined") return fallback;
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
}

/** Draw waveform bars onto a canvas context. */
function drawWaveform(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  data: Float32Array,
  barWidth: number,
  gap: number,
): void {
  ctx.clearRect(0, 0, width, height);

  // Background
  const bgColor = getCSSVar("--token-surface-inset", "#0f172a");
  ctx.fillStyle = bgColor;
  ctx.fillRect(0, 0, width, height);

  // Center line
  const borderColor = getCSSVar("--token-border", "#374151");
  ctx.strokeStyle = borderColor;
  ctx.lineWidth = 0.5;
  ctx.beginPath();
  ctx.moveTo(0, height / 2);
  ctx.lineTo(width, height / 2);
  ctx.stroke();

  // Waveform bars
  const accentColor = getCSSVar("--token-accent", "#60a5fa");
  ctx.fillStyle = accentColor;

  const step = barWidth + gap;
  const centerY = height / 2;
  const maxBarHeight = height * 0.8;

  for (let i = 0; i < data.length; i++) {
    const x = i * step;
    if (x > width) break;

    const amplitude = Math.max(0, Math.min(1, data[i]));
    const barHeight = amplitude * maxBarHeight;

    // Draw bar centered vertically
    ctx.fillRect(x, centerY - barHeight / 2, barWidth, barHeight);
  }
}

export function WaveformTimeline(props: WaveformTimelineProps): JSX.Element {
  const layout = useLayout();
  const variant = () => layout.moduleVariants()["waveform"] ?? "full";

  let fullCanvasRef: HTMLCanvasElement | undefined;
  let compactCanvasRef: HTMLCanvasElement | undefined;
  const [canvasWidth, setCanvasWidth] = createSignal(600);
  const [canvasHeight, setCanvasHeight] = createSignal(100);
  const [compactWidth, setCompactWidth] = createSignal(600);
  const [compactHeight, setCompactHeight] = createSignal(32);

  // Observe container resize for full canvas
  let fullResizeObserver: ResizeObserver | undefined;
  let compactResizeObserver: ResizeObserver | undefined;

  function setupFullCanvas(canvas: HTMLCanvasElement) {
    fullCanvasRef = canvas;
    const parent = canvas.parentElement;
    if (!parent) return;

    fullResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const { width, height } = entry.contentRect;
        setCanvasWidth(Math.floor(width));
        // Reserve 24px for the label
        setCanvasHeight(Math.max(20, Math.floor(height) - 24));
      }
    });
    fullResizeObserver.observe(parent);
  }

  function setupCompactCanvas(canvas: HTMLCanvasElement) {
    compactCanvasRef = canvas;
    const parent = canvas.parentElement;
    if (!parent) return;

    compactResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const { width, height } = entry.contentRect;
        setCompactWidth(Math.floor(width));
        setCompactHeight(Math.max(12, Math.floor(height)));
      }
    });
    compactResizeObserver.observe(parent);
  }

  // Redraw full canvas when size or data changes
  createEffect(() => {
    const canvas = fullCanvasRef;
    if (!canvas) return;

    const w = canvasWidth();
    const h = canvasHeight();
    canvas.width = w;
    canvas.height = h;

    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const barWidth = 2;
    const gap = 1;
    const step = barWidth + gap;
    const barCount = Math.floor(w / step);

    const waveData = props.data ?? generateFakeWaveform(barCount);
    drawWaveform(ctx, w, h, waveData, barWidth, gap);
  });

  // Redraw compact canvas
  createEffect(() => {
    const canvas = compactCanvasRef;
    if (!canvas) return;

    const w = compactWidth();
    const h = compactHeight();
    canvas.width = w;
    canvas.height = h;

    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const barWidth = 1;
    const gap = 1;
    const step = barWidth + gap;
    const barCount = Math.floor(w / step);

    const waveData = props.data ?? generateFakeWaveform(barCount);
    drawWaveform(ctx, w, h, waveData, barWidth, gap);
  });

  onCleanup(() => {
    fullResizeObserver?.disconnect();
    compactResizeObserver?.disconnect();
  });

  return (
    <Switch>
      <Match when={variant() === "hidden"}>
        {null}
      </Match>

      <Match when={variant() === "compact"}>
        <div class="flex items-center h-full w-full overflow-hidden">
          <div class="w-full h-full" ref={(el: HTMLDivElement) => {
            // Find or wait for canvas child
            onMount(() => {
              const canvas = el.querySelector("canvas");
              if (canvas) setupCompactCanvas(canvas as HTMLCanvasElement);
            });
          }}>
            <canvas
              class="block w-full h-full"
              ref={(el) => setupCompactCanvas(el)}
            />
          </div>
        </div>
      </Match>

      <Match when={variant() === "full" || variant() === "overlay"}>
        <div class="flex flex-col h-full w-full overflow-hidden">
          <div class="flex items-center px-2 py-1 shrink-0">
            <span class="text-[10px] font-medium text-text-secondary uppercase tracking-wider">
              Waveform Timeline
            </span>
          </div>
          <div class="flex-1 min-h-0 px-1 pb-1">
            <canvas
              class="block w-full h-full rounded"
              ref={(el) => setupFullCanvas(el)}
            />
          </div>
        </div>
      </Match>
    </Switch>
  );
}
