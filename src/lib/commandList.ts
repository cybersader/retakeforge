/**
 * Pure list operations over registered commands (no Solid, no JSX — unit-testable).
 *
 * One command id can be registered more than once while ownership moves between providers.
 * The canonical handler is always the LAST registration. Capability metadata is folded
 * independently: an omitted `globalEligible` inherits the previous value, while an explicit
 * `false` blocks global dispatch and must never expose an older eligible handler.
 */

/** Minimum shape these operations need; `Command` (lib/commands) satisfies it. */
export interface ListedCommand {
  id: string;
  globalEligible?: boolean;
}

function withInheritedEligibility<T extends ListedCommand>(prior: T | undefined, next: T): T {
  if (next.globalEligible !== undefined || prior?.globalEligible === undefined) return next;
  return { ...next, globalEligible: prior.globalEligible };
}

/** Resolve one id to its canonical last handler plus inherited capability metadata. */
export function resolveCommand<T extends ListedCommand>(cmds: readonly T[], id: string): T | undefined {
  let resolved: T | undefined;
  for (const command of cmds) {
    if (command.id === id) resolved = withInheritedEligibility(resolved, command);
  }
  return resolved;
}

/**
 * Collapse repeated registrations into the rows Settings shows.
 *
 * Row order remains the first-registration order for a stable settings list. Each row's
 * behavior/title/default keys come from the last registration; only omitted eligibility is
 * inherited. Explicit `globalEligible: false` remains false.
 */
export function dedupeCommands<T extends ListedCommand>(cmds: readonly T[]): T[] {
  const byId = new Map<string, T>();
  for (const command of cmds) {
    byId.set(command.id, withInheritedEligibility(byId.get(command.id), command));
  }
  return [...byId.values()];
}
