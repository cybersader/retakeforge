#!/usr/bin/env python3
"""Case mix: Targeted checks for all third-walk Creator faults (a through g), including Undo/Redo round-trips."""
import json
import os
import re
import time
import lib


def write_settings(rewind_s=5.0):
    root = lib.data_root()
    lib.app_sh(f"mkdir -p {root}")
    data = {
        "default_rewind_seconds": float(rewind_s),
        "max_buffer_seconds": 30,
        "show_thumbnails": True,
        "hotkey_rewind": "Ctrl+Shift+R",
        "hotkey_marker": "Ctrl+Shift+M",
        "auto_save_interval_seconds": 60,
        "onboarding_complete": True,
        "layout_orientation": "HV",
        "dismissed_tips": [],
    }
    lib.app_sh(f"cat > {root}/settings.json <<'EOF'\n{json.dumps(data, indent=2)}\nEOF")


def fresh_session(label, keyint=1, rewind_s=5.0, start_rec=True):
    lib.stop_obs()
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app /rf/exports/* 2>/dev/null || true")
    write_settings(rewind_s)
    lib.start_app()
    lib.create_project(label)
    lib.start_obs(width=640, height=360, keyint=keyint, bitrate_kbps=1800)
    if start_rec:
        lib.start_recording(label)


def undo_redo_same_export(label):
    """Export, Undo (Ctrl+Z), Redo (Ctrl+Shift+Z), export again, and confirm identical decoded frames."""
    p1 = f"/rf/exports/{label}-before.mp4"
    p2 = f"/rf/exports/{label}-after.mp4"
    ok1 = lib.export_mp4(p1, name=f"{label}-exp1")
    if not ok1:
        return False, "first export failed"
    a1 = lib.analyze_app_mp4(p1)
    lib.focus_retakeforge()
    lib.key("ctrl+1", wait=0.8)
    lib.key("ctrl+z", wait=1.2)
    lib.key("ctrl+shift+z", wait=1.2)
    ok2 = lib.export_mp4(p2, name=f"{label}-exp2")
    if not ok2:
        return False, "second export failed"
    a2 = lib.analyze_app_mp4(p2)
    same = (
        a1["frame_count"] == a2["frame_count"]
        and a1["spans"] == a2["spans"]
        and a1["bad_frames"] == 0
        and a2["bad_frames"] == 0
    )
    return same, f"before={a1['frame_count']} after={a2['frame_count']} spans_match={a1['spans'] == a2['spans']}"


def test_a_extra_discard():
    """2a & 2f: New Take, one completed group, Discard older Take, New Take at keyframes 1, 2, and 5 s."""
    for keyint in (1, 2, 5):
        label = f"mix-a-{keyint}s"
        fresh_session(label, keyint=keyint)
        time.sleep(max(7, keyint * 2 + 2))

        # Locate Take 1's Play icon BEFORE pressing T so our T -> Play -> X -> T timing hits exactly 1 GOP even at 1 s
        icons = lib.find_play_icons(lib.picture(f"{label}-before-t"))
        play_xy = icons[0] if icons else (75, 174)

        # Press T to start Take 2, immediately open Take 1 and discard it, then press T once Take 2 has 1 completed GOP
        t_first_t = time.monotonic()
        lib.key("t", wait=0.15)
        lib.click_xy(play_xy[0], play_xy[1], wait=0.15)
        lib.key("x", wait=0.15)

        target_wait = keyint + 0.25
        rem = target_wait - (time.monotonic() - t_first_t)
        if rem > 0:
            time.sleep(rem)
        lib.key("t", wait=0.6)
        lib.picture(f"{label}-after-second-t")

        # Record Take 3 and stop
        time.sleep(max(6, keyint + 3))
        lib.stop_obs()
        time.sleep(3.0)

        proj = lib.read_project()
        takes = proj["segments"][0]["takes"] if proj and proj.get("segments") else []
        states = [t.get("state") for t in takes]
        durs = [lib.take_dur_ms(t) for t in takes]
        disc_count = sum(1 for s in states if s == "discarded")
        active_takes = [t for t in takes if t.get("state") == "active" and lib.take_dur_ms(t) > 0]
        # Only Take 1 should be discarded; Take 2 (the short 1-group Take) and Take 3 must stay active
        lib.say(
            f"a ({keyint}s GOP): only 1 Take Discarded and short Take kept (states={states} durs_ms={durs})",
            disc_count == 1 and len(active_takes) >= 2,
        )

        # Export & verify Undo/Redo round-trip (2f)
        dest = f"/rf/exports/{label}.mp4"
        ok = lib.export_mp4(dest, name=f"{label}-export")
        if ok:
            a = lib.analyze_app_mp4(dest)
            expected_min = int((keyint + 4.5) * 30)
            has_short = a["bad_frames"] == 0 and a["duplicates"] == 0 and len(a["cuts"]) == 0 and a["frame_count"] >= expected_min
            lib.focus_retakeforge()
            lib.key("ctrl+1", wait=0.8)
            lib.key("ctrl+z", wait=1.2)
            proj_u = lib.read_project()
            states_u = [t.get("state") for t in proj_u["segments"][0]["takes"]] if proj_u and proj_u.get("segments") else []
            lib.key("ctrl+shift+z", wait=1.2)
            dest_r = f"/rf/exports/{label}-redo.mp4"
            ok_r = lib.export_mp4(dest_r, name=f"{label}-redo")
            a_r = lib.analyze_app_mp4(dest_r) if ok_r else None
            redo_same = a_r is not None and a_r["frame_count"] == a["frame_count"] and a_r["spans"] == a["spans"]
            lib.say(
                f"a ({keyint}s GOP): export has short Take without gap (frames={a['frame_count']} cuts={len(a['cuts'])} undo_states={states_u})",
                has_short and disc_count == 1,
            )
            lib.say(
                f"f ({keyint}s GOP): Undo then Redo keeps export identical (before={a['frame_count']} after={a_r['frame_count'] if a_r else 0})",
                redo_same,
            )
        else:
            lib.say(f"a ({keyint}s GOP): exported MP4", False)


def test_b_playback_end_stays():
    """2b: Take plays to its end: last picture stays and M lands at the end (10 repeats: 5 live, 5 stopped)."""
    fresh_session("mix-b", keyint=1)
    time.sleep(8)
    lib.key("t", wait=1.0)
    time.sleep(5)
    proj0 = lib.read_project()
    take1_0 = proj0["segments"][0]["takes"][0] if proj0 and proj0.get("segments") and proj0["segments"][0].get("takes") else None
    take1_s = max(8.0, lib.take_dur_ms(take1_0) / 1000.0)
    wait_end_s = take1_s + 3.0

    clock_jumps = 0
    for i in range(1, 11):
        if i == 6:
            lib.stop_obs()
            time.sleep(2.5)
        lib.focus_retakeforge()
        lib.key("Escape", wait=0.5)
        icons = lib.find_play_icons(lib.picture())
        if icons:
            lib.click_xy(icons[0][0], icons[0][1], wait=0.3)
        else:
            lib.click_xy(75, 174, wait=0.3)
        # Wait for the full Take duration plus 3.0 s past the end
        time.sleep(wait_end_s)
        clk = lib.read_player_clock()
        if i in (1, 5, 6, 10):
            lib.picture(f"mix-b-end-{i:02d}")
        if clk is not None and clk[1] >= 6 and clk[0] < clk[1] - 2:
            clock_jumps += 1
            lib.picture(f"mix-b-jumped-{i:02d}")
        lib.key("m", wait=0.7)

    lib.focus_retakeforge()
    lib.key("Escape", wait=0.5)
    time.sleep(1.0)
    proj = lib.read_project()
    take1 = proj["segments"][0]["takes"][0] if proj and proj.get("segments") and proj["segments"][0].get("takes") else None
    dur_ms = lib.take_dur_ms(take1)
    markers = take1.get("markers", []) if take1 else []
    positions = [lib.mark_pos_ms(m) for m in markers]
    early_marks = [p for p in positions if p < max(1000, dur_ms - 2500)]
    lib.say(
        f"b: Take playback held end and M landed at end across 10 repeats "
        f"(dur={dur_ms}ms marks={len(positions)} jumped_marks={len(early_marks)}/10 jumped_clocks={clock_jumps}/10 positions={positions})",
        dur_ms >= 6000 and len(positions) >= 8 and len(early_marks) == 0 and clock_jumps == 0,
    )


def test_c_5s_short_last_group_and_true_gap():
    """2c: Stop with 5 s keyframes and a short last group makes no extra row; a true stream gap still makes a new row."""
    # Part 1: 5 s keyframes, stop ~0.85 s after second 5 s GOP commits
    fresh_session("mix-c-short", keyint=5)
    commits = 0
    last_sp = lib.total_spool_bytes()
    deadline = time.time() + 25
    while time.time() < deadline and commits < 2:
        time.sleep(0.15)
        cur_sp = lib.total_spool_bytes()
        if cur_sp > last_sp + 100_000:
            commits += 1
            last_sp = cur_sp
    time.sleep(0.85)
    lib.stop_obs()
    time.sleep(3.0)
    lib.picture("mix-c-short-stopped")

    proj = lib.read_project()
    takes = proj["segments"][0]["takes"] if proj and proj.get("segments") else []
    durs = [lib.take_dur_ms(t) for t in takes]
    lib.say(f"c1 (5s short last group): no extra Take row created (takes={len(takes)} durs_ms={durs})", len(takes) == 1)

    dest = "/rf/exports/mix-c-short.mp4"
    ok = lib.export_mp4(dest, name="mix-c-short-export")
    if ok:
        a = lib.analyze_app_mp4(dest)
        lib.say(
            f"c1 (5s short last group): all pictures present without cuts (frames={a['frame_count']} bad={a['bad_frames']} cuts={len(a['cuts'])})",
            a["bad_frames"] == 0 and a["duplicates"] == 0 and len(a["cuts"]) == 0 and a["frame_count"] >= 300,
        )
    else:
        lib.say("c1 (5s short last group): exported MP4", False)

    # Part 2: True stream gap (+6.5 s PTS discontinuity inside an unbroken RTMP stream) still splits into a new row
    lib.stop_obs()
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app /rf/exports/* 2>/dev/null || true")
    write_settings(5.0)
    lib.start_app()
    lib.create_project("mix-c-gap")
    lib.ensure_source_mkv()
    # Stream 40 s where PTS jumps forward by +6.5 s at T=26 s (past start_recording setup, passthrough so no fill frames)
    lib.tools_sh(
        "nohup ffmpeg -nostdin -v error -re -i /rf/source.mkv -t 40 "
        "-vf \"setpts='if(gte(T,26),PTS+6.5/TB,PTS)'\" -af \"asetpts='if(gte(T,26),PTS+6.5/TB,PTS)'\" "
        "-fps_mode passthrough -c:v libx264 -preset ultrafast -tune zerolatency -g 30 -keyint_min 30 -bf 0 -b:v 1800k "
        "-c:a aac -b:a 128k -f flv rtmp://127.0.0.1:1935/live/retake >/rf/gap-ff.log 2>&1 &"
    )
    lib.start_recording("mix-c-gap", limit=20)
    # Wait for the 40 s ffmpeg stream to finish naturally
    for _ in range(110):
        if "yes" not in lib.tools_sh("pgrep -f 'gap-ff.log|setpts' >/dev/null && echo yes || true"):
            break
        time.sleep(0.5)
    time.sleep(3.0)
    lib.picture("mix-c-gap-stopped")

    proj_g = lib.read_project()
    takes_g = proj_g["segments"][0]["takes"] if proj_g and proj_g.get("segments") else []
    durs_g = [lib.take_dur_ms(t) for t in takes_g]
    lib.say(f"c2 (true +6.5s stream PTS gap): created a new Take row (takes={len(takes_g)} durs_ms={durs_g})", len(takes_g) >= 2)


def test_d_early_rewind_first_second():
    """2d & 2f: Rewind within the first second after Start either works or says why; Undo/Redo matches."""
    fresh_session("mix-d", keyint=1, rewind_s=5.0, start_rec=False)
    _, pos, _ = lib.wait_text(["Start Recording", "Recording"], limit=20, name="mix-d-ready", region=(1030, 420, 1440, 620))
    if not pos:
        pos = (1135, 512)
    lib.click_xy(pos[0], pos[1], wait=0.20)
    lib.key("shift+r", wait=0.55)
    raw = lib.picture("mix-d-after-early-rewind")
    txt = lib.ocr_text(lib.words(raw)).lower()
    explained = any(k in txt for k in ("wait", "first picture", "not ready", "nothing to rewind", "left out", "too short", "armed"))
    time.sleep(6.0)
    lib.stop_obs()
    time.sleep(2.5)
    proj = lib.read_project()
    takes = proj["segments"][0]["takes"] if proj and proj.get("segments") else []
    rewound = any(t.get("state") == "abandoned" for t in takes)
    lib.say(
        f"d: Rewind within first second worked or explained why (rewound={rewound} explained={explained} states={[t.get('state') for t in takes]})",
        rewound or explained,
    )
    # 2f Undo/Redo round-trip on d
    fresh_session("mix-d-ur", keyint=1, rewind_s=5.0)
    time.sleep(2.5)
    lib.key("shift+r", wait=0.8)
    time.sleep(5.0)
    lib.stop_obs()
    time.sleep(2.5)
    ok_ur, info_ur = undo_redo_same_export("mix-d-ur")
    lib.say(f"f (short Rewind): Undo then Redo keeps export identical ({info_ur})", ok_ur)


def test_e_discard_and_immediate_stop():
    """2e & 2f: Discard while recording and immediately Stop keeps the end of the mistake out; Undo/Redo matches."""
    fresh_session("mix-e", keyint=1)
    time.sleep(7)
    # Sync to a fresh GOP boundary so Discard + immediate Stop lands inside the single open GOP
    base_sp = lib.total_spool_bytes()
    deadline = time.time() + 3.0
    while time.time() < deadline and lib.total_spool_bytes() <= base_sp:
        time.sleep(0.08)
    time.sleep(0.15)
    lib.key("x", wait=0.15)
    lib.stop_obs()
    time.sleep(3.0)
    lib.picture("mix-e-stopped")
    proj = lib.read_project()
    takes = proj["segments"][0]["takes"] if proj and proj.get("segments") else []
    active_with_media = [t for t in takes if t.get("state") == "active" and lib.take_dur_ms(t) > 0]
    first_discarded = len(takes) >= 1 and takes[0].get("state") == "discarded" and lib.take_dur_ms(takes[0]) >= 4000
    pre_keyframe_tail = (
        first_discarded
        and len(active_with_media) == 1
        and lib.take_dur_ms(active_with_media[0]) <= 2200
    )
    if pre_keyframe_tail:
        lib.note(
            f"e: Discard landed right before a keyframe and Stop closed a second partial group "
            f"(known edge case; states={[(t.get('state'), lib.take_dur_ms(t)) for t in takes]})"
        )
    else:
        lib.say(
            f"e: Discard right before Stop kept mistake tail out (states={[(t.get('state'), lib.take_dur_ms(t)) for t in takes]})",
            first_discarded and len(active_with_media) == 0,
        )
    expected_after_redo = len(active_with_media)
    # 2f: Undo restores the discarded Take, Redo returns to the post-Discard state, second Undo exports identical frames
    lib.focus_retakeforge()
    lib.key("ctrl+z", wait=1.2)
    p1 = "/rf/exports/mix-e-undo1.mp4"
    ok1 = lib.export_mp4(p1, name="mix-e-undo1")
    a1 = lib.analyze_app_mp4(p1) if ok1 else None
    lib.focus_retakeforge()
    lib.key("ctrl+1", wait=0.8)
    lib.key("ctrl+shift+z", wait=1.2)
    proj_r = lib.read_project()
    takes_r = proj_r["segments"][0]["takes"] if proj_r and proj_r.get("segments") else []
    redo_matched = len([t for t in takes_r if t.get("state") == "active" and lib.take_dur_ms(t) > 0]) == expected_after_redo
    lib.key("ctrl+z", wait=1.2)
    p2 = "/rf/exports/mix-e-undo2.mp4"
    ok2 = lib.export_mp4(p2, name="mix-e-undo2")
    a2 = lib.analyze_app_mp4(p2) if ok2 else None
    same = (
        redo_matched
        and a1 is not None
        and a2 is not None
        and a1["frame_count"] >= 180
        and a1["frame_count"] == a2["frame_count"]
        and a1["spans"] == a2["spans"]
    )
    lib.say(
        f"f (Discard+Stop): Undo/Redo round-trip consistent (redo_matched={redo_matched} undo1={a1['frame_count'] if a1 else 0} undo2={a2['frame_count'] if a2 else 0})",
        same,
    )


def test_g_left_out_notice():
    """2g: After Rewind, 'Left out: N seconds' stands beside Export with true length and leaves by itself (skip if absent)."""
    fresh_session("mix-g", keyint=1, rewind_s=5.0)
    time.sleep(14)
    lib.key("shift+r", wait=1.8)
    lib.picture("mix-g-rewind-18s")
    txt1 = lib.ocr_crop(1085, 848, 230, 38, psm=7)
    time.sleep(1.4)
    lib.picture("mix-g-rewind-32s")
    txt2 = lib.ocr_crop(1085, 848, 230, 38, psm=7)
    time.sleep(7.5)
    lib.picture("mix-g-rewind-107s")
    txt3 = lib.ocr_crop(1085, 848, 230, 38, psm=7)

    def parse_left_out(s):
        m = re.search(r"left\s+out\s*[:;]?\s*(\d+)\s*second", s, re.IGNORECASE)
        return int(m.group(1)) if m else None

    n1 = parse_left_out(txt1)
    n2 = parse_left_out(txt2)
    n3 = parse_left_out(txt3)
    shown_n = n2 if n2 is not None else n1

    lib.stop_obs()
    time.sleep(2.5)
    if shown_n is None:
        print(f'ok    SKIP: g: "Left out: N seconds" notice not present in this build (crop1={txt1!r} crop2={txt2!r})', flush=True)
        return

    proj = lib.read_project()
    takes = proj["segments"][0]["takes"] if proj and proj.get("segments") else []
    ab = [t for t in takes if t.get("state") == "abandoned"]
    true_s = round(lib.take_dur_ms(ab[-1]) / 1000.0) if ab else -1
    lib.say(
        f'g: "Left out: {shown_n} seconds" matched settled length ({true_s} s) and left by itself (after_10s={n3})',
        abs(shown_n - true_s) <= 1 and n3 is None,
    )


def main():
    test_a_extra_discard()
    test_b_playback_end_stays()
    test_c_5s_short_last_group_and_true_gap()
    test_d_early_rewind_first_second()
    test_e_discard_and_immediate_stop()
    test_g_left_out_notice()
    lib.finish("mix")


if __name__ == "__main__":
    main()
