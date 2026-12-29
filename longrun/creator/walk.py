#!/usr/bin/env python3
"""Case 1: Full Creator walk with three parts, Retry, pause, marks, chapters, note, Discard, Undo, and export."""
import json
import os
import time
import lib


def take_states_by_segment(proj):
    out = {}
    for seg in proj.get("segments", []):
        out[seg["id"]] = [t.get("state") for t in seg.get("takes", [])]
    return out


def all_notes(proj):
    notes = []
    for seg in proj.get("segments", []):
        for t in seg.get("takes", []):
            for n in t.get("notes", []):
                txt = n.get("body") or n.get("text") or ""
                if txt:
                    notes.append(txt)
    return notes


def main():
    lib.stop_app()
    lib.start_app()
    lib.say("OBS connected and streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.say("created first project", lib.create_project("walk"))
    lib.say("started recording", lib.start_recording("walk"))

    bright, moving, luma, diff = lib.preview_check()
    lib.picture("walk-part1-live")
    lib.say(f"live preview visible and moving (luma={luma} diff={diff})", bright and moving)

    # Part 1: record 7s, Retry (r), record 8s, mark (m), 4s, chapter (c), 4s
    time.sleep(7)
    lib.key("r", wait=1.0)
    lib.picture("walk-part1-retry")
    time.sleep(8)
    lib.key("m", wait=0.6)
    time.sleep(4)
    lib.key("c", wait=0.6)
    time.sleep(4)

    # Part 2: New segment (n), record 7s, Pause (space), 4s, Resume (space), 6s, chapter (c), 4s
    lib.key("n", wait=1.0)
    time.sleep(7)
    lib.key("space", wait=1.0)
    p_txt = lib.ocr_text()
    lib.picture("walk-part2-paused")
    lib.say("pause state shown on screen", any(k in p_txt.lower() for k in ("paused", "resume", "continue")))
    time.sleep(4)
    lib.key("space", wait=1.0)
    time.sleep(6)
    lib.key("c", wait=0.6)
    time.sleep(4)

    # Type a Note into the Take Inspector textarea (28 px below the NOTE heading) and blur to save
    note_text = "coach-walk-note"
    _, npos, _ = lib.wait_text(["NOTE", "curator-only"], limit=5, name="walk-note-find", region=(1040, 450, 1440, 720))
    if npos:
        lib.click_xy(1200, npos[1] + 28, wait=0.5)
    else:
        lib.click_xy(1200, 610, wait=0.5)
    lib.type_text(note_text)
    # Click neutral header area to blur textarea so note saves and hotkeys work again
    lib.click_xy(500, 65, wait=1.2)
    lib.picture("walk-note-typed")

    # Part 3: New segment (n), record 8s, Discard (x) the RUNNING Take in Segment 3
    lib.key("n", wait=1.0)
    time.sleep(8)
    lib.key("x", wait=1.2)
    lib.picture("walk-part3-discard")
    time.sleep(3)

    proj_after_discard = lib.read_project()
    segs = proj_after_discard.get("segments", []) if proj_after_discard else []
    states = take_states_by_segment(proj_after_discard) if proj_after_discard else {}
    seg2_ok = len(segs) >= 3 and "active" in states.get(segs[1]["id"], [])
    seg3_discarded = len(segs) >= 3 and "discarded" in states.get(segs[2]["id"], [])
    lib.say(f"Discard in Part 3 kept Part 2 active and discarded Part 3 ({states})", seg2_ok and seg3_discarded)

    # Check note persisted
    saved_notes = all_notes(proj_after_discard) if proj_after_discard else []
    lib.say(f"note persisted in project ({saved_notes})", any(note_text in n for n in saved_notes))

    # Stop OBS, then Undo (Ctrl+Z) after stop to restore Part 3
    lib.stop_obs()
    time.sleep(3)
    lib.focus_retakeforge()
    lib.key("ctrl+z", wait=1.5)
    lib.picture("walk-after-undo")
    proj_after_undo = lib.read_project()
    segs_u = proj_after_undo.get("segments", []) if proj_after_undo else []
    states_u = take_states_by_segment(proj_after_undo) if proj_after_undo else {}
    all_three_active = len(segs_u) >= 3 and all("active" in states_u.get(s["id"], []) for s in segs_u[:3])
    lib.say(f"Undo after stop restored Part 3 so all three parts ship ({states_u})", all_three_active)

    # Export and check the actual MP4 file
    dest = "/rf/exports/walk.mp4"
    exported = lib.export_mp4(dest, name="walk-export")
    lib.say("exported walk.mp4", exported)
    if not exported:
        lib.finish("walk")

    local_mp4 = os.path.join(lib.OUT, "walk.mp4")
    lib.copy_from_app(dest, local_mp4)
    a = lib.analyze_mp4(local_mp4)
    with open(os.path.join(lib.OUT, "walk-analysis.json"), "w") as f:
        json.dump(a, f, indent=2)

    lib.say(f"every frame readable (bad={a['bad_frames']}, total={a['frame_count']})", a["bad_frames"] == 0 and a["frame_count"] >= 900)
    lib.say(f"no duplicate frames (dups={a['duplicates']})", a["duplicates"] == 0)
    # Expected cuts: Retry in Part 1 is omitted (video starts at Attempt 2), Pause in Part 2 is 1 cut,
    # and if Discard opened a second Take or restored Part 3 cleanly we expect 1 to 2 forward cuts (never backward, never missing Part 2).
    bad_cuts = [c for c in a["cuts"] if c["delta"] <= 0]
    lib.say(f"only expected forward cuts (cuts={len(a['cuts'])}, backward={len(bad_cuts)})", len(bad_cuts) == 0 and 1 <= len(a["cuts"]) <= 3)

    # Chapters: at least 3 segment chapters + manual chapters, and every chapter aligned to a real frame PTS
    ch_errs = [abs(c["err_ms"]) for c in a["chapters"]]
    max_ch_err = max(ch_errs) if ch_errs else 9999
    # Also check Segment 2 and Segment 3 chapters are NOT >150ms early relative to their real Segment start
    lib.say(
        f"chapters present and aligned to pictures (count={len(a['chapters'])}, max_err={max_ch_err}ms)",
        len(a["chapters"]) >= 4 and max_ch_err <= 80.0,
    )
    # Verify Part 2 and Part 3 chapter boundaries match actual counter/duration (no 966ms/GOP drift)
    dur_err = abs(a["duration_s"] - a["expected_dur_s"])
    lib.say(f"MP4 length matches frame count (dur={a['duration_s']}s expected={a['expected_dur_s']}s err={dur_err:.3f}s)", dur_err <= 0.25)

    # Flash vs beep sync
    drift_ok = a["beep_pairs"] >= max(5, a["flash_count"] // 2) and (a["offset_drift_ms"] is not None and abs(a["offset_drift_ms"]) <= 25.0)
    lib.say(
        f"flash vs beep stays steady (pairs={a['beep_pairs']}/{a['flash_count']} start={a['offset_start_ms']}ms end={a['offset_end_ms']}ms drift={a['offset_drift_ms']}ms)",
        drift_ok,
    )
    lib.say(f"all seeks decoded ({a['seeks_ok']}/{a['seeks_total']})", a["seeks_ok"] == a["seeks_total"] and a["seeks_total"] >= 8)

    lib.finish("walk", f"frames={a['frame_count']} dur={a['duration_s']}s chapters={len(a['chapters'])}")


if __name__ == "__main__":
    main()
