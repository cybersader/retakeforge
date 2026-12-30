#!/usr/bin/env python3
"""Packaged Fedora/Ubuntu playback smoothness probe for old and new Creator projects.

Usage:
  playprobe.py <reps> <new_pkg> <ubuntu|fedora> [old16_pkg]

Expects setup.sh to have already installed v0.1.0-alpha.18 inside the app container.
Samples raw RGB frames every 0.4s (zero OCR during playback) and decodes the 14-bit
counter barcode (with 7-segment RGB fallback) afterwards across:
  1. alpha.18 -> new package (after playing once in alpha.18 to populate legacy fmp4_cache):
     Take 1, Take 2, Segment 2, Take 2 scrubber jump, Export-Prep assembled preview, Library.
  2. new -> new package:
     Take 1, Rewind replacement Take, Rewind scrubber jump.
  3. alpha.16 -> new package (when old16_pkg is provided):
     Take 1, Take 2, Take 2 scrubber jump.
"""
import json
import os
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lib


def find_blue_box(rgb, w, h, min_w=160, min_h=90):
    xs, ys = [], []
    step = 2 if w * h > 160000 else 1
    for y in range(0, h, step):
        row = y * w * 3
        for x in range(0, w, step):
            o = row + x * 3
            r, g, b = rgb[o], rgb[o + 1], rgb[o + 2]
            if b > 95 and b > r + 40 and g > r + 20:
                xs.append(x)
                ys.append(y)
    if len(xs) < (60 if step == 2 else 200):
        return None
    xs.sort()
    ys.sort()
    n = len(xs)
    x0, x1 = xs[int(n * 0.01)], xs[int(n * 0.99)]
    y0, y1 = ys[int(n * 0.01)], ys[int(n * 0.99)]
    bw, bh = x1 - x0 + 1, y1 - y0 + 1
    if bw < min_w or bh < min_h:
        return None
    return x0, y0, bw, bh


SEG_MAP = {
    (1, 1, 1, 1, 1, 1, 0): "0",
    (0, 1, 1, 0, 0, 0, 0): "1",
    (1, 1, 0, 1, 1, 0, 1): "2",
    (1, 1, 1, 1, 0, 0, 1): "3",
    (0, 1, 1, 0, 0, 1, 1): "4",
    (1, 0, 1, 1, 0, 1, 1): "5",
    (1, 0, 1, 1, 1, 1, 1): "6",
    (1, 1, 1, 0, 0, 0, 0): "7",
    (1, 1, 1, 1, 1, 1, 1): "8",
    (1, 1, 1, 1, 0, 1, 1): "9",
}


def decode_7seg(rgb, w, h, box):
    if not box:
        return -1
    bx0, by0, bw, bh = box
    pts = [(16, 3), (31, 15), (31, 41), (16, 53), (3, 41), (3, 15), (16, 28)]
    digits = []
    for d in range(5):
        dx = 160 + d * 46
        dy = 110
        bits = []
        for ox, oy in pts:
            cx = bx0 + int(((dx + ox) / 640.0) * bw)
            cy = by0 + int(((dy + oy) / 360.0) * bh)
            best = 0
            for py in range(max(0, cy - 1), min(h, cy + 2)):
                for px in range(max(0, cx - 1), min(w, cx + 2)):
                    o = (py * w + px) * 3
                    v = (rgb[o] + rgb[o + 1] + rgb[o + 2]) // 3
                    if v > best:
                        best = v
            bits.append(1 if best > 165 else 0)
        ch = SEG_MAP.get(tuple(bits))
        if ch is None:
            return -1
        digits.append(ch)
    return int("".join(digits))


def decode_counter(rgb, w, h, box):
    if not box:
        return -1
    bx0, by0, bw, bh = box
    word = 0
    ok = True
    for bit in range(16):
        cx = bx0 + int(((128 + bit * 24 + 12) / 640.0) * bw)
        y1 = by0 + int((20.0 / 360.0) * bh)
        y2 = by0 + int((48.0 / 360.0) * bh)
        if not (0 <= cx < w and 0 <= y1 < h and 0 <= y2 < h):
            ok = False
            break
        o1 = (y1 * w + cx) * 3
        o2 = (y2 * w + cx) * 3
        v1 = (rgb[o1] + rgb[o1 + 1] + rgb[o1 + 2]) // 3
        v2 = (rgb[o2] + rgb[o2 + 1] + rgb[o2 + 2]) // 3
        if abs(v1 - v2) < 50:
            ok = False
            break
        if v1 > v2:
            word |= (1 << bit)
    if ok and (word & 1) == 1 and ((word >> 15) & 1) == 0:
        return (word >> 1) & 0x3FFF
    return decode_7seg(rgb, w, h, box)


def find_thumb_x(rgb, w, h, y0, y1):
    xs = []
    for y in range(max(0, y0), min(h, y1)):
        row = y * w * 3
        for x in range(45, min(w - 75, 315)):
            o = row + x * 3
            if rgb[o] > 220 and rgb[o + 1] > 220 and rgb[o + 2] > 220:
                xs.append(x)
    return (sum(xs) // len(xs)) if len(xs) >= 8 else None


def analyze_samples(proj, label, rep, raw_samples, w, h, thumb_y=None):
    box = next((find_blue_box(f, w, h) for _, f in raw_samples if len(f) == w * h * 3), None)
    trace = []
    prev_f = None
    moving_steps = 0
    for ts, f in raw_samples:
        ctr = decode_counter(f, w, h, box) if len(f) == w * h * 3 else -1
        thumb = find_thumb_x(f, w, h, thumb_y[0], thumb_y[1]) if (thumb_y and len(f) == w * h * 3) else None
        if prev_f is not None and len(f) == len(prev_f):
            stride = 12 if len(f) > 500000 else 3
            d = sum(abs(f[k] - prev_f[k]) for k in range(0, len(f), stride)) / (len(f) / stride)
            if d > 0.15:
                moving_steps += 1
        prev_f = f
        trace.append([round(ts, 2), ctr, thumb])

    valid = [(r[0], r[1], r[2]) for r in trace if r[1] >= 0]
    unique = len({v[1] for v in valid})
    first = valid[0][1] if valid else -1
    last = valid[-1][1] if valid else -1
    span = (max(v[1] for v in valid) - min(v[1] for v in valid)) if valid else 0
    thumbs = [r[2] for r in trace if r[2] is not None]
    thumb_span = (max(thumbs) - min(thumbs)) if len(thumbs) >= 2 else 0

    max_still = 0.0
    i = 0
    while i < len(trace):
        c = trace[i][1]
        if c < 0:
            i += 1
            continue
        j = i
        while j + 1 < len(trace) and trace[j + 1][1] == c:
            j += 1
        run_thumbs = [trace[k][2] for k in range(i, j + 1) if trace[k][2] is not None]
        thumb_moved = bool(run_thumbs and (max(run_thumbs) - min(run_thumbs)) >= 10)
        is_tail = (j == len(trace) - 1) and (c == last) and (not thumb_moved)
        if not is_tail and j > i:
            dur = trace[j][0] - trace[i][0]
            if dur > max_still:
                max_still = dur
        i = j + 1

    rec = {
        "proj": proj,
        "take": label,
        "rep": rep,
        "samples": len(trace),
        "decoded": len(valid),
        "unique": unique,
        "span_frames": span,
        "max_standstill_s": round(max_still, 2),
        "first": first,
        "last": last,
        "thumb_span_px": thumb_span,
        "moving_steps": moving_steps,
        "box": list(box) if box else None,
        "trace": trace,
    }
    tr_str = ", ".join(f"{r[0]:.1f}:{r[1]}" for r in (trace[:6] + trace[-4:] if len(trace) > 10 else trace))
    print(
        f"PLAY {proj} {label} #{rep:02d}: samples={len(trace)} decoded={len(valid)} unique={unique} "
        f"span={span} standstill={max_still:.2f}s first={first} last={last} thumb={thumb_span}px "
        f"steps={moving_steps}/{max(0, len(trace)-1)} trace=[{tr_str}]",
        flush=True,
    )
    return rec


def summarize(proj, label, recs):
    u = [r["unique"] for r in recs]
    st = [r["max_standstill_s"] for r in recs]
    sp = [r["span_frames"] for r in recs]
    bad = sum(1 for r in recs if r["unique"] < 4 or r["max_standstill_s"] >= 2.5 or r["span_frames"] < 60)
    summary = (
        f"{proj} {label}: plays={len(recs)} frozen_or_stalled={bad}/{len(recs)} "
        f"unique={min(u)}..{max(u)} (med {int(statistics.median(u))}) "
        f"span={min(sp)}..{max(sp)} standstill={min(st)}..{max(st)}s"
    )
    print("SUMMARY " + summary, flush=True)
    lib.say(summary, bad == 0)
    return bad


def grab_series(x, y, w, h, dur_s, interval_s=0.4):
    t0 = time.monotonic()
    out = []
    nxt = t0
    while True:
        now = time.monotonic()
        if now - t0 >= dur_s:
            break
        if now < nxt:
            time.sleep(nxt - now)
        ts = time.monotonic() - t0
        rgb = lib.grab_rgb(w, h, x, y)
        out.append((ts, rgb))
        nxt = time.monotonic() + interval_s
    return out


def probe_capture_take(proj, label, row, reps, dur_s=10.5, seek_at=None):
    raw = lib.picture()
    icons = lib.find_play_icons(raw)
    if len(icons) <= row:
        lib.picture(f"{proj}-{label}-missing-row")
        lib.say(f"{proj} {label}: found play icon row {row} (only {len(icons)})", False)
        return []
    tx, ty = icons[row]
    recs = []
    for rep in range(1, reps + 1):
        lib.key("Escape", wait=0.4)
        lib.click_xy(tx, ty, wait=0.0)
        lib.tools("xdotool", "mousemove", "1430", "890")
        t0 = time.monotonic()
        if seek_at is not None:
            time.sleep(seek_at)
            lib.click_xy(1220, 516, wait=0.0)
            lib.tools("xdotool", "mousemove", "1430", "890")
            time.sleep(0.5)
        raw_samples = []
        nxt = time.monotonic() + 0.4
        while time.monotonic() - t0 < dur_s:
            now = time.monotonic()
            if now < nxt:
                time.sleep(nxt - now)
            ts = time.monotonic() - t0
            raw_samples.append((ts, lib.grab_rgb(390, 375, 1045, 160)))
            nxt = time.monotonic() + 0.4
        if rep == 1:
            lib.picture(f"{proj}-{label}-rep1")
        recs.append(analyze_samples(proj, label, rep, raw_samples, 390, 375, thumb_y=(340, 372)))
    lib.key("Escape", wait=0.5)
    summarize(proj, label, recs)
    return recs


def probe_export_prep(proj, label, reps=5, dur_s=10.5):
    lib.focus_retakeforge()
    lib.key("Escape", wait=0.4)
    lib.key("ctrl+4", wait=1.5)
    lib.tools("xdotool", "mousemove", "1430", "890")
    lib.wait_text(["SEGMENTS & CHAPTERS", "Assembled preview", "Export MP4"], limit=15, name=f"{proj}-export-ready")
    recs = []
    vp_x, vp_y, vp_w, vp_h = 260, 90, 920, 360
    tight_box = None
    for rep in range(1, reps + 1):
        lib.key("Escape", wait=0.5)
        lib.key("space", wait=0.5)
        lib.tools("xdotool", "mousemove", "1430", "890")
        if tight_box is None:
            for _ in range(10):
                probe = lib.grab_rgb(vp_w, vp_h, vp_x, vp_y)
                b = find_blue_box(probe, vp_w, vp_h) if len(probe) == vp_w * vp_h * 3 else None
                if b:
                    bx, by, bw, bh = b
                    pad = 12
                    cx = max(0, vp_x + bx - pad)
                    cy = max(0, vp_y + by - pad)
                    cw = ((min(1440 - cx, bw + 2 * pad)) // 2) * 2
                    ch = ((min(900 - cy, bh + 2 * pad)) // 2) * 2
                    tight_box = (cx, cy, cw, ch)
                    print(f"EXPORT_VP_BOX {proj}: {tight_box}", flush=True)
                    break
                time.sleep(0.4)
        gx, gy, gw, gh = tight_box or (vp_x, vp_y, vp_w, vp_h)
        raw_samples = grab_series(gx, gy, gw, gh, dur_s, interval_s=0.4)
        if rep == 1:
            lib.picture(f"{proj}-{label}-rep1")
        recs.append(analyze_samples(proj, label, rep, raw_samples, gw, gh))
    lib.key("Escape", wait=0.5)
    summarize(proj, label, recs)
    return recs


def probe_library(proj, label, reps=5, dur_s=10.0):
    lib.focus_retakeforge()
    lib.key("Escape", wait=0.4)
    clicked = lib.click_text(["Library"], limit=10, name=f"{proj}-open-lib", region=(640, 20, 780, 72), wait=1.8)
    if not clicked:
        lib.click_xy(700, 44, wait=1.8)
    lib.wait_text(["Library", "Segment", "Take"], limit=15, name=f"{proj}-lib-gallery")
    raw = lib.picture()
    _, card_pos, _ = lib.find_in_image(raw, ["Take 2", "Take 1", "Segment 1", "Segment 2"], region=(10, 150, 1400, 820))
    if not card_pos:
        card_pos = (475, 354)
    print(f"LIBRARY_CARD {proj}: pos={card_pos}", flush=True)
    recs = []
    vp_x, vp_y, vp_w, vp_h = 10, 80, 1420, 620
    tight_box = None
    for rep in range(1, reps + 1):
        lib.click_xy(card_pos[0], card_pos[1], wait=0.8)
        lib.tools("xdotool", "mousemove", "1430", "890")
        if tight_box is None:
            # Wait for the full-width Watch viewport (bw >= 900) rather than gallery card thumbnails.
            for _ in range(15):
                probe = lib.grab_rgb(vp_w, vp_h, vp_x, vp_y)
                b = find_blue_box(probe, vp_w, vp_h, min_w=900, min_h=380) if len(probe) == vp_w * vp_h * 3 else None
                if b:
                    bx, by, bw, bh = b
                    pad = 12
                    cx = max(0, vp_x + bx - pad)
                    cy = max(0, vp_y + by - pad)
                    cw = ((min(1440 - cx, bw + 2 * pad)) // 2) * 2
                    ch = ((min(900 - cy, bh + 2 * pad)) // 2) * 2
                    tight_box = (cx, cy, cw, ch)
                    print(f"LIBRARY_VP_BOX {proj}: {tight_box}", flush=True)
                    break
                time.sleep(0.4)
        gx, gy, gw, gh = tight_box or (vp_x, vp_y, vp_w, vp_h)
        raw_samples = grab_series(gx, gy, gw, gh, dur_s, interval_s=0.4)
        if rep == 1:
            lib.picture(f"{proj}-{label}-rep1")
        recs.append(analyze_samples(proj, label, rep, raw_samples, gw, gh))
        # Return to Library gallery via top-left "< Library" button
        lib.click_xy(42, 48, wait=1.0)
    summarize(proj, label, recs)
    return recs


def record_three_takes(name, add_mark=True, with_rewind=False):
    lib.say(f"{name}: created project", lib.create_project(name=name))
    lib.say(f"{name}: started OBS", lib.start_obs(keyint=1))
    lib.say(f"{name}: started recording", lib.start_recording(name=name))
    time.sleep(5.0)
    if add_mark:
        lib.key("m", wait=0.4)
    time.sleep(11.0)
    lib.key("r", wait=0.6)
    time.sleep(13.0)
    if with_rewind:
        lib.key("shift+r", wait=0.6)
        time.sleep(12.0)
    lib.key("n", wait=0.6)
    time.sleep(13.0)
    lib.stop_obs()
    time.sleep(3.0)
    lib.picture(f"{name}-recorded")


def main():
    if len(sys.argv) < 4:
        print("usage: playprobe.py <reps> <new_pkg> <ubuntu|fedora> [old16_pkg]", file=sys.stderr)
        sys.exit(2)
    reps = int(sys.argv[1])
    new_pkg = sys.argv[2]
    system = sys.argv[3]
    old16_pkg = sys.argv[4] if len(sys.argv) > 4 else ""
    all_recs = []

    # ---------------- Phase 1: v0.1.0-alpha.18 -> new package ----------------
    print(f"=== PHASE 1: alpha.18 -> new package ({reps} plays each) ===", flush=True)
    old18_xdg = "/rf/old18-data"
    lib.app_sh(f"rm -rf {old18_xdg} && mkdir -p {old18_xdg}")
    lib.stop_app()
    lib.start_app(xdg_data_home=old18_xdg)
    record_three_takes("old18", add_mark=True, with_rewind=False)
    # Play Take 1 once inside alpha.18 so alpha.18 writes legacy disk fmp4_cache entries (slot_ms=0).
    raw = lib.picture()
    icons = lib.find_play_icons(raw)
    if icons:
        lib.click_xy(icons[0][0], icons[0][1], wait=4.0)
        lib.picture("old18-cached-in-a18")
        lib.key("Escape", wait=0.5)
    lib.stop_app()

    lib.install_pkg_in_app(new_pkg, system)
    lib.start_app(xdg_data_home=old18_xdg)
    lib.say("alpha.18 project reopened in new package", lib.open_existing_project(name="old18-reopen"))
    lib.picture("old18-reopened-in-new")

    all_recs += probe_capture_take("old18-in-new", "take1-row0", row=0, reps=reps, dur_s=10.5)
    all_recs += probe_capture_take("old18-in-new", "take2-row1", row=1, reps=reps, dur_s=10.5)
    all_recs += probe_capture_take("old18-in-new", "seg2-row2", row=2, reps=reps, dur_s=10.5)
    all_recs += probe_capture_take("old18-in-new", "take2-seek", row=1, reps=reps, dur_s=9.5, seek_at=2.2)
    all_recs += probe_export_prep("old18-in-new", "export-prep", reps=reps, dur_s=10.5)
    all_recs += probe_library("old18-in-new", "library", reps=reps, dur_s=10.0)
    lib.stop_app()

    # ---------------- Phase 2: new project in new package ----------------
    print(f"=== PHASE 2: new project in new package ({reps} plays each) ===", flush=True)
    new_xdg = "/rf/new-data"
    lib.app_sh(f"rm -rf {new_xdg} && mkdir -p {new_xdg}")
    lib.start_app(xdg_data_home=new_xdg)
    record_three_takes("newproj", add_mark=True, with_rewind=True)
    raw = lib.picture()
    icons = lib.find_play_icons(raw)
    print(f"NEW_PROJECT play icons: {len(icons)} {icons}", flush=True)
    repl_row = min(3, max(0, len(icons) - 1))
    all_recs += probe_capture_take("new-in-new", "take1-row0", row=0, reps=reps, dur_s=10.5)
    all_recs += probe_capture_take("new-in-new", "rewind-repl", row=repl_row, reps=reps, dur_s=10.5)
    all_recs += probe_capture_take("new-in-new", "rewind-seek", row=repl_row, reps=reps, dur_s=9.5, seek_at=2.2)
    lib.stop_app()

    # ---------------- Phase 3: v0.1.0-alpha.16 -> new package ----------------
    if old16_pkg and os.path.exists(old16_pkg):
        print(f"=== PHASE 3: alpha.16 -> new package ({reps} plays each) ===", flush=True)
        base16 = os.path.basename(old16_pkg)
        subprocess.run(["docker", "cp", old16_pkg, f"{lib.APP}:/tmp/{base16}"], check=True)
        if system == "fedora":
            lib.app_sh(f"rpm -Uvh --oldpackage --replacepkgs --replacefiles /tmp/{base16}", user="0:0")
        else:
            lib.app_sh(f"dpkg --force-downgrade -i /tmp/{base16}", user="0:0")
        old16_xdg = "/rf/old16-data"
        lib.app_sh(f"rm -rf {old16_xdg} && mkdir -p {old16_xdg}")
        lib.start_app(xdg_data_home=old16_xdg)
        lib.say("alpha.16 created project", lib.create_project(name="old16"))
        lib.say("alpha.16 started OBS", lib.start_obs(keyint=1))
        lib.say("alpha.16 started recording", lib.start_recording(name="old16"))
        time.sleep(12.0)
        lib.key("r", wait=0.6)
        time.sleep(12.0)
        lib.stop_obs()
        time.sleep(3.0)
        lib.picture("old16-recorded")
        lib.stop_app()

        lib.install_pkg_in_app(new_pkg, system)
        lib.start_app(xdg_data_home=old16_xdg)
        lib.say("alpha.16 project reopened in new package", lib.open_existing_project(name="old16-reopen"))
        lib.picture("old16-reopened-in-new")
        all_recs += probe_capture_take("old16-in-new", "take1-row0", row=0, reps=reps, dur_s=10.5)
        all_recs += probe_capture_take("old16-in-new", "take2-row1", row=1, reps=reps, dur_s=10.5)
        all_recs += probe_capture_take("old16-in-new", "take2-seek", row=1, reps=reps, dur_s=9.5, seek_at=2.2)
        lib.stop_app()

    out_path = os.path.join(lib.OUT, f"playprobe-{system}.json")
    with open(out_path, "w") as f:
        json.dump(all_recs, f)
    lib.finish("playprobe", f"plays={len(all_recs)}")


if __name__ == "__main__":
    main()
