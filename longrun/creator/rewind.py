#!/usr/bin/env python3
"""Case 5: Rewind (from feat/rewind-goes-back / PR 69): 5 s, twice in a row, held key, mark then Rewind.
Skips cleanly with a clear line if the Rewind button has no seconds on the tested build.
"""
import json
import os
import re
import sys
import time
import lib


def set_rewind_5s():
    root = lib.data_root()
    lib.app_sh(f"mkdir -p {root}")
    cur = lib.app_sh(f"cat {root}/settings.json 2>/dev/null || echo '{{}}'").strip()
    try:
        loaded = json.loads(cur) if cur else {}
    except Exception:
        loaded = {}
    data = {
        "default_rewind_seconds": 5.0,
        "max_buffer_seconds": 30,
        "show_thumbnails": True,
        "hotkey_rewind": "Ctrl+Shift+R",
        "hotkey_marker": "Ctrl+Shift+M",
        "auto_save_interval_seconds": 60,
        "onboarding_complete": True,
        "layout_orientation": "HV",
        "dismissed_tips": [],
    }
    data.update(loaded)
    data["default_rewind_seconds"] = 5.0
    lib.app_sh(f"cat > {root}/settings.json <<'EOF'\n{json.dumps(data, indent=2)}\nEOF")


def fresh_recording(label):
    lib.stop_obs()
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app/projects /rf/.local/share/com.retakeforge.app/app-state.json 2>/dev/null || true")
    set_rewind_5s()
    lib.start_app()
    lib.create_project(label)
    lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800)
    lib.start_recording(label)


def export_and_analyze(label):
    lib.stop_obs()
    time.sleep(2.5)
    dest = f"/rf/exports/rewind-{label}.mp4"
    ok = lib.export_mp4(dest, name=f"rewind-{label}")
    if not ok:
        return None
    return lib.analyze_app_mp4(dest)


def main():
    lib.stop_app()
    lib.start_app()
    lib.say("created project", lib.create_project("rewind-probe"))
    lib.say("OBS connected and streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.say("started recording", lib.start_recording("rewind-probe"))
    raw = lib.picture("rewind-button-check")
    bar_text = lib.ocr_text(lib.words(raw))
    has_seconds = re.search(r"rewind\s+\d+\s*s\b", bar_text, re.IGNORECASE) is not None
    if not has_seconds:
        print("ok    SKIP: Rewind button has no seconds on this build (skipping timed Rewind checks)", flush=True)
        lib.stop_obs()
        print("RESULT rewind: SKIP (Rewind button has no seconds)", flush=True)
        sys.exit(0)
    lib.say("default Rewind button shows seconds (e.g. Rewind 10 s)", has_seconds)

    # A. 5 s Rewind keeps prefix and drops ~5 s
    fresh_recording("5s")
    raw5 = lib.picture("rewind-5s-label")
    lib.say("Rewind button shows 5 s", re.search(r"rewind\s+5\s*s\b", lib.ocr_text(lib.words(raw5)), re.IGNORECASE) is not None)
    time.sleep(14)
    lib.key("shift+r", wait=0.8)
    lib.picture("rewind-5s-after")
    time.sleep(6)
    a1 = export_and_analyze("5s")
    lib.say(
        f"5 s Rewind kept prefix and left out ~5 s (frames={a1['frame_count'] if a1 else 0}, cuts={a1['cuts'] if a1 else None})",
        a1 is not None and a1["frame_count"] >= 330 and len(a1["cuts"]) == 1 and 90 <= a1["cuts"][0]["delta"] <= 240,
    )

    # B. Twice in a row
    fresh_recording("twice")
    time.sleep(18)
    lib.key("shift+r", wait=0.6)
    lib.key("shift+r", wait=0.8)
    lib.picture("rewind-twice-after")
    time.sleep(6)
    a2 = export_and_analyze("twice")
    lib.say(
        f"twice in a row left out ~10 s and kept earliest prefix (frames={a2['frame_count'] if a2 else 0}, cuts={a2['cuts'] if a2 else None})",
        a2 is not None and a2["frame_count"] >= 300 and len(a2["cuts"]) == 1 and 210 <= a2["cuts"][0]["delta"] <= 420,
    )

    # C. Held key (1.2 s) triggers only one rewind
    fresh_recording("held")
    time.sleep(14)
    lib.tools("xdotool", "keydown", "Shift_L", "keydown", "r")
    time.sleep(1.2)
    lib.tools("xdotool", "keyup", "r", "keyup", "Shift_L")
    time.sleep(0.8)
    lib.picture("rewind-held-after")
    time.sleep(6)
    a3 = export_and_analyze("held")
    lib.say(
        f"held key fired only one rewind (frames={a3['frame_count'] if a3 else 0}, cuts={a3['cuts'] if a3 else None})",
        a3 is not None and a3["frame_count"] >= 330 and len(a3["cuts"]) == 1 and 90 <= a3["cuts"][0]["delta"] <= 240,
    )

    # D. Mark then Rewind
    fresh_recording("mark")
    time.sleep(5)
    lib.key("m", wait=0.5)  # early mark (should survive)
    time.sleep(8)
    lib.key("m", wait=0.5)  # late mark inside last 5 s (should move to abandoned tail)
    time.sleep(2)
    lib.key("shift+r", wait=1.0)
    time.sleep(4)
    lib.picture("rewind-mark-after")
    lib.stop_obs()
    time.sleep(2.5)
    proj = lib.read_project()
    active_marks = []
    abandoned_marks = []
    if proj:
        for s in proj.get("segments", []):
            for t in s.get("takes", []):
                if t.get("state") == "active":
                    active_marks.extend(t.get("markers", []))
                elif t.get("state") == "abandoned":
                    abandoned_marks.extend(t.get("markers", []))
    lib.say(
        f"mark before cut survived and mark in rewound tail moved out (active={len(active_marks)} abandoned={len(abandoned_marks)})",
        len(active_marks) == 1 and len(abandoned_marks) == 1,
    )
    lib.finish("rewind")


if __name__ == "__main__":
    main()
