#!/usr/bin/env python3
"""Case 5: Rewind (5 s, twice, held key, mark, paused, right after Resume, after Retry, after New Segment,
while an older Take is open, right before OBS stops, and close/reopen/export).
Skips cleanly with a clear line if the Rewind button has no seconds (for example on v0.1.0-alpha.18).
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
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app/projects /rf/.local/share/com.retakeforge.app/app-state.json /rf/exports/* 2>/dev/null || true")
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
        f"A (5 s): kept prefix and left out ~5 s (frames={a1['frame_count'] if a1 else 0}, cuts={a1['cuts'] if a1 else None})",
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
        f"B (twice): left out ~10 s and kept earliest prefix (frames={a2['frame_count'] if a2 else 0}, cuts={a2['cuts'] if a2 else None})",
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
        f"C (held key): fired only one rewind (frames={a3['frame_count'] if a3 else 0}, cuts={a3['cuts'] if a3 else None})",
        a3 is not None and a3["frame_count"] >= 330 and len(a3["cuts"]) == 1 and 90 <= a3["cuts"][0]["delta"] <= 240,
    )

    # D. Mark then Rewind
    fresh_recording("mark")
    time.sleep(5)
    lib.key("m", wait=0.5)
    time.sleep(8)
    lib.key("m", wait=0.5)
    time.sleep(2)
    lib.key("shift+r", wait=1.0)
    time.sleep(4)
    lib.picture("rewind-mark-after")
    lib.stop_obs()
    time.sleep(2.5)
    proj = lib.read_project()
    active_marks = [m for s in (proj or {}).get("segments", []) for t in s.get("takes", []) if t.get("state") == "active" for m in t.get("markers", [])]
    abandoned_marks = [m for s in (proj or {}).get("segments", []) for t in s.get("takes", []) if t.get("state") == "abandoned" for m in t.get("markers", [])]
    lib.say(
        f"D (mark then Rewind): early mark survived and tail mark moved out (active={len(active_marks)} abandoned={len(abandoned_marks)})",
        len(active_marks) == 1 and len(abandoned_marks) == 1,
    )

    # E. Rewind while paused
    fresh_recording("paused")
    time.sleep(14)
    lib.key("space", wait=1.0)
    lib.key("shift+r", wait=1.2)
    lib.picture("rewind-while-paused")
    lib.key("space", wait=1.0)
    time.sleep(5)
    a_p = export_and_analyze("paused")
    proj_p = lib.read_project()
    ab_p = [t for s in (proj_p or {}).get("segments", []) for t in s.get("takes", []) if t.get("state") == "abandoned"]
    lib.say(
        f"E (while paused): kept prefix and left out tail across pause (frames={a_p['frame_count'] if a_p else 0} ab={len(ab_p)} cuts={a_p['cuts'] if a_p else None})",
        a_p is not None and len(ab_p) >= 1 and a_p["frame_count"] >= 330 and len(a_p["cuts"]) == 1 and a_p["cuts"][0]["delta"] >= 150,
    )

    # F. Rewind right after Resume (must keep everything before Pause intact)
    fresh_recording("after-resume")
    time.sleep(10)
    lib.key("space", wait=2.5)
    lib.key("space", wait=0.25)
    lib.key("shift+r", wait=0.8)
    lib.picture("rewind-after-resume")
    time.sleep(5)
    a_res = export_and_analyze("after-resume")
    first_span_frames = a_res["spans"][0][2] if a_res and a_res.get("spans") else 0
    lib.say(
        f"F (right after Resume): kept entire pre-pause Take intact (first_span={first_span_frames} total={a_res['frame_count'] if a_res else 0})",
        a_res is not None and first_span_frames >= 240 and a_res["bad_frames"] == 0,
    )

    # G. Rewind right after Retry (Alternative stays untouched)
    fresh_recording("after-retry")
    time.sleep(10)
    lib.key("r", wait=0.4)
    lib.key("shift+r", wait=0.8)
    lib.picture("rewind-after-retry")
    time.sleep(6)
    a_ret = export_and_analyze("after-retry")
    proj_ret = lib.read_project()
    takes_ret = proj_ret["segments"][0]["takes"] if proj_ret and proj_ret.get("segments") else []
    alt_ok = len(takes_ret) >= 2 and takes_ret[0].get("state") == "alternative" and lib.take_dur_ms(takes_ret[0]) >= 8000
    lib.say(
        f"G (after Retry): Alternative untouched and replacement recorded (alt_ok={alt_ok} states={[t.get('state') for t in takes_ret]} frames={a_ret['frame_count'] if a_ret else 0})",
        alt_ok and a_ret is not None and a_ret["frame_count"] >= 150 and a_ret["bad_frames"] == 0,
    )

    # H. Rewind right after New Segment (Segment 1 stays untouched)
    fresh_recording("after-seg")
    time.sleep(10)
    lib.key("n", wait=0.4)
    lib.key("shift+r", wait=0.8)
    lib.picture("rewind-after-seg")
    time.sleep(6)
    a_seg = export_and_analyze("after-seg")
    proj_seg = lib.read_project()
    segs = (proj_seg or {}).get("segments", [])
    seg1_takes = segs[0]["takes"] if len(segs) >= 1 else []
    seg1_intact = (
        len(segs) >= 2
        and len([t for t in seg1_takes if t.get("state") == "abandoned"]) == 0
        and sum(lib.take_dur_ms(t) for t in seg1_takes if t.get("state") == "active") >= 8000
    )
    lib.say(
        f"H (after New Segment): Segment 1 untouched, OUT only in Segment 2 (seg1_intact={seg1_intact} frames={a_seg['frame_count'] if a_seg else 0})",
        seg1_intact and a_seg is not None and a_seg["frame_count"] >= 420 and a_seg["bad_frames"] == 0,
    )

    # I. Rewind while an older Take is open in preview
    fresh_recording("older-open")
    time.sleep(11)
    lib.key("t", wait=0.6)
    icons = lib.find_play_icons(lib.picture())
    if icons:
        lib.click_xy(icons[0][0], icons[0][1], wait=1.5)
    time.sleep(10)
    lib.key("shift+r", wait=1.0)
    lib.picture("rewind-while-older-open")
    lib.key("Escape", wait=0.8)
    time.sleep(5)
    a_old = export_and_analyze("older-open")
    proj_old = lib.read_project()
    takes_old = proj_old["segments"][0]["takes"] if proj_old and proj_old.get("segments") else []
    take1_ok = len(takes_old) >= 3 and takes_old[0].get("state") == "active" and lib.take_dur_ms(takes_old[0]) >= 9500
    has_ab_after = any(t.get("state") == "abandoned" for t in takes_old[1:])
    lib.say(
        f"I (older Take open): older Take stayed intact and live Take rewound (take1_ok={take1_ok} ab_after={has_ab_after} frames={a_old['frame_count'] if a_old else 0})",
        take1_ok and has_ab_after and a_old is not None and a_old["bad_frames"] == 0 and len(a_old["cuts"]) == 1,
    )

    # J. Rewind right before OBS stops, AND close, reopen, play, export
    fresh_recording("before-stop")
    time.sleep(14)
    lib.key("shift+r", wait=0.2)
    a_stop = export_and_analyze("before-stop")
    proj_stop = lib.read_project()
    if proj_stop is not None:
        with open(os.path.join(lib.OUT, "j1-project.json"), "w") as f:
            json.dump(proj_stop, f, indent=2)
    if a_stop is not None:
        with open(os.path.join(lib.OUT, "j1-analysis.json"), "w") as f:
            json.dump(a_stop, f, indent=2)
    takes_stop = [t for s in (proj_stop or {}).get("segments", []) for t in s.get("takes", [])]
    ab_stop = [t for t in takes_stop if t.get("state") == "abandoned"]
    active_stop = [t for t in takes_stop if t.get("state") == "active" and lib.take_dur_ms(t) > 0]
    cuts_stop = a_stop["cuts"] if a_stop else []
    # Either no frames arrived after Rewind (1 active Take, 0 cuts), or at most one short post-press GOP
    # landed in Take 3 before OBS closed (2 active Takes, 1 cut strictly at Take 1 -> Take 3 across the ~5s OUT gap).
    if len(active_stop) == 1:
        j1_cuts_ok = len(cuts_stop) == 0
    elif len(active_stop) == 2 and lib.take_dur_ms(active_stop[1]) <= 2500 and len(cuts_stop) == 1:
        t1_frames = round(lib.take_dur_ms(active_stop[0]) * 30.0 / 1000.0)
        j1_cuts_ok = abs(cuts_stop[0]["idx"] - t1_frames) <= 35 and 90 <= cuts_stop[0]["delta"] <= 240
    else:
        j1_cuts_ok = False
    t_summary = [(t.get("id"), t.get("state"), lib.take_dur_ms(t)) for t in takes_stop]
    lib.say(
        f"J1 (last thing before OBS stops): kept prefix exported cleanly (frames={a_stop['frame_count'] if a_stop else 0} ab={len(ab_stop)} cuts={cuts_stop} takes={t_summary})",
        a_stop is not None and len(ab_stop) >= 1 and 180 <= a_stop["frame_count"] <= 540 and j1_cuts_ok and a_stop["bad_frames"] == 0,
    )

    fresh_recording("close-reopen")
    time.sleep(14)
    lib.key("shift+r", wait=0.8)
    time.sleep(5)
    lib.picture("rewind-before-close")
    lib.close_window()
    for _ in range(30):
        if not lib.app_running():
            break
        time.sleep(0.5)
    lib.stop_obs()
    time.sleep(1.5)
    lib.start_app()
    reopened = lib.open_existing_project("rewind-close-reopen")
    played, luma, diff, refused = lib.play_take(row=0, label="rewind-reopen-play")
    dest_cr = "/rf/exports/rewind-close-reopen.mp4"
    ok_cr = lib.export_mp4(dest_cr, name="rewind-cr-export")
    a_cr = lib.analyze_app_mp4(dest_cr) if ok_cr else None
    lib.say(
        f"J2 (close, reopen, play, export after Rewind): reopened={reopened} played={played} (luma={luma} diff={diff}) frames={a_cr['frame_count'] if a_cr else 0}",
        reopened and played and a_cr is not None and a_cr["frame_count"] >= 330 and len(a_cr["cuts"]) == 1 and 90 <= a_cr["cuts"][0]["delta"] <= 240 and a_cr["seeks_ok"] == a_cr["seeks_total"],
    )

    lib.finish("rewind")


if __name__ == "__main__":
    main()
