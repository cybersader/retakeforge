#!/usr/bin/env python3
"""PR 92 slow-disk trial: real 1.65 s per .gopspool fdatasync delay on packaged Linux Creator Mode.

Uses a minimal LD_PRELOAD wrapper (/usr/local/lib/slowsync.so) that delays fdatasync()/fsync()
on *.gopspool files by the millisecond value in /tmp/slow_ms (0 ms baseline vs 1650 ms slow disk)
and logs every delayed sync to /rf/slowsync.log.

Covers:
  0. Normal-disk baseline (0 ms): Pause shows 'Capture paused' promptly, export intact.
  1. Slow-disk Pause (1650 ms/sync, ~20 s recording): Pause shows 'Capture paused' promptly,
     shows 'Saving the last seconds...' while draining, clears when done, 0 lost GOPs, clean export.
  2. Slow-disk Pause -> New Segment -> Resume -> speak -> Pause during drain:
     Segment 1 keeps all pre-pause GOPs, Segment 2 gets post-resume footage, clean export.
  3. Slow-disk Pause -> Rewind -> Resume while disk is behind (1650 ms/sync):
     last seconds before Pause are marked OUT (abandoned) and excluded from export;
     earlier footage and post-Resume footage are kept cleanly.
  4. Slow-disk window close while queued seconds are waiting (1650 ms/sync):
     app drains cleanly on close, reopens cleanly, plays and exports all footage with 0 lost GOPs.
"""
import json
import os
import subprocess
import sys
import time
import lib

SLOWSYNC_C = r'''
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static int read_delay_ms(void) {
    int fd = open("/tmp/slow_ms", O_RDONLY);
    if (fd < 0) return 0;
    char buf[32];
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n <= 0) return 0;
    buf[n] = '\0';
    int ms = atoi(buf);
    return ms > 0 ? ms : 0;
}

static void maybe_delay(int fd, const char *op) {
    char proc_path[64];
    char target[1024];
    snprintf(proc_path, sizeof(proc_path), "/proc/self/fd/%d", fd);
    ssize_t len = readlink(proc_path, target, sizeof(target) - 1);
    if (len <= 0) return;
    target[len] = '\0';
    const char *ext = ".gopspool";
    size_t elen = strlen(ext);
    if ((size_t)len < elen || strcmp(target + len - elen, ext) != 0) return;

    int ms = read_delay_ms();
    if (ms <= 0) return;

    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (long)(ms % 1000) * 1000000L;
    while (nanosleep(&ts, &ts) == -1 && errno == EINTR) {}

    struct timespec now;
    clock_gettime(CLOCK_REALTIME, &now);
    long long epoch_ms = (long long)now.tv_sec * 1000LL + now.tv_nsec / 1000000LL;
    int lfd = open("/rf/slowsync.log", O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (lfd >= 0) {
        char line[1200];
        int l = snprintf(line, sizeof(line), "%lld %s %d %s\n", epoch_ms, op, ms, target);
        if (l > 0) {
            ssize_t _w = write(lfd, line, (size_t)l);
            (void)_w;
        }
        close(lfd);
    }
}

int fdatasync(int fd) {
    static int (*real_fn)(int) = NULL;
    if (!real_fn) real_fn = dlsym(RTLD_NEXT, "fdatasync");
    maybe_delay(fd, "fdatasync");
    return real_fn(fd);
}

int fsync(int fd) {
    static int (*real_fn)(int) = NULL;
    if (!real_fn) real_fn = dlsym(RTLD_NEXT, "fsync");
    maybe_delay(fd, "fsync");
    return real_fn(fd);
}
'''


def install_slowsync():
    out = lib.app_sh(
        "if ! command -v gcc >/dev/null 2>&1; then "
        "if command -v apt-get >/dev/null 2>&1; then "
        "export DEBIAN_FRONTEND=noninteractive; apt-get -o Acquire::Retries=5 update -qq && "
        "apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends gcc libc6-dev >/dev/null; "
        "else dnf -y --setopt=retries=10 install gcc glibc-devel >/dev/null; fi; "
        "fi && gcc --version | head -1",
        user="0:0",
    )
    print("compiler:", out.strip(), flush=True)
    lib.app_sh(f"cat > /tmp/slowsync.c <<'EOF'\n{SLOWSYNC_C}\nEOF\ngcc -shared -fPIC -O2 /tmp/slowsync.c -ldl -o /usr/local/lib/slowsync.so && ls -l /usr/local/lib/slowsync.so", user="0:0")
    ok = "/usr/local/lib/slowsync.so" in lib.app_sh("test -s /usr/local/lib/slowsync.so && echo /usr/local/lib/slowsync.so")
    return ok


def set_slow_ms(ms):
    lib.app_sh(f"printf '%d\\n' {int(ms)} > /tmp/slow_ms && chmod 666 /tmp/slow_ms", user="0:0")


def clear_slow_log():
    lib.app_sh("rm -f /rf/slowsync.log && touch /rf/slowsync.log && chown 1000:1000 /rf/slowsync.log", user="0:0")


def count_slow_syncs():
    raw = lib.app_sh("wc -l < /rf/slowsync.log 2>/dev/null || echo 0").strip()
    try:
        return int(raw)
    except ValueError:
        return 0


def set_rewind_5s():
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


def fresh_app(label, slow_ms=0, rewind_5s=False):
    lib.stop_obs()
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app/projects /rf/.local/share/com.retakeforge.app/app-state.json /rf/exports/* 2>/dev/null || true")
    if rewind_5s:
        set_rewind_5s()
    set_slow_ms(slow_ms)
    clear_slow_log()
    lib.start_app(extra_env={"LD_PRELOAD": "/usr/local/lib/slowsync.so"})
    lib.say(f"{label}: created project", lib.create_project(label))
    lib.say(f"{label}: OBS connected", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.say(f"{label}: started recording", lib.start_recording(label))


def fast_preview_ocr():
    """Fast single-pass OCR (~0.15 s) on the Capture-Edit preview overlay region (1040..1435, 130..490)."""
    raw = lib.tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "395x360", "-i", ":99+1040,130", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        capture=True,
    ).stdout
    if not raw:
        return ""
    big = lib.tools(
        "convert", "-", "-channel", "R", "-separate", "+channel", "-resize", "200%", "-negate", "png:-",
        capture=True, input_bytes=raw,
    ).stdout
    if not big:
        return ""
    return lib.tools(
        "tesseract", "-", "-", "--psm", "6",
        capture=True, input_bytes=big, env={"OMP_THREAD_LIMIT": "1"},
    ).stdout.decode("utf8", "replace")


def wait_paused_feedback(timeout_s=6.0):
    """Return elapsed seconds until 'Capture paused' appears on the preview overlay, or None."""
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout_s:
        txt = fast_preview_ocr().lower()
        if "capture paused" in txt or "paused" in txt:
            return round(time.monotonic() - t0, 2)
        time.sleep(0.1)
    return None


def wait_saving_banner_cycle(label, appear_s=10.0, clear_s=45.0):
    """Watch for 'Saving the last seconds' to appear while draining and then clear."""
    saw_saving = False
    t0 = time.monotonic()
    while time.monotonic() - t0 < appear_s:
        txt = fast_preview_ocr().lower()
        if "saving the last" in txt or "last seconds" in txt:
            saw_saving = True
            lib.picture(f"{label}-saving-banner")
            break
        time.sleep(0.25)
    cleared = False
    t1 = time.monotonic()
    while time.monotonic() - t1 < clear_s:
        txt = fast_preview_ocr().lower()
        if "saving the last" not in txt and "last seconds" not in txt:
            cleared = True
            break
        time.sleep(0.5)
    return saw_saving, cleared, round(time.monotonic() - t0, 1)


def wait_drain_quiet(timeout_s=45.0):
    """Wait until slowsync.log stops growing for 2.5 s (all queued GOPs flushed)."""
    last_n = count_slow_syncs()
    stable_since = time.monotonic()
    end = time.monotonic() + timeout_s
    while time.monotonic() < end:
        cur = count_slow_syncs()
        if cur != last_n:
            last_n = cur
            stable_since = time.monotonic()
        elif time.monotonic() - stable_since >= 2.5:
            return last_n
        time.sleep(0.4)
    return count_slow_syncs()


def main():
    lib.say("compiled slowsync.so LD_PRELOAD helper", install_slowsync())

    # --- 0. Normal-disk baseline (0 ms) ---
    fresh_app("base", slow_ms=0)
    time.sleep(9)
    t_press = time.monotonic()
    lib.key("space", wait=0.05)
    base_lat = wait_paused_feedback(5.0)
    lib.picture("base-paused")
    lib.say(f"0 (normal disk): Pause showed 'Capture paused' promptly ({base_lat}s)", base_lat is not None and base_lat <= 3.0)
    lib.stop_obs()
    time.sleep(2.0)
    ok0 = lib.export_mp4("/rf/exports/slow-base.mp4", name="base-export")
    a0 = lib.analyze_app_mp4("/rf/exports/slow-base.mp4") if ok0 else None
    lib.say(
        f"0 (normal disk): clean export (frames={a0['frame_count'] if a0 else 0} bad={a0['bad_frames'] if a0 else -1})",
        a0 is not None and a0["frame_count"] >= 210 and a0["bad_frames"] == 0 and a0["seeks_ok"] == a0["seeks_total"],
    )

    # --- 1. Slow-disk Pause (1.65 s per .gopspool fdatasync, ~20 s recording) ---
    fresh_app("s1-pause", slow_ms=1650)
    time.sleep(20)
    syncs_before_pause = count_slow_syncs()
    lib.key("space", wait=0.05)
    slow_lat = wait_paused_feedback(6.0)
    lib.say(
        f"1 (slow disk Pause): 'Capture paused' appeared promptly ({slow_lat}s, syncs_at_press={syncs_before_pause})",
        slow_lat is not None and slow_lat <= 4.0,
    )
    saw_saving, cleared, drain_s = wait_saving_banner_cycle("s1-pause", appear_s=10.0, clear_s=45.0)
    syncs_after_pause = wait_drain_quiet(35.0)
    lib.picture("s1-pause-drained")
    print(f"   s1 slowsyncs: at_press={syncs_before_pause} after_drain={syncs_after_pause} banner_s={drain_s}", flush=True)
    lib.say(
        f"1 (slow disk Pause): showed 'Saving the last seconds...' and cleared (saw={saw_saving} cleared={cleared} queued_syncs={syncs_after_pause - syncs_before_pause})",
        saw_saving and cleared and syncs_after_pause > syncs_before_pause and syncs_after_pause >= 14,
    )
    lib.stop_obs()
    time.sleep(2.5)
    set_slow_ms(0)
    ok1 = lib.export_mp4("/rf/exports/slow-s1.mp4", name="s1-export")
    a1 = lib.analyze_app_mp4("/rf/exports/slow-s1.mp4") if ok1 else None
    if a1:
        with open(os.path.join(lib.OUT, "s1-analysis.json"), "w") as f:
            json.dump(a1, f, indent=2)
    gop_drops1 = [c for c in (a1["cuts"] if a1 else []) if c["delta"] < 0 or c["delta"] >= 15]
    lib.say(
        f"1 (slow disk Pause): 0 lost GOPs and clean export (frames={a1['frame_count'] if a1 else 0} gop_drops={len(gop_drops1)} bad={a1['bad_frames'] if a1 else -1})",
        a1 is not None and a1["frame_count"] >= 510 and len(gop_drops1) == 0 and a1["bad_frames"] == 0 and a1["seeks_ok"] == a1["seeks_total"],
    )
    if a1:
        lib.check_av_and_held(a1)

    # --- 2. Slow-disk Pause -> New Segment -> Resume -> speak -> Pause during drain ---
    # Warm 8 s at 0 ms so Segment 1 is substantial, then enable 1650 ms slow disk for 5.5 s
    # so ~2 GOPs (~3.3 s) are queued behind the disk when Pause -> New Segment -> Resume runs.
    fresh_app("s2-newseg", slow_ms=0)
    time.sleep(8)
    set_slow_ms(1650)
    time.sleep(5.5)
    syncs_s2_press = count_slow_syncs()
    lib.key("space", wait=0.35)
    lib.picture("s2-paused-draining")
    lib.key("n", wait=0.35)
    lib.key("space", wait=0.35)
    time.sleep(7.0)
    lib.key("space", wait=0.4)
    syncs_s2_end = wait_drain_quiet(35.0)
    lib.picture("s2-after-drain")
    lib.stop_obs()
    time.sleep(2.5)
    set_slow_ms(0)
    proj2 = lib.read_project()
    if proj2:
        with open(os.path.join(lib.OUT, "s2-project.json"), "w") as f:
            json.dump(proj2, f, indent=2)
    segs2 = (proj2 or {}).get("segments", [])
    seg1_ms = sum(lib.take_dur_ms(t) for t in segs2[0].get("takes", []) if t.get("state") == "active") if len(segs2) >= 1 else 0
    seg2_ms = sum(lib.take_dur_ms(t) for t in segs2[1].get("takes", []) if t.get("state") == "active") if len(segs2) >= 2 else 0
    print(f"   s2 segments={len(segs2)} seg1_ms={seg1_ms} seg2_ms={seg2_ms} syncs={syncs_s2_press}->{syncs_s2_end}", flush=True)
    lib.say(
        f"2 (slow Pause->NewSeg->Resume): Segment 1 kept all pre-pause GOPs and Segment 2 got post-resume speech (segs={len(segs2)} seg1={seg1_ms}ms seg2={seg2_ms}ms)",
        len(segs2) >= 2 and seg1_ms >= 11500 and seg2_ms >= 4000 and syncs_s2_end > syncs_s2_press,
    )
    ok2 = lib.export_mp4("/rf/exports/slow-s2.mp4", name="s2-export")
    a2 = lib.analyze_app_mp4("/rf/exports/slow-s2.mp4") if ok2 else None
    lib.say(
        f"2 (slow Pause->NewSeg->Resume): exported MP4 clean (frames={a2['frame_count'] if a2 else 0} bad={a2['bad_frames'] if a2 else -1} cuts={a2['cuts'] if a2 else None})",
        a2 is not None and a2["frame_count"] >= 460 and a2["bad_frames"] == 0 and a2["seeks_ok"] == a2["seeks_total"],
    )

    # --- 3. Slow-disk Pause -> Rewind -> Resume while disk is behind ---
    # 10 s at 0 ms + 5.5 s at 1650 ms -> ~2 GOPs (~3.3 s) queued behind disk at Pause press.
    # Press Pause, Rewind 5 s, Resume while disk is draining -> last ~5 s before Pause MUST be marked OUT!
    fresh_app("s3-rewind", slow_ms=0, rewind_5s=True)
    time.sleep(10)
    set_slow_ms(1650)
    time.sleep(5.5)
    syncs_s3_press = count_slow_syncs()
    lib.key("space", wait=0.35)
    lib.key("shift+r", wait=0.35)
    lib.key("space", wait=0.35)
    time.sleep(7.0)
    lib.key("space", wait=0.4)
    syncs_s3_end = wait_drain_quiet(35.0)
    lib.picture("s3-rewind-after-drain")
    lib.stop_obs()
    time.sleep(2.5)
    set_slow_ms(0)
    proj3 = lib.read_project()
    if proj3:
        with open(os.path.join(lib.OUT, "s3-project.json"), "w") as f:
            json.dump(proj3, f, indent=2)
    takes3 = [t for s in (proj3 or {}).get("segments", []) for t in s.get("takes", [])]
    ab3 = [t for t in takes3 if t.get("state") == "abandoned"]
    act3 = [t for t in takes3 if t.get("state") == "active" and lib.take_dur_ms(t) > 0]
    ab3_ms = sum(lib.take_dur_ms(t) for t in ab3)
    t3_summary = [(t.get("id"), t.get("state"), lib.take_dur_ms(t)) for t in takes3]
    print(f"   s3 takes={t3_summary} syncs={syncs_s3_press}->{syncs_s3_end}", flush=True)
    lib.say(
        f"3 (slow Pause->Rewind->Resume): last seconds marked OUT while disk was behind (ab={len(ab3)} ab_ms={ab3_ms} active={len(act3)} takes={t3_summary})",
        len(ab3) >= 1 and 3000 <= ab3_ms <= 8000 and len(act3) >= 2 and lib.take_dur_ms(act3[0]) >= 7500 and syncs_s3_end > syncs_s3_press,
    )
    ok3 = lib.export_mp4("/rf/exports/slow-s3.mp4", name="s3-export")
    a3 = lib.analyze_app_mp4("/rf/exports/slow-s3.mp4") if ok3 else None
    if a3:
        with open(os.path.join(lib.OUT, "s3-analysis.json"), "w") as f:
            json.dump(a3, f, indent=2)
    # Check exported MP4 has 1 cut across the ~5 s rewound OUT tail + pause gap (delta >= 120 frames) and 0 bad frames.
    lib.say(
        f"3 (slow Pause->Rewind->Resume): export keeps prefix & post-resume and omits OUT tail (frames={a3['frame_count'] if a3 else 0} cuts={a3['cuts'] if a3 else None} bad={a3['bad_frames'] if a3 else -1})",
        a3 is not None and a3["frame_count"] >= 400 and len(a3["cuts"]) == 1 and a3["cuts"][0]["delta"] >= 120 and a3["bad_frames"] == 0 and a3["seeks_ok"] == a3["seeks_total"],
    )

    # --- 4. Slow-disk window close while queued seconds are waiting (1650 ms/sync) ---
    # 11 s at 1650 ms -> ~4 GOPs (~6.6 s of drain, cleanly inside PR 92's 10 s exit drain budget).
    fresh_app("s4-close", slow_ms=1650)
    time.sleep(11.0)
    syncs_s4_close = count_slow_syncs()
    lib.key("space", wait=0.35)
    lib.picture("s4-before-close")
    lib.close_window()
    exited = False
    t_close = time.monotonic()
    while time.monotonic() - t_close < 28.0:
        if not lib.app_running():
            exited = True
            break
        time.sleep(0.5)
    close_elapsed = round(time.monotonic() - t_close, 1)
    syncs_s4_after = count_slow_syncs()
    print(f"   s4 close exited={exited} elapsed={close_elapsed}s syncs={syncs_s4_close}->{syncs_s4_after}", flush=True)
    lib.say(
        f"4 (slow disk close during drain): drained queued seconds and exited cleanly ({close_elapsed}s, syncs={syncs_s4_close}->{syncs_s4_after})",
        exited and syncs_s4_after > syncs_s4_close,
    )
    lib.stop_obs()
    time.sleep(1.5)
    set_slow_ms(0)
    lib.start_app()
    reopened = lib.open_existing_project("s4-reopen")
    played, luma, diff, refused = lib.play_take(row=0, label="s4-reopen-play")
    ok4 = lib.export_mp4("/rf/exports/slow-s4.mp4", name="s4-export")
    a4 = lib.analyze_app_mp4("/rf/exports/slow-s4.mp4") if ok4 else None
    gop_drops4 = [c for c in (a4["cuts"] if a4 else []) if c["delta"] < 0 or c["delta"] >= 15]
    lib.say(
        f"4 (slow disk close during drain): reopened, played (luma={luma} diff={diff}), and exported with 0 lost GOPs (frames={a4['frame_count'] if a4 else 0} gop_drops={len(gop_drops4)})",
        reopened and played and a4 is not None and a4["frame_count"] >= 270 and len(gop_drops4) == 0 and a4["bad_frames"] == 0 and a4["seeks_ok"] == a4["seeks_total"],
    )

    # Save slowsync.log for inspection
    raw_log = lib.app_sh("cat /rf/slowsync.log 2>/dev/null || true")
    with open(os.path.join(lib.OUT, "slowsync.log"), "w") as f:
        f.write(raw_log)

    lib.finish("slowdisk")


if __name__ == "__main__":
    main()
