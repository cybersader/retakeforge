import { createSignal, Show } from "solid-js";
import { Icon } from "./Icon";

/**
 * EditableName provides inline renaming: displays the name with a pencil affordance on
 * hover; clicking either opens an embedded input. Enter or blur commits non-empty changes;
 * Esc cancels.
 *
 * Reusable across workspace, project, segment, and take names. Controlled via `value` and
 * `onRename`, with stopPropagation so editing inside a clickable card does not trigger it.
 */
export function EditableName(props: {
  value: string;
  onRename: (name: string) => void;
  /** classes for the display text (font/size/color). */
  class?: string;
  /** classes for the input (sizing) — inherits the darker embedded look. */
  inputClass?: string;
  placeholder?: string;
  title?: string;
}) {
  const [editing, setEditing] = createSignal(false);
  let inputEl: HTMLInputElement | undefined;

  const start = (e?: Event) => {
    e?.stopPropagation();
    e?.preventDefault();
    setEditing(true);
    queueMicrotask(() => {
      inputEl?.focus();
      inputEl?.select();
    });
  };
  const commit = () => {
    const v = inputEl?.value.trim();
    if (v && v !== props.value) props.onRename(v);
    setEditing(false);
  };

  return (
    <Show
      when={editing()}
      fallback={
        <span class={"group/edit inline-flex min-w-0 items-center gap-2 " + (props.class ?? "")}>
          <span class="truncate">{props.value}</span>
          {/* Use gap-2 and a crisp icon so the pencil affordance stays clearly separated from the name. */}
          <button
            type="button"
            title={props.title ?? "Rename"}
            onClick={start}
            class="flex shrink-0 items-center text-text-secondary opacity-0 transition-opacity hover:text-accent group-hover/edit:opacity-100 focus-visible:opacity-100 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
          >
            <Icon name="pencil" size={11} />
          </button>
        </span>
      }
    >
      <input
        ref={inputEl}
        value={props.value}
        placeholder={props.placeholder}
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          e.stopPropagation();
          if (e.key === "Enter") commit();
          else if (e.key === "Escape") setEditing(false);
        }}
        onBlur={commit}
        class={
          "min-w-0 rounded border border-accent bg-surface-overlay px-1.5 py-0.5 text-text-primary outline-none " +
          (props.inputClass ?? "")
        }
      />
    </Show>
  );
}
