/**
 * makeDrag: shared pointer-drag helper routing drag interactions through Pointer Events
 * with capture, a movement threshold (preserving clicks), and Escape cancellation.
 *
 * Usage: `<div onPointerDown={makeDrag({ onMove, onEnd })} />`
 *  - Ignores non-primary buttons.
 *  - `onStart` fires once the pointer moves `threshold` px (default 4); releasing before
 *    that behaves as a normal click.
 *  - `onEnd(state, cancelled)` always fires after `onStart` (`cancelled` on Esc/pointercancel).
 */
export interface DragState {
  startX: number;
  startY: number;
  x: number;
  y: number;
  dx: number;
  dy: number;
}

export interface DragOpts {
  onStart?: (s: DragState) => void;
  onMove: (s: DragState) => void;
  onEnd: (s: DragState, cancelled: boolean) => void;
  threshold?: number;
}

export function makeDrag(opts: DragOpts): (e: PointerEvent) => void {
  return (e: PointerEvent) => {
    if (e.button !== 0) return;
    const el = e.currentTarget as HTMLElement;
    const threshold = opts.threshold ?? 4;
    const state: DragState = { startX: e.clientX, startY: e.clientY, x: e.clientX, y: e.clientY, dx: 0, dy: 0 };
    let started = false;

    const update = (ev: PointerEvent) => {
      state.x = ev.clientX;
      state.y = ev.clientY;
      state.dx = ev.clientX - state.startX;
      state.dy = ev.clientY - state.startY;
    };

    const finish = (cancelled: boolean) => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKey, true);
      try {
        el.releasePointerCapture(e.pointerId);
      } catch {
        /* already released */
      }
      if (started) opts.onEnd(state, cancelled);
    };

    const onMove = (ev: PointerEvent) => {
      update(ev);
      if (!started) {
        if (Math.hypot(state.dx, state.dy) < threshold) return;
        started = true;
        // Capture only once a drag exceeds the threshold: capturing on pointerdown redirects
        // click events to the outer container and blocks nested buttons (like take-row play).
        try { el.setPointerCapture(e.pointerId); } catch { /* capture unsupported */ }
        opts.onStart?.(state);
      }
      opts.onMove(state);
    };
    const onUp = () => finish(false);
    const onCancel = () => finish(true);
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && started) {
        ev.stopPropagation();
        finish(true);
      }
    };

    // Pointer capture is deferred to onStart so plain clicks never capture.
    // Attach and remove listeners on window (not el): pointer-capture events bubble to
    // window, avoiding stranded drags or leaked element listeners.
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKey, true);
  };
}
