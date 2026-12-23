/**
 * PlaceholderModule: colored box with label used as a stand-in for unimplemented modules.
 */

import type { JSX } from "solid-js";

export interface PlaceholderModuleProps {
  name: string;
  color: string;
}

export function PlaceholderModule(props: PlaceholderModuleProps): JSX.Element {
  return (
    <div
      class="flex items-center justify-center h-full w-full"
      style={{ background: props.color, opacity: 0.08 }}
    >
      <span class="text-text-secondary text-sm font-medium select-none">
        {props.name}
      </span>
    </div>
  );
}
