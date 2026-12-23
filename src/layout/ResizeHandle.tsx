/**
 * ResizeHandle — Draggable border between zones.
 *
 * 6px wide/tall hit area. Accent color on hover.
 * Uses document-level mouse listeners so dragging works even when cursor leaves the handle.
 */

import { onCleanup } from "solid-js";
import type { JSX } from "solid-js";
import { useLayout } from "../context/LayoutProvider";

export interface ResizeHandleProps {
  /** Drag axis: vertical = left/right columns, horizontal = top/bottom rows */
  axis: "vertical" | "horizontal";
  /** Called with pixel delta on each mousemove during drag */
  onDrag: (delta: number) => void;
}

export function ResizeHandle(props: ResizeHandleProps): JSX.Element {
  const layout = useLayout();
  let isDragging = false;
  let lastPos = 0;

  function handleMouseDown(e: MouseEvent) {
    e.preventDefault();
    isDragging = true;
    lastPos = props.axis === "vertical" ? e.clientX : e.clientY;
    layout.setIsDragging(true);
    document.addEventListener("mousemove", handleMouseMove);
    document.addEventListener("mouseup", handleMouseUp);
  }

  function handleMouseMove(e: MouseEvent) {
    if (!isDragging) return;
    const currentPos = props.axis === "vertical" ? e.clientX : e.clientY;
    const delta = currentPos - lastPos;
    lastPos = currentPos;
    if (delta !== 0) {
      props.onDrag(delta);
    }
  }

  function handleMouseUp() {
    isDragging = false;
    layout.setIsDragging(false);
    document.removeEventListener("mousemove", handleMouseMove);
    document.removeEventListener("mouseup", handleMouseUp);
  }

  onCleanup(() => {
    document.removeEventListener("mousemove", handleMouseMove);
    document.removeEventListener("mouseup", handleMouseUp);
  });

  const isVertical = () => props.axis === "vertical";

  return (
    <div
      class="flex-shrink-0 bg-border hover:bg-accent transition-colors duration-150 relative flex items-center justify-center group"
      style={{
        width: isVertical() ? "6px" : "100%",
        height: isVertical() ? "100%" : "6px",
        cursor: isVertical() ? "col-resize" : "row-resize",
        "min-width": isVertical() ? "6px" : undefined,
        "min-height": isVertical() ? undefined : "6px",
      }}
      onMouseDown={handleMouseDown}
      role="separator"
      aria-orientation={isVertical() ? "vertical" : "horizontal"}
      data-resize-handle
    >
      {/* Visual grip indicator */}
      <div
        class="rounded-full opacity-30 group-hover:opacity-60 transition-opacity"
        style={{
          width: isVertical() ? "2px" : "40px",
          height: isVertical() ? "40px" : "2px",
          background: "var(--token-text-secondary)",
        }}
      />
    </div>
  );
}
