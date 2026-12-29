#!/usr/bin/env python3
"""Case 2: Disk full during a Take on an isolated 85 MiB tmpfs, then room again, Start Recording, and export."""
import json
import os
import time
import lib

SMALL = "/rf/small"


def main():
    # Confirm /rf/small is an isolated small tmpfs, never the runner disk
    df_line = lib.app_sh(f"df -Pm {SMALL} | tail -n 1").strip().split()
    size_mb = int(df_line[1]) if len(df_line) >= 2 and df_line[1].isdigit() else 999999
    lib.say(f"isolated small volume mounted at {SMALL} ({size_mb} MiB)", 10 <= size_mb <= 120)
    if size_mb > 120:
        lib.finish("diskfull", "missing SMALL_DISK_MB mount")

    lib.stop_app()
    lib.app_sh(f"rm -rf {SMALL}/* {SMALL}/.[!.]* 2>/dev/null || true")
    lib.start_app(xdg_data_home=SMALL)
    lib.say("OBS connected and streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.say("created project on small volume", lib.create_project("diskfull"))
    lib.say("started recording on small volume", lib.start_recording("diskfull-1"))

    bright, moving, luma, diff = lib.preview_check()
    lib.say(f"live preview moving before disk fills (luma={luma} diff={diff})", bright and moving)

    time.sleep(9)
    before_bytes = lib.total_spool_bytes(SMALL)
    lib.picture("diskfull-before-fill")
    lib.say(f"first part wrote footage ({before_bytes} bytes)", before_bytes > 500_000)

    # Fill the isolated volume completely
    lib.app_sh(f"dd if=/dev/zero of={SMALL}/filler.bin bs=1M 2>/dev/null || true; dd if=/dev/zero of={SMALL}/filler2.bin bs=4K 2>/dev/null || true")
    time.sleep(10)
    lib.picture("diskfull-while-full")
    txt = lib.ocr_text().lower()
    saw_stop = ("disk is full" in txt) or ("recording stopped" in txt) or ("no space" in txt)
    lib.say(f"screen reported recording stopped on full disk", saw_stop)

    # Confirm footage stopped growing while disk is full
    full_bytes_1 = lib.total_spool_bytes(SMALL)
    time.sleep(4)
    full_bytes_2 = lib.total_spool_bytes(SMALL)
    lib.say(f"footage stopped growing while full ({full_bytes_1} -> {full_bytes_2})", full_bytes_2 == full_bytes_1)

    # Pressing Start Recording while still full must NOT resume recording
    lib.click_text(["Start Recording"], limit=5, name="diskfull-start-while-full", wait=2.5)
    after_denied = lib.total_spool_bytes(SMALL)
    lib.say(f"Start Recording refused while still full ({after_denied} bytes)", after_denied == full_bytes_2)

    # Make room again and press Start Recording without restarting OBS
    lib.app_sh(f"rm -f {SMALL}/filler.bin {SMALL}/filler2.bin")
    time.sleep(1.5)
    restarted = lib.start_recording("diskfull-2", limit=15)
    lib.say("Start Recording succeeded after making room (without restarting OBS)", restarted)
    time.sleep(9)
    after_room_bytes = lib.total_spool_bytes(SMALL)
    lib.picture("diskfull-second-take")
    lib.say(f"second Take grew after making room ({full_bytes_2} -> {after_room_bytes} bytes)", after_room_bytes > full_bytes_2 + 500_000)

    lib.stop_obs()
    time.sleep(3)

    dest = "/rf/exports/diskfull.mp4"
    exported = lib.export_mp4(dest, name="diskfull-export")
    lib.say("exported diskfull.mp4", exported)
    if not exported:
        lib.finish("diskfull")

    local_mp4 = os.path.join(lib.OUT, "diskfull.mp4")
    lib.copy_from_app(dest, local_mp4)
    a = lib.analyze_mp4(local_mp4)
    with open(os.path.join(lib.OUT, "diskfull-analysis.json"), "w") as f:
        json.dump(a, f, indent=2)

    lib.say(f"both parts exported cleanly (frames={a['frame_count']}, cuts={len(a['cuts'])})", a["frame_count"] >= 450 and len(a["cuts"]) == 1 and a["duplicates"] == 0)
    lib.say(f"all seeks decoded ({a['seeks_ok']}/{a['seeks_total']})", a["seeks_ok"] == a["seeks_total"])

    lib.finish("diskfull", f"frames={a['frame_count']} dur={a['duration_s']}s")


if __name__ == "__main__":
    main()
