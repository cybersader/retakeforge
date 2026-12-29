// The docs Docker build has only docs-site/. Keep this table independent of the
// app and compare it with resolveDelayRemoteKey in the repository tests.
type Binding = {
  action: string;
  keys: string[];
  codes: string[];
  shifted?: string;
};

export const bindings: Binding[] = [
  { action: 'Play / pause', keys: ['MediaPlayPause'], codes: ['MediaPlayPause'] },
  { action: 'Play', keys: ['MediaPlay'], codes: ['MediaPlay'] },
  { action: 'Pause', keys: ['MediaPause'], codes: ['MediaPause'] },
  { action: 'Play / pause', keys: [' ', 'Enter'], codes: ['Space', 'Enter', 'NumpadEnter'] },
  { action: 'Jump back 10 seconds', keys: ['MediaRewind'], codes: ['MediaRewind', 'KeyJ'] },
  { action: 'Scrub back 1 second', shifted: 'Scrub back 5 seconds', keys: ['ArrowLeft'], codes: [] },
  { action: 'Scrub forward 1 second', shifted: 'Scrub forward 5 seconds', keys: ['ArrowRight'], codes: [] },
  { action: 'Choose part of clip to save (or open Frames when Save always keeps the last 6 seconds)', keys: ['ArrowUp'], codes: [] },
  { action: 'Go to Save (or close Frames when Save always keeps the last 6 seconds)', keys: ['ArrowDown'], codes: [] },
  { action: 'Cycle speed: 1x → 0.5x → 0.25x → 1x', keys: ['MediaFastForward'], codes: ['MediaFastForward', 'KeyV'] },
  { action: 'Return to Live Delay', keys: ['End'], codes: [] },
  { action: 'Back: leave Look-Back, hide the controls, or open the menu', keys: ['Escape', 'BrowserBack', 'GoBack', 'Backspace'], codes: ['BrowserBack'] },
  { action: 'Jump to oldest buffered frame', keys: ['Home'], codes: [] },
  { action: 'One-button Save', keys: ['MediaRecord', 'F13'], codes: ['MediaRecord', 'KeyS', 'F13'] },
];

export const globalShortcutBindings: Binding[] = [
  { action: 'Play / pause when unfocused (Stage 2A-1)', keys: ['F14'], codes: ['F14'] },
  { action: 'Jump back 10 seconds when unfocused (Stage 2A-1)', keys: ['F15'], codes: ['F15'] },
  { action: 'Cycle speed when unfocused (Stage 2A-1)', keys: ['F16'], codes: ['F16'] },
];

// Simulate a focused playback surface, not an editable field, button or dialog.
export function matchRemoteKey(event: KeyboardEvent) {
  if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey) return null;
  const binding = bindings.find(row => row.keys.includes(event.key) || row.codes.includes(event.code));
  if (!binding) return null;
  return event.shiftKey && binding.shifted ? binding.shifted : binding.action;
}

export function matchGlobalShortcutKey(event: KeyboardEvent) {
  if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey) return null;
  const binding = globalShortcutBindings.find(row => row.keys.includes(event.key) || row.codes.includes(event.code));
  return binding ? binding.action : null;
}
