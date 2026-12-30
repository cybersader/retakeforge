#!/usr/bin/env python3
"""Case random: Seeded random recording actions (default 20 minutes, 1 to 4 s apart) checked against an independent book."""
import json
import os
import sys
import time
import lib

WRAP = lib.SOURCE_FRAMES  # 7200 frames (240 s)


class SeededRng:
    """Deterministic 64-bit SplitMix64 PRNG so the same seed always yields the exact same presses."""

    def __init__(self, seed):
        self.state = int(seed) & 0xFFFFFFFFFFFFFFFF

    def next_u64(self):
        self.state = (self.state + 0x9E3779B97F4A7C15) & 0xFFFFFFFFFFFFFFFF
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & 0xFFFFFFFFFFFFFFFF
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & 0xFFFFFFFFFFFFFFFF
        return z ^ (z >> 31)

    def random(self):
        return (self.next_u64() >> 11) / float(1 << 53)

    def uniform(self, a, b):
        return a + (b - a) * self.random()

    def weighted_choice(self, items):
        total = sum(w for _, w in items)
        r = self.random() * total
        acc = 0.0
        for val, w in items:
            acc += w
            if r <= acc:
                return val
        return items[-1][0]


def write_settings():
    root = lib.data_root()
    lib.app_sh(f"mkdir -p {root}")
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
    lib.app_sh(f"cat > {root}/settings.json <<'EOF'\n{json.dumps(data, indent=2)}\nEOF")


def unwrap_export_spans(spans):
    """Convert wrapped (mod 7200) export spans into monotonic unwrapped frame intervals [(lo, hi), ...]."""
    out = []
    if not spans:
        return out
    base = 0
    prev_end = spans[0][0]
    for start_c, end_c, count in spans:
        # Advance base across mod-7200 wrap for forward-only gaps (< 240 s)
        if out and start_c < prev_end:
            base += WRAP
        lo = base + start_c
        hi = lo + max(0, count - 1)
        # If the span itself wrapped past 7200, keep base aligned for next span
        if end_c < start_c:
            base += WRAP
        out.append((lo, hi))
        prev_end = end_c
    return out


def frame_in_intervals(frame_idx, intervals, tol=60):
    for lo, hi in intervals:
        if lo - tol <= frame_idx <= hi + tol:
            return True
    return False


def frame_strictly_inside(frame_idx, intervals, margin=60):
    for lo, hi in intervals:
        if lo + margin <= frame_idx <= hi - margin:
            return True
    return False


def format_minimal_presses(presses, center_idx, radius=4):
    lo = max(0, center_idx - radius)
    hi = min(len(presses), center_idx + radius + 1)
    parts = [f"#{p['idx']}@{p['t']:.1f}s:{p['action']}({p['key']})" for p in presses[lo:hi]]
    return " -> ".join(parts)


def main():
    minutes = int(sys.argv[1]) if len(sys.argv) > 1 else 20
    seed = int(sys.argv[2]) if len(sys.argv) > 2 else (int(time.time()) % 1_000_000)
    rng = SeededRng(seed)
    print(f"random rehearsal starting: minutes={minutes} seed={seed}", flush=True)

    lib.stop_obs()
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app /rf/exports/* 2>/dev/null || true")
    write_settings()
    lib.start_app()
    lib.say("created project", lib.create_project("random"))
    lib.say("OBS connected and streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.say("started recording", lib.start_recording("random"))

    # Let the first Take establish cleanly before random presses begin
    t0 = time.monotonic()
    time.sleep(3.5)

    paused = False
    # Each take holds one or more spans (pause+resume continues the same Take when pause_creates_segment=false).
    segments = [[{"spans": [[0.0, None]], "state": "active", "press_idx": 0}]]
    presses = []
    rewind_s = 5.0

    def cur_take():
        return segments[-1][-1]

    def close_cur_span(t_now):
        if cur_take()["spans"] and cur_take()["spans"][-1][1] is None:
            cur_take()["spans"][-1][1] = t_now

    end_t = t0 + minutes * 60.0
    idx = 0
    while time.monotonic() < end_t:
        wait_s = rng.uniform(1.0, 4.0)
        rem = end_t - time.monotonic()
        if rem <= 0:
            break
        time.sleep(min(wait_s, rem))
        if time.monotonic() >= end_t:
            break

        if not lib.app_running():
            break

        if paused:
            act = rng.weighted_choice([("resume", 80), ("rewind", 20)])
        else:
            act = rng.weighted_choice([
                ("new_take", 20),
                ("retry", 15),
                ("new_seg", 15),
                ("discard", 15),
                ("rewind", 15),
                ("pause", 10),
                ("marker", 5),
                ("chapter", 5),
            ])

        key_map = {
            "new_take": "t",
            "retry": "r",
            "new_seg": "n",
            "discard": "x",
            "rewind": "shift+r",
            "pause": "space",
            "resume": "space",
            "marker": "m",
            "chapter": "c",
        }
        k = key_map[act]
        idx += 1
        rel_t = time.monotonic() - t0
        lib.key(k, wait=0.15)
        presses.append({"idx": idx, "t": round(rel_t, 2), "action": act, "key": k})

        # Update independent ground-truth book
        if act == "new_take":
            close_cur_span(rel_t)
            segments[-1].append({"spans": [[rel_t, None]], "state": "active", "press_idx": idx})
        elif act == "retry":
            close_cur_span(rel_t)
            cur_take()["state"] = "alternative"
            segments[-1].append({"spans": [[rel_t, None]], "state": "active", "press_idx": idx})
        elif act == "new_seg":
            close_cur_span(rel_t)
            segments.append([{"spans": [[rel_t, None]], "state": "active", "press_idx": idx}])
        elif act == "discard":
            close_cur_span(rel_t)
            cur_take()["state"] = "discarded"
            segments[-1].append({"spans": [[rel_t, None]], "state": "active", "press_idx": idx})
        elif act == "pause":
            close_cur_span(rel_t)
            paused = True
        elif act == "resume":
            if cur_take()["state"] != "active":
                segments[-1].append({"spans": [[rel_t, None]], "state": "active", "press_idx": idx})
            else:
                cur_take()["spans"].append([rel_t, None])
            paused = False
        elif act == "rewind":
            ct = cur_take()
            if not paused:
                close_cur_span(rel_t)
            if ct["state"] == "active" and ct["spans"]:
                last_s, last_e = ct["spans"][-1]
                if last_e is not None:
                    dur = last_e - last_s
                    if dur > rewind_s + 0.5:
                        cut_t = last_e - rewind_s
                        ct["spans"][-1][1] = cut_t
                        segments[-1].append({"spans": [[cut_t, last_e]], "state": "abandoned", "press_idx": idx})
                    elif len(ct["spans"]) == 1:
                        ct["state"] = "abandoned"
                    else:
                        ct["spans"].pop()
                        segments[-1].append({"spans": [[last_s, last_e]], "state": "abandoned", "press_idx": idx})
            if not paused:
                segments[-1].append({"spans": [[rel_t, None]], "state": "active", "press_idx": idx})

        if idx % 40 == 0:
            print(f"random progress: t={rel_t:.0f}s/{minutes*60}s presses={idx} segs={len(segments)} paused={paused}", flush=True)

    # Close out cleanly with a short final active span
    if paused:
        rel_t = time.monotonic() - t0
        lib.key("space", wait=0.2)
        idx += 1
        presses.append({"idx": idx, "t": round(rel_t, 2), "action": "resume", "key": "space"})
        if cur_take()["state"] != "active":
            segments[-1].append({"spans": [[rel_t, None]], "state": "active", "press_idx": idx})
        else:
            cur_take()["spans"].append([rel_t, None])
        paused = False
    time.sleep(4.0)
    t_end = time.monotonic() - t0
    close_cur_span(t_end)

    alive = lib.app_running()
    lib.picture("random-before-stop")
    lib.say(f"app stayed alive through {len(presses)} random presses ({minutes} min)", alive)

    lib.stop_obs()
    time.sleep(3.5)

    with open(os.path.join(lib.OUT, "random-presses.json"), "w") as f:
        json.dump({"seed": seed, "minutes": minutes, "presses": presses, "segments": segments}, f, indent=2)

    if not alive:
        print("MINIMAL PRESSES (tail before crash): " + format_minimal_presses(presses, len(presses) - 1, radius=8), flush=True)
        lib.finish("random", f"seed={seed} minutes={minutes} presses={len(presses)}")

    dest = "/rf/exports/random.mp4"
    exported = lib.export_mp4(dest, name="random-export", timeout_s=300)
    lib.say("exported random.mp4", exported)
    if not exported:
        print("MINIMAL PRESSES (tail before export failure): " + format_minimal_presses(presses, len(presses) - 1, radius=8), flush=True)
        lib.finish("random", f"seed={seed} minutes={minutes} presses={len(presses)}")

    a = lib.analyze_app_mp4(dest)
    with open(os.path.join(lib.OUT, "random-analysis.json"), "w") as f:
        json.dump(a, f, indent=2)

    # Compare export against project.json and independent book
    proj = lib.read_project()
    if proj is not None:
        with open(os.path.join(lib.OUT, "random-project.json"), "w") as f:
            json.dump(proj, f, indent=2)
    proj_active_ms = 0
    proj_active_takes = 0
    for s in (proj or {}).get("segments", []):
        for t in s.get("takes", []):
            d_ms = lib.take_dur_ms(t)
            if t.get("state") == "active" and d_ms > 0:
                proj_active_ms += d_ms
                proj_active_takes += 1
    proj_active_s = proj_active_ms / 1000.0

    all_spans = [
        {"start": sp[0], "end": sp[1], "state": t["state"], "press_idx": t["press_idx"]}
        for seg in segments
        for t in seg
        for sp in t["spans"]
        if sp[1] is not None and sp[1] > sp[0]
    ]
    kept_takes = [t for t in all_spans if t["state"] == "active"]
    dropped_takes = [t for t in all_spans if t["state"] != "active"]
    book_kept_s = sum(t["end"] - t["start"] for t in kept_takes)
    cut_boundaries = len(dropped_takes) + sum(1 for p in presses if p["action"] == "pause")

    bad_cuts = [c for c in a["cuts"] if c["delta"] <= 0]
    dur_err = abs(a["duration_s"] - a["expected_dur_s"])
    # Without CFR duplication, held pictures at cuts can stretch container duration slightly past frame_count/30.
    dur_tol = max(0.35, a.get("held_frames", 0) * 0.05)
    lib.say(
        f"export decoded cleanly (frames={a['frame_count']} bad={a['bad_frames']} dups={a['duplicates']} "
        f"held={a.get('held_frames', 0)} backward_cuts={len(bad_cuts)} dur_err={dur_err:.3f}s)",
        a["frame_count"] > 0 and a["bad_frames"] == 0 and a["duplicates"] == 0 and len(bad_cuts) == 0 and dur_err <= dur_tol,
    )
    lib.check_av_and_held(a)
    lib.say(f"all seeks decoded ({a['seeks_ok']}/{a['seeks_total']})", a["seeks_ok"] == a["seeks_total"])

    proj_vs_exp_err = abs(proj_active_s - a["duration_s"])
    lib.say(
        f"export duration matches project active Takes (export={a['duration_s']:.1f}s project={proj_active_s:.1f}s diff={proj_vs_exp_err:.1f}s)",
        proj_vs_exp_err <= max(3.0, proj_active_takes * 0.25),
    )

    book_tol_s = max(10.0, cut_boundaries * 1.6)
    book_diff_s = abs(a["duration_s"] - book_kept_s)
    lib.say(
        f"export duration matches independent book (export={a['duration_s']:.1f}s book={book_kept_s:.1f}s diff={book_diff_s:.1f}s tol={book_tol_s:.1f}s)",
        book_diff_s <= book_tol_s,
    )

    # Frame-level check of long kept and long dropped spans against unwrapped export spans
    intervals = unwrap_export_spans(a.get("spans", []))
    missing_kept = []
    leaked_dropped = []
    if intervals and kept_takes:
        # Anchor wall time to unwrapped frame counter using the final active Take's end
        anchor_frame = intervals[-1][1]
        anchor_t = kept_takes[-1]["end"]
        for t in kept_takes:
            if t["end"] - t["start"] >= 6.0:
                mid_t = 0.5 * (t["start"] + t["end"])
                est_frame = anchor_frame - round((anchor_t - mid_t) * 30.0)
                if not frame_in_intervals(est_frame, intervals, tol=90):
                    missing_kept.append(t)
        for t in dropped_takes:
            if t["end"] - t["start"] >= 6.5:
                mid_t = 0.5 * (t["start"] + t["end"])
                est_frame = anchor_frame - round((anchor_t - mid_t) * 30.0)
                if frame_strictly_inside(est_frame, intervals, margin=75):
                    leaked_dropped.append(t)

    lib.say(
        f"book kept spans (>=6s) present and dropped spans (>=6.5s) absent (missing_kept={len(missing_kept)} leaked_dropped={len(leaked_dropped)})",
        len(missing_kept) == 0 and len(leaked_dropped) == 0,
    )

    if lib.FAILS > 0:
        first_bad = (missing_kept or leaked_dropped)
        if first_bad:
            p_idx = first_bad[0]["press_idx"]
            print("MINIMAL PRESSES (around first book mismatch): " + format_minimal_presses(presses, p_idx, radius=4), flush=True)
        else:
            print("MINIMAL PRESSES (tail of sequence): " + format_minimal_presses(presses, len(presses) - 1, radius=6), flush=True)

    lib.finish(
        "random",
        f"seed={seed} minutes={minutes} presses={len(presses)} frames={a['frame_count']} "
        f"dur={a['duration_s']}s book={book_kept_s:.1f}s ts_drift={a['offset_drift_ms']}ms raw_drift={a['offset_raw_drift_ms']}ms",
    )


if __name__ == "__main__":
    main()
