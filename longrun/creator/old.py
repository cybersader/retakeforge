#!/usr/bin/env python3
"""Case 7: A project made with public v0.1.0-alpha.18 opens, plays, and exports in the new package with unchanged footage and Takes."""
import json
import os
import sys
import time
import lib


def take_signature(proj):
    sig = []
    for s in proj.get("segments", []):
        takes = []
        for t in s.get("takes", []):
            takes.append((t.get("id"), t.get("state"), t.get("buffer_range")))
        sig.append((s.get("id"), s.get("name"), takes))
    return sig


def main():
    if len(sys.argv) < 3:
        print("usage: old.py <new_package_path> <ubuntu|fedora>", file=sys.stderr)
        sys.exit(2)
    new_pkg = sys.argv[1]
    system = sys.argv[2]
    old_tag = os.environ.get("OLD_TAG", "v0.1.0-alpha.18")
    short_tag = old_tag.split("alpha.")[-1] if "alpha." in old_tag else old_tag
    proj_name = f"old-a{short_tag}"

    # setup.sh already installed the old package (for example alpha.18 or alpha.16)
    lib.stop_app()
    lib.start_app()
    lib.say("OBS connected and streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.say(f"{old_tag} created project", lib.create_project(proj_name))
    lib.say(f"{old_tag} started recording", lib.start_recording(proj_name))

    # Two segments + a retry (12s per kept Take so playback lasts well past the motion check)
    time.sleep(7)
    lib.key("r", wait=1.0)
    time.sleep(12)
    lib.key("n", wait=1.0)
    time.sleep(12)
    lib.picture(f"{proj_name}-recorded")

    lib.stop_obs()
    time.sleep(3)

    old_exp = f"/rf/exports/{proj_name}.mp4"
    ok_old = lib.export_mp4(old_exp, name=f"{proj_name}-export")
    lib.say(f"{old_tag} exported baseline MP4", ok_old)
    old_proj = lib.read_project()
    old_spools = lib.spool_files()
    old_sig = take_signature(old_proj) if old_proj else []
    old_a = lib.analyze_app_mp4(old_exp) if ok_old else None

    lib.stop_app()
    time.sleep(2)

    # Upgrade in-place to the new package on the SAME /rf user directory
    lib.install_pkg_in_app(new_pkg, system)
    lib.start_app()
    reopened = lib.open_existing_project(proj_name)
    lib.say(f"new package reopened the {old_tag} project", reopened)

    # Verify the reopened Segment/Take list shows real non-zero Take lengths (never 00:00).
    import re as _re
    time.sleep(1.5)
    raw_list = lib.picture(f"reopened-lengths-{proj_name}")
    list_ws = [
        tok[0] for tok in lib.words(raw_list, fast=True)
        if tok[0] != "|" and 520 <= tok[1] <= 1030 and 100 <= tok[2] <= 620
    ]
    list_txt = " ".join(list_ws)
    durs = _re.findall(r"\b\d{1,2}:\d{2}\b", list_txt)
    nonzero_durs = [d for d in durs if d not in ("0:00", "00:00")]
    zero_durs = [d for d in durs if d in ("0:00", "00:00")]
    lib.say(
        f"{old_tag} reopened Take list shows real non-zero lengths (durs={durs}, text={list_txt[:140]!r})",
        len(nonzero_durs) >= 2 and len(zero_durs) == 0,
    )

    # Click Play on the second Take row (first Good Take after Retry) in Segment 1 and verify playback works
    played, luma, diff, refused = lib.play_take(row=1, label=f"new-{proj_name}-take")
    lib.say(f"old Take plays in new package (luma={luma} diff={diff} refused={refused})", played)

    new_exp = f"/rf/exports/new-{proj_name}.mp4"
    ok_new = lib.export_mp4(new_exp, name=f"new-{proj_name}-export")
    lib.say("new package exported old project", ok_new)

    new_proj = lib.read_project()
    new_spools = lib.spool_files()
    new_sig = take_signature(new_proj) if new_proj else []

    lib.say(f"footage files unchanged by SHA-256 ({len(old_spools)} files)", old_spools == new_spools and len(old_spools) >= 1)
    lib.say("Segments and Takes stayed identical", old_sig == new_sig and len(old_sig) >= 2)

    if ok_old and ok_new and old_a is not None:
        new_a = lib.analyze_app_mp4(new_exp)
        # alpha.18's older exporter compressed timestamps and could drop ~6-10 frames on muxing;
        # next/alpha.19 must preserve every frame cleanly with identical start/end counters and zero drops.
        old_set = set(c for c in old_a["counters"] if c >= 0)
        new_set = set(c for c in new_a["counters"] if c >= 0)
        preserved = (
            new_a["frame_count"] >= old_a["frame_count"]
            and new_a["bad_frames"] == 0
            and new_a["duplicates"] == 0
            and len(new_a["cuts"]) == 0
            and abs(new_a["duration_s"] - new_a["expected_dur_s"]) <= 0.15
            and new_a["first_counter"] == old_a["first_counter"]
            and new_a["last_counter"] == old_a["last_counter"]
            and old_set.issubset(new_set)
        )
        lib.say(
            f"exported pictures preserved cleanly (new={new_a['frame_count']} old={old_a['frame_count']} dur={new_a['duration_s']}s seeks={new_a['seeks_ok']}/{new_a['seeks_total']})",
            preserved and new_a["seeks_ok"] == new_a["seeks_total"],
        )

    lib.finish("old")


if __name__ == "__main__":
    main()
