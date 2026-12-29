#!/usr/bin/env python3
"""Case 6: Long 1080p30 7 Mbit/s recording with preview, mid-run export while recording, per-minute metrics, and final export."""
import json
import os
import sys
import time
import lib


def main():
    minutes = int(sys.argv[1]) if len(sys.argv) > 1 else 120
    mid_min = max(1, minutes // 2)

    lib.stop_app()
    lib.start_app()
    lib.say("created project", lib.create_project("long"))
    lib.say("OBS connected at 1080p30 7 Mbit/s", lib.start_obs(width=1920, height=1080, keyint=1, bitrate_kbps=7000))
    lib.say("started recording", lib.start_recording("long"))

    bright, moving, luma, diff = lib.preview_check()
    lib.picture("long-start")
    lib.say(f"live preview visible and moving at start (luma={luma} diff={diff})", bright and moving)

    tsv_path = os.path.join(lib.OUT, "long-samples.tsv")
    with open(tsv_path, "w") as tsv:
        tsv.write("minute\twall_s\tscreen_s\tdrift_s\tspool_bytes\tapp_rss_mib\ttree_pss_mib\tobs_rss_mib\tcpu_pct\tpreview_bright\tpreview_moving\n")

    t0 = time.monotonic()
    s0 = lib.read_screen_timer()
    if s0 is None:
        time.sleep(1.0)
        s0 = lib.read_screen_timer() or 0
    _, _, _, prev_jiffies = lib.proc_metrics()
    prev_t = t0
    mid_exported = False
    max_pss = 0.0
    max_drift = 0.0
    timer_reads = 0
    preview_ok_samples = 0

    for m in range(1, minutes + 1):
        target_t = t0 + m * 60.0
        while time.monotonic() < target_t:
            time.sleep(min(2.0, max(0.1, target_t - time.monotonic())))

        now = time.monotonic()
        wall_s = now - t0
        screen_raw = lib.read_screen_timer()
        if screen_raw is not None:
            timer_reads += 1
            screen_elapsed = float(screen_raw - s0)
            drift_s = screen_elapsed - wall_s
            max_drift = max(max_drift, abs(drift_s))
        else:
            screen_elapsed = -1.0
            drift_s = 0.0
        sp = lib.total_spool_bytes()
        app_rss, tree_pss, obs_rss, jiffies = lib.proc_metrics()
        max_pss = max(max_pss, tree_pss)
        dt = max(1.0, now - prev_t)
        # Linux USER_HZ is 100 jiffies/sec
        cpu_pct = ((jiffies - prev_jiffies) / 100.0) / dt * 100.0
        prev_jiffies, prev_t = jiffies, now

        pb, pm, _, _ = lib.preview_check()
        if pb and pm:
            preview_ok_samples += 1

        row = f"{m}\t{wall_s:.1f}\t{screen_elapsed:.1f}\t{drift_s:+.1f}\t{sp}\t{app_rss:.1f}\t{tree_pss:.1f}\t{obs_rss:.1f}\t{cpu_pct:.1f}\t{int(pb)}\t{int(pm)}\n"
        with open(tsv_path, "a") as tsv:
            tsv.write(row)
        print(f"min {m:3d}/{minutes}: timer={screen_elapsed:.1f}s wall={wall_s:.1f}s drift={drift_s:+.1f}s spool={sp/1e6:.1f}MB pss={tree_pss:.1f}MiB cpu={cpu_pct:.1f}% prev={pb and pm}", flush=True)

        if m in (1, mid_min, minutes):
            lib.picture(f"long-min-{m:03d}")

        # Export the first half/hour WHILE recording continues
        if m == mid_min:
            before_mid_sp = lib.total_spool_bytes()
            mid_dest = "/rf/exports/long-mid.mp4"
            mid_exported = lib.export_mp4(mid_dest, name="long-mid-export", timeout_s=300)
            lib.key("ctrl+1", wait=1.5)
            after_mid_sp = lib.total_spool_bytes()
            mid_sz = int(lib.app_sh(f"stat -c %s '{mid_dest}' 2>/dev/null || echo 0").strip() or "0")
            lib.app_sh(f"rm -f '{mid_dest}'")
            lib.say(f"mid-run export succeeded at minute {m} ({mid_sz/1e6:.1f}MB) while recording kept growing ({before_mid_sp} -> {after_mid_sp})", mid_exported and mid_sz > 100_000 and after_mid_sp > before_mid_sp)

    lib.say(f"app stayed alive for all {minutes} minutes", lib.app_running())
    lib.say(
        f"on-screen timer stayed aligned with wall clock (reads={timer_reads}/{minutes} max_drift={max_drift:.1f}s)",
        timer_reads >= max(1, int(minutes * 0.8)) and max_drift <= max(8.0, minutes * 0.15),
    )
    lib.say(f"live preview stayed moving ({preview_ok_samples}/{minutes} samples)", preview_ok_samples >= max(1, int(minutes * 0.8)))

    # Stop OBS and export the entire recording
    lib.stop_obs()
    time.sleep(4)
    full_dest = "/rf/exports/long-full.mp4"
    exported = lib.export_mp4(full_dest, name="long-full-export", timeout_s=600)
    lib.say("exported full long recording", exported)
    if not exported:
        lib.finish("long")

    a = lib.analyze_app_mp4(full_dest)
    lib.app_sh(f"rm -f '{full_dest}'")
    with open(os.path.join(lib.OUT, "long-analysis.json"), "w") as f:
        json.dump(a, f, indent=2)

    expected_min_frames = int(minutes * 60 * 30 * 0.96)
    gop_drops = [c for c in a["cuts"] if c["delta"] < 0 or c["delta"] >= 15]
    max_delta = max((c["delta"] for c in a["cuts"]), default=1)
    lib.say(
        f"full export frame count and length match (frames={a['frame_count']} dur={a['duration_s']}s bad={a['bad_frames']})",
        a["frame_count"] >= expected_min_frames and a["bad_frames"] == 0 and abs(a["duration_s"] - a["expected_dur_s"]) <= 0.25,
    )
    lib.say(
        f"no dropped GOPs or backward jumps (gop_drops={len(gop_drops)} max_delta={max_delta} obs_dups={a['duplicates']})",
        len(gop_drops) == 0,
    )
    drift_ok = a["offset_drift_ms"] is not None and abs(a["offset_drift_ms"]) <= 60.0
    lib.say(
        f"flash-vs-beep sync held over full run (start={a['offset_start_ms']}ms mid={a['offset_mid_ms']}ms end={a['offset_end_ms']}ms drift={a['offset_drift_ms']}ms)",
        drift_ok,
    )
    lib.say(f"all seeks decoded ({a['seeks_ok']}/{a['seeks_total']})", a["seeks_ok"] == a["seeks_total"])
    lib.finish("long", f"minutes={minutes} frames={a['frame_count']} max_pss={max_pss:.1f}MiB max_drift={max_drift:.1f}s av_drift={a['offset_drift_ms']}ms")


if __name__ == "__main__":
    main()
