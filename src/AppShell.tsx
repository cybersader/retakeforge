/**
 * AppShell — Inner shell that renders within providers.
 *
 * Separated from App.tsx so it can access useAppState() context
 * for modal open/close signals.
 */

import { Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { ZoneManager } from "./layout/ZoneManager";
import { StatusStrip } from "./components/modules/StatusStrip";
import { MenuBar } from "./components/chrome/MenuBar";
import { ExportModal } from "./components/modals/ExportModal";
import { SettingsModal } from "./components/modals/SettingsModal";
import { HelpOverlay } from "./components/overlays/HelpOverlay";
import { OBSWarningBanner } from "./components/overlays/OBSWarningBanner";
import { OnboardingWelcome } from "./components/overlays/OnboardingWelcome";
import { LayoutHealthCheck } from "./layout/LayoutHealthCheck";
import { useAppState } from "./context/AppStateProvider";
import type { AppSettings } from "./types";

export function AppShell() {
  const app = useAppState();

  const showOnboarding = () => !app.appSettings().onboarding_complete;

  function dismissOnboarding() {
    const current = app.appSettings();
    invoke<AppSettings>("update_settings", {
      settings: { ...current, onboarding_complete: true },
    }).catch(() => {});
  }

  return (
    <>
      <div class="flex flex-col h-screen bg-surface text-text-primary font-sans antialiased select-none">
        {/* App Chrome — top bar */}
        <div class="flex items-center h-8 bg-surface border-b border-border px-2 gap-1 shrink-0">
          <MenuBar />
          <div class="flex-1" />
          <StatusStrip />
        </div>

        {/* OBS Warning Banner */}
        <OBSWarningBanner />

        {/* The Forge — zone-based layout */}
        <ZoneManager />
      </div>

      {/* Modals (portaled above everything) */}
      <ExportModal
        open={app.showExportModal()}
        onClose={() => app.setShowExportModal(false)}
      />
      <SettingsModal
        open={app.showSettings()}
        onClose={() => app.setShowSettings(false)}
      />

      {/* Feedback toast — top-right, auto-fades */}
      <Show when={app.flashing()}>
        <div
          class="fixed top-10 right-3 z-50
            bg-surface border border-border rounded-lg px-3 py-1.5 text-xs text-text-primary shadow-lg
            pointer-events-none animate-fade-toast"
        >
          {app.feedback()}
        </div>
      </Show>

      {/* Help overlay (hold ? or F1) */}
      <HelpOverlay />
      <LayoutHealthCheck />

      {/* First-run onboarding */}
      <Show when={showOnboarding()}>
        <OnboardingWelcome onDismiss={dismissOnboarding} />
      </Show>
    </>
  );
}
