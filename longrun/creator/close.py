#!/usr/bin/env python3
"""Case 3: Closing during recording, pause, and export, plus SIGKILL after 9 s, then reopen, play, and export."""
import json
import os
import time
import lib


def reset_home():
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app /rf/exports/* 2>/dev/null || true")


def play_recovered_take(label):
    """Open the recovered project from the picker, click Play on its Take, and confirm preview moves."""
    if not lib.open_existing_project(label):
        return False, 0.0, 0.0, False
    return lib.play_take(row=0, label=label)


def main():
    lib.say("OBS connected and streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))

    # A. Close window cleanly during recording
    reset_home()
    lib.start_app()
    lib.say("A: created project", lib.create_project("close-rec"))
    lib.say("A: started recording", lib.start_recording("close-rec"))
    time.sleep(9)
    lib.picture("close-rec-before")
    lib.close_window()
    exited = False
    for _ in range(30):
        if not lib.app_running():
            exited = True
            break
        time.sleep(0.5)
    lib.say("A: app exited cleanly on window close during recording", exited)
    lib.stop_obs()
    time.sleep(1.5)
    lib.start_app()
    played, luma, diff, refused = play_recovered_take("close-rec")
    lib.say(f"A: reopened Take plays (luma={luma} diff={diff} refused={refused})", played)
    ok_exp = lib.export_mp4("/rf/exports/close-rec.mp4", name="close-rec-export")
    lib.say("A: exported after close-during-recording", ok_exp)
    if ok_exp:
        local = os.path.join(lib.OUT, "close-rec.mp4")
        lib.copy_from_app("/rf/exports/close-rec.mp4", local)
        a = lib.analyze_mp4(local)
        lib.say(f"A: export decoded cleanly (frames={a['frame_count']})", a["frame_count"] >= 210 and a["seeks_ok"] == a["seeks_total"])

    # B. Close window cleanly during pause
    lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800)
    reset_home()
    lib.start_app()
    lib.say("B: created project", lib.create_project("close-pause"))
    lib.say("B: started recording", lib.start_recording("close-pause"))
    time.sleep(9)
    lib.key("space", wait=1.0)
    lib.picture("close-pause-paused")
    lib.close_window()
    exited = False
    for _ in range(30):
        if not lib.app_running():
            exited = True
            break
        time.sleep(0.5)
    lib.say("B: app exited cleanly on window close during pause", exited)
    lib.stop_obs()
    time.sleep(1.5)
    lib.start_app()
    played, luma, diff, refused = play_recovered_take("close-pause")
    lib.say(f"B: reopened paused Take plays (luma={luma} diff={diff} refused={refused})", played)
    ok_exp = lib.export_mp4("/rf/exports/close-pause.mp4", name="close-pause-export")
    lib.say("B: exported after close-during-pause", ok_exp)
    if ok_exp:
        local = os.path.join(lib.OUT, "close-pause.mp4")
        lib.copy_from_app("/rf/exports/close-pause.mp4", local)
        a = lib.analyze_mp4(local)
        lib.say(f"B: export decoded cleanly (frames={a['frame_count']})", a["frame_count"] >= 210 and a["seeks_ok"] == a["seeks_total"])

    # C. Close window during an export overwriting an existing file (using the 9s Take already open from B)
    sentinel = "/rf/exports/existing.mp4"
    lib.app_sh(f"head -c 524288 /dev/urandom > {sentinel}")
    sha_before = lib.app_sh(f"sha256sum {sentinel} | cut -d' ' -f1").strip()
    # Install a disposable slow-ffmpeg wrapper in /usr/local/bin ONLY for this sub-test so export stays open
    lib.app_sh(
        'cat > /usr/local/bin/ffmpeg <<\'EOF\'\n#!/bin/sh\ncase " $* " in\n  *" -i "*) exec /usr/bin/ffmpeg -readrate 0.15 "$@" ;;\n  *) exec /usr/bin/ffmpeg "$@" ;;\nesac\nEOF\nchmod 0755 /usr/local/bin/ffmpeg',
        user="0:0",
    )
    try:
        saw_ff = lib.export_mp4(sentinel, name="close-export", close_during=True)
        time.sleep(3)
    finally:
        lib.app_sh("rm -f /usr/local/bin/ffmpeg", user="0:0")
    ff_left = "yes" in lib.app_sh("pgrep -x ffmpeg >/dev/null && echo yes || true")
    sha_after = lib.app_sh(f"sha256sum {sentinel} | cut -d' ' -f1").strip()
    leftovers = lib.app_sh("ls /rf/exports/ | grep -v '^existing\\.mp4$\\|^close-' || true").strip()
    lib.say(f"C: saw ffmpeg running before closing mid-export", saw_ff)
    lib.say(f"C: no orphan ffmpeg left after closing during export", not ff_left)
    lib.say(f"C: existing MP4 untouched by SHA-256 ({sha_before[:12]} == {sha_after[:12]})", sha_before == sha_after and len(sha_before) == 64)
    lib.say(f"C: no temporary export files left beside target ({leftovers!r})", leftovers == "")

    # D. Force-kill (SIGKILL) after 9 s of recording
    lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800)
    reset_home()
    lib.start_app()
    lib.say("D: created project", lib.create_project("kill9"))
    lib.say("D: started recording", lib.start_recording("kill9"))
    time.sleep(9.5)
    lib.picture("kill9-before")
    lib.kill_app()
    lib.stop_obs()
    time.sleep(1.5)
    lib.start_app()
    played, luma, diff, refused = play_recovered_take("kill9")
    lib.say(f"D: SIGKILL-recovered 9 s Take plays cleanly (luma={luma} diff={diff} refused={refused})", played)
    ok_exp = lib.export_mp4("/rf/exports/close-kill.mp4", name="kill9-export")
    lib.say("D: exported SIGKILL-recovered Take", ok_exp)
    if ok_exp:
        local = os.path.join(lib.OUT, "close-kill.mp4")
        lib.copy_from_app("/rf/exports/close-kill.mp4", local)
        a = lib.analyze_mp4(local)
        lib.say(f"D: export decoded cleanly (frames={a['frame_count']})", a["frame_count"] >= 210 and a["seeks_ok"] == a["seeks_total"])

    lib.finish("close")


if __name__ == "__main__":
    main()
