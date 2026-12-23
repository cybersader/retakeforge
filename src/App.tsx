/**
 * App.tsx — The Forge shell.
 *
 * Wraps the entire app in AppStateProvider + LayoutProvider,
 * renders app chrome (menu bar + status strip), OBS warning banner,
 * zone manager, and modal/overlay layers.
 */

import { AppStateProvider } from "./context/AppStateProvider";
import { LayoutProvider } from "./context/LayoutProvider";
import { AppShell } from "./AppShell";

export default function App() {
  return (
    <AppStateProvider>
      <LayoutProvider>
        <AppShell />
      </LayoutProvider>
    </AppStateProvider>
  );
}
