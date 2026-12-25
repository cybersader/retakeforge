import type { LibraryReason, LibraryProblem } from "../types/save";

/** Every host without Replay answers "not_pilot". That is not a problem to explain to anyone. */
export function libraryProblem(reason: LibraryReason): LibraryProblem | undefined {
  return reason === "not_pilot" ? undefined : reason;
}

/** Fits the playback controls. It can appear on a shared TV, so it never names a folder. */
export const saveOffLabel: Record<LibraryProblem, string> = {
  platform_unsupported: "Save does not work on this system",
  library_temporary: "Save is off: the clip folder is temporary",
  library_linked: "Save is off: the clip folder is a link",
  library_synced: "Save is off: the clip folder may be uploaded",
  library_in_use: "Save is off: another Replay is using it",
  library_unconfigured: "Save is off: no clip folder found",
  library_invalid: "Save is off: the clip folder won't open",
};

const choose = "Set RETAKEFORGE_DVR_LIBRARY_DIR to a folder on a permanent drive, then restart Replay.";

/** Shown next to the setup controls once the display is confirmed private. */
export const libraryProblemMessage: Record<LibraryProblem, string> = {
  platform_unsupported:
    "Saving clips and reviewing saved clips do not work on this system. They need Linux, Windows or macOS.",
  library_temporary:
    `Clips cannot be saved because the clip folder is inside a temporary folder that may be erased. ${choose}`,
  library_linked:
    `Clips cannot be saved because the path to the clip folder contains a link. ${choose}`,
  library_synced:
    `Clips cannot be saved because the clip folder is inside a folder that OneDrive, iCloud or a similar service may upload. Set RETAKEFORGE_DVR_LIBRARY_DIR to a folder that stays on this computer, then restart Replay.`,
  library_in_use:
    "Clips cannot be saved because another copy of RetakeForge Replay is using the clip folder. Close it, then restart Replay.",
  library_unconfigured:
    `Clips cannot be saved because your user data folder was not found. ${choose}`,
  library_invalid:
    "Clips cannot be saved because the clip folder could not be opened. Check that retakeforge/dvr-library in your user data folder, or the folder in RETAKEFORGE_DVR_LIBRARY_DIR, is on a permanent drive and open only to your account. Then restart Replay.",
};
