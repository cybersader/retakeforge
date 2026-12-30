/**
 * <Icon> wraps lucide-solid so components reference icons by name rather than hardcoded
 * glyphs, keeping icon library swaps in one file while remaining tree-shakeable.
 *
 * Sizing defaults to 1em to inherit context text size; pass `size` (px) to override.
 * Color inherits `currentColor`.
 */
import type { JSX } from "solid-js";
import { Dynamic } from "solid-js/web";
import {
  Play,
  Pause,
  RotateCcw,
  RotateCw,
  Square,
  Settings,
  Undo2,
  Redo2,
  Plus,
  X,
  Check,
  Flag,
  Star,
  Pencil,
  Crosshair,
  ChevronUp,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronsLeftRight,
  GripVertical,
  Download,
  Upload,
  Circle,
  Scissors,
  Tag,
  Archive,
  FolderOpen,
  Film,
  Mic,
  Volume2,
  RefreshCw,
  Trash2,
  Eye,
  EyeOff,
  Copy,
  ArrowUpRight,
  Clock,
  Bookmark,
  HardDrive,
  Maximize2,
  Ellipsis,
  TriangleAlert,
  ArrowLeftRight,
  Ban,
} from "lucide-solid";

const ICONS = {
  play: Play,
  pause: Pause,
  replay: RotateCcw,
  "rotate-cw": RotateCw,
  stop: Square,
  settings: Settings,
  undo: Undo2,
  redo: Redo2,
  plus: Plus,
  x: X,
  check: Check,
  flag: Flag,
  star: Star,
  pencil: Pencil,
  anchor: Crosshair,
  "chevron-up": ChevronUp,
  "chevron-down": ChevronDown,
  "chevron-left": ChevronLeft,
  "frame-step": ChevronsLeftRight,
  "chevron-right": ChevronRight,
  grip: GripVertical,
  download: Download,
  upload: Upload,
  record: Circle,
  cut: Scissors,
  tag: Tag,
  folder: FolderOpen,
  archive: Archive,
  film: Film,
  mic: Mic,
  volume: Volume2,
  refresh: RefreshCw,
  trash: Trash2,
  eye: Eye,
  "eye-off": EyeOff,
  copy: Copy,
  export: ArrowUpRight,
  clock: Clock,
  bookmark: Bookmark,
  drive: HardDrive,
  maximize: Maximize2,
  more: Ellipsis,
  alert: TriangleAlert,
  swap: ArrowLeftRight,
  ban: Ban,
} as const;

export type IconName = keyof typeof ICONS;

export function Icon(props: { name: IconName; size?: number; class?: string; strokeWidth?: number }): JSX.Element {
  return (
    <Dynamic
      component={ICONS[props.name]}
      size={props.size ?? "1em"}
      stroke-width={props.strokeWidth ?? 2}
      class={"inline-block shrink-0 align-[-0.125em] " + (props.class ?? "")}
      aria-hidden="true"
    />
  );
}
