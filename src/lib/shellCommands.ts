import type { Command } from "./commands";

/** Registry entries for shell-level discovery actions that do not belong to a mode. */
export function shellUtilityCommands(actions: {
  openHelp: () => void;
  toggleModuleLabels: () => void;
}): Command[] {
  return [
    {
      id: "app.help",
      title: "Keyboard shortcuts",
      group: "Global",
      keys: ["?", "f1"],
      run: actions.openHelp,
    },
    {
      id: "view.module-labels.toggle",
      title: "Toggle module names",
      group: "View",
      keys: [],
      run: actions.toggleModuleLabels,
    },
  ];
}
