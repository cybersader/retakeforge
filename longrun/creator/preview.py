#!/usr/bin/env python3
"""Case 4: Preview across N fresh starts, OBS restart, size change, keyframes 1/2/5/10 s, and window sizes."""
import os
import sys
import time
import lib


def check_preview_wait(label, small=False, wait_s=15):
    end = time.time() + wait_s
    last = (False, False, 0.0, 0.0)
    while time.time() < end:
        last = lib.preview_check(small=small)
        if last[0] and last[1]:
            lib.picture(label)
            return True, last
        time.sleep(0.7)
    lib.picture("fail-" + label)
    return False, last


def main():
    n_starts = int(sys.argv[1]) if len(sys.argv) > 1 else 6
    lib.say("OBS connected (640x360, 1s keyframes)", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))

    # A. N fresh starts (each fresh app start gets a fresh OBS RTMP connection)
    ok_starts = 0
    for i in range(1, n_starts + 1):
        lib.stop_app()
        lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app 2>/dev/null || true")
        lib.start_app()
        lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800)
        if not lib.create_project(f"prev-{i}"):
            lib.say(f"start {i}/{n_starts}: opened project", False)
            continue
        b1, m1 = check_preview_wait(f"start-{i}-pre", wait_s=16)
        rec = lib.start_recording(f"prev-{i}")
        b2, m2 = check_preview_wait(f"start-{i}-rec", wait_s=12)
        both = b1 and rec and b2
        if both:
            ok_starts += 1
        lib.say(f"start {i}/{n_starts}: preview alive before ({m1[2]}/{m1[3]}) and during ({m2[2]}/{m2[3]})", both)
    lib.say(f"all {n_starts} fresh starts showed moving preview ({ok_starts}/{n_starts})", ok_starts == n_starts)

    # Keep the last project open for B, C, D, E
    time.sleep(5)

    # B. Restart of OBS (same settings)
    lib.stop_obs()
    time.sleep(3)
    lib.say("OBS restarted (640x360)", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    ok_re, m_re = check_preview_wait("obs-restarted", wait_s=16)
    lib.say(f"preview recovered after OBS restart (luma={m_re[2]} diff={m_re[3]})", ok_re)

    # C. Another video size (640x360 -> 960x540)
    lib.stop_obs()
    time.sleep(2)
    lib.say("OBS restarted at 960x540", lib.start_obs(width=960, height=540, keyint=1, bitrate_kbps=2500))
    ok_sz, m_sz = check_preview_wait("size-960x540-pre", wait_s=16)
    rec_sz = lib.start_recording("size-960x540")
    ok_sz2, m_sz2 = check_preview_wait("size-960x540-rec", wait_s=12)
    lib.say(f"preview alive at new size 960x540 ({m_sz[2]}/{m_sz[3]}, rec {m_sz2[2]}/{m_sz2[3]})", ok_sz and rec_sz and ok_sz2)
    time.sleep(5)

    # D. Keyframe intervals: 1, 2, 5, 10 s
    for ki in (1, 2, 5, 10):
        lib.stop_obs()
        time.sleep(2)
        started = lib.start_obs(width=640, height=360, keyint=ki, bitrate_kbps=1800)
        ok_ki, m_ki = check_preview_wait(f"keyint-{ki}s", wait_s=max(16, ki * 3 + 6))
        lib.say(f"keyframe {ki} s: preview bright and moving (luma={m_ki[2]} diff={m_ki[3]})", started and ok_ki)

    # E. Window sizes: 1440x900 -> 800x500 -> 1440x900 (with 1s keyframes)
    lib.stop_obs()
    time.sleep(2)
    lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800)
    lib.start_recording("resize")
    ok_big1, m_big1 = check_preview_wait("size-1440-before", wait_s=12)
    lib.resize_window(800, 500)
    time.sleep(3)
    ok_small, m_small = check_preview_wait("size-800x500", small=True, wait_s=12)
    lib.resize_window(1440, 900)
    time.sleep(2)
    ok_big2, m_big2 = check_preview_wait("size-1440-after", wait_s=12)
    lib.say(f"window 1440x900 before resize ({m_big1[2]}/{m_big1[3]})", ok_big1)
    lib.say(f"window 800x500 minimum size keeps moving preview ({m_small[2]}/{m_small[3]})", ok_small)
    lib.say(f"window 1440x900 after restore ({m_big2[2]}/{m_big2[3]})", ok_big2)

    lib.stop_obs()
    lib.finish("preview", f"starts={ok_starts}/{n_starts}")


if __name__ == "__main__":
    main()
