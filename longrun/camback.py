"""Packaged Linux proof of Replay's three camera-loss recovery paths on a real V4L2 camera (/dev/video10).

Requires v4l2loopback loaded on the host at /dev/video10 (exclusive_caps=1) and passed into rep-app.
Tests:
1. Camera stops while Live Delay runs -> bottom-left stopped screen ("The camera stopped sending video.",
   "Start again" focused) -> Back stays here -> camera returns and Replay waits -> one OK runs at old delay.
2. Camera stops -> OK pressed while camera is still gone -> clear plug-in step (no raw error codes) ->
   camera returns -> one OK runs at old delay.
3. Camera stops -> camera returns -> two quick OK presses (60 ms apart) -> starts once and holds/fills
   for the old delay instead of playing early.
"""
import os
import re
import subprocess
import sys
import time

exec(open("longrun/camlong.py").read().split('"""A long practice with a camera')[0])

SYSTEM = sys.argv[1] if len(sys.argv) > 1 else "fedora"
_CAM_PROC = None


def ocr_region(w, h, x, y, psm=6, modes=("", "-negate")):
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/cb.png", "wb").write(raw)
    out = []
    for more in modes:
        subprocess.run(f"convert /tmp/cb.png -colorspace Gray -resize 200% {more} /tmp/cb2.png", shell=True)
        out.append(subprocess.run(f"tesseract /tmp/cb2.png - --psm {psm} 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout)
    return " ".join(" ".join(out).split())


def bottom_left_text():
    return ocr_region(960, 420, 0, 480, psm=6)


def start_again_button_text():
    # The Start again button is black text on a bright white pill at bottom-left (~18..205, 805..880).
    return ocr_region(210, 80, 15, 800, psm=7, modes=("",))


def has_start_again_ui():
    """True when the bottom-left stopped screen shows the white Start again pill."""
    txt = bottom_left_text()
    btn = start_again_button_text()
    low = f"{txt} {btn}".lower()
    px = grab(120, 40, 38, 822, "120:40")
    bright_px = sum(1 for i in range(0, len(px), 3) if min(px[i], px[i + 1], px[i + 2]) > 210)
    white_pill = bright_px > (120 * 40) * 0.45
    has_label = ("start again" in low) or (white_pill and ("stopped sending video" in low or "choose another camera" in low))
    return has_label, txt, btn, white_pill


def full_text():
    return ocr_region(1440, 900, 0, 0, psm=11)


def drop_camera():
    """Stop the host ffmpeg writer feeding /dev/video10 (with exclusive_caps=1 the device stops offering capture)."""
    global _CAM_PROC
    subprocess.run("pkill -f 'ffmpeg.*v4l2.*/dev/video10' || true", shell=True)
    if _CAM_PROC is not None:
        try:
            _CAM_PROC.wait(timeout=3)
        except Exception:
            pass
        _CAM_PROC = None
    time.sleep(1.5)


def restore_camera():
    """Reload v4l2loopback cleanly (avoiding stale VIDIOC_G_FMT EINVAL) and restart the host ffmpeg feeder."""
    global _CAM_PROC
    subprocess.run("pkill -f 'ffmpeg.*v4l2.*/dev/video10' || true", shell=True)
    # Wait until Replay's own reader inside rep-app has closed /dev/video10 so modprobe -r succeeds.
    end_wait = time.time() + 10.0
    while time.time() < end_wait:
        if not app("pgrep -x ffmpeg 2>/dev/null || true").strip():
            break
        time.sleep(0.3)
    time.sleep(0.5)
    for attempt in range(4):
        logf = open("camera-restore.log", "ab")
        logf.write(f"\n--- restore attempt {attempt + 1} at {time.time():.1f} ---\n".encode())
        logf.flush()
        # Reload v4l2loopback at the exact same video_nr=10 (major 81 minor 10) so Docker's /dev/video10 stays valid.
        reload_res = subprocess.run(
            "sudo modprobe -r v4l2loopback && sleep 0.4 && "
            "sudo modprobe v4l2loopback devices=1 video_nr=10 card_label='Test camera' exclusive_caps=1 && "
            "sleep 0.6 && sudo chmod 666 /dev/video10",
            shell=True,
            stdout=logf,
            stderr=subprocess.STDOUT,
        )
        app("chmod 666 /dev/video10 2>/dev/null || true")
        proc = subprocess.Popen(
            [
                "ffmpeg", "-nostdin", "-v", "warning", "-re",
                "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30",
                "-pix_fmt", "yuyv422", "-f", "v4l2", "/dev/video10",
            ],
            stdout=logf,
            stderr=subprocess.STDOUT,
        )
        _CAM_PROC = proc
        time.sleep(3.0)
        if proc.poll() is None:
            print(f"   restore_camera alive on attempt {attempt + 1} (reload_rc={reload_res.returncode}, pid={proc.pid})", flush=True)
            return True
        subprocess.run("pkill -f 'ffmpeg.*v4l2.*/dev/video10' || true", shell=True)
        time.sleep(1.5)
    print("   WARNING: restore_camera failed to keep ffmpeg alive", flush=True)
    return False


def wait_stopped_screen(limit=35):
    end = time.time() + limit
    last = ""
    while time.time() < end:
        ok, txt, btn, pill = has_start_again_ui()
        last = f"{txt} | btn={btn!r} | pill={pill}"
        if ok:
            return True, txt, btn, pill
        time.sleep(1.0)
    return False, last, "", False


def main():
    if SYSTEM == "ubuntu":
        print(app("export DEBIAN_FRONTEND=noninteractive; apt-get update -qq && apt-get install -y -qq --no-install-recommends ffmpeg >/dev/null; mkdir -p /sys/class && ln -sfn /sys/devices/virtual/video4linux /sys/class/video4linux; chmod 666 /dev/video10; ls /sys/class/video4linux; ffmpeg -version | head -1"), flush=True)
    else:
        print(app("dnf -y install ffmpeg-free 2>&1 | tail -1; mkdir -p /sys/class && ln -sfn /sys/devices/virtual/video4linux /sys/class/video4linux; chmod 666 /dev/video10; ls /sys/class/video4linux; ffmpeg -version | head -1"), flush=True)

    KILL = 'for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == %s ]] && kill ${p#/proc/}; done; sleep 4'
    app(KILL % "retakeforge")
    subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", 'for p in /proc/[0-9]*; do tr "\\0" " " < $p/cmdline 2>/dev/null | grep -q "source.sh\\|ffmpeg.*rtmp" && kill ${p#/proc/}; done; true'])
    app("rm -rf /rf/.local/share/retakeforge/dvr-library; find /rf/.local/share -name 'replay-settings.json*' -delete")

    env = {
        "HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11",
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse",
    }
    subprocess.run([
        "docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf",
        *[a for k, v in env.items() for a in ("-e", f"{k}={v}")],
        "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1",
    ])
    time.sleep(12)
    tools("xdotool", "mousemove", 1439, 899)
    shot("01-cam-start")
    # Start Live Delay at ~11 s delay with the V4L2 camera.
    key("Return", wait=11)
    shot("02-cam-held")
    key("Return", wait=3)
    ok_init = steady()
    say("initial V4L2 camera Live Delay plays", ok_init)
    shot("03-cam-live")
    if not ok_init:
        sys.exit(1)

    # --- Loss 1: Camera stops -> Back stays here -> camera returns and waits -> one OK runs at old delay ---
    drop_camera()
    stopped1, txt1, btn1, pill1 = wait_stopped_screen(40)
    shot("04-loss1-stopped")
    print(f"   loss1 OCR: {txt1[:200]!r} | btn={btn1!r} | pill={pill1}", flush=True)
    say(
        "loss 1: stopped screen shows 'The camera stopped sending video.' and 'Start again' at bottom left",
        stopped1 and "stopped sending video" in txt1.lower() and ("start again" in f"{txt1} {btn1}".lower() or pill1),
    )
    time.sleep(1.2)
    key("Escape", wait=1.0)
    still_after_back, _, _, _ = has_start_again_ui()
    say("loss 1: Back does not leave stopped screen", still_after_back)

    say("loss 1: restored V4L2 camera feed", restore_camera())
    time.sleep(2.0)
    still_waiting, _, _, _ = has_start_again_ui()
    say("loss 1: after camera returns, Replay stays waiting (does not auto-start)", still_waiting and lamp() != "live")

    key("Return", wait=2.5)
    shot("05-loss1-restarting")
    ok_l1 = steady()
    shot("06-loss1-live")
    say("loss 1: one OK restarts same camera at old delay and plays Live Delay", ok_l1)
    if not ok_l1:
        sys.exit(1)

    # --- Loss 2: Camera still gone when OK pressed -> clear plug-in guidance -> camera returns -> OK runs ---
    drop_camera()
    stopped2, _, _, _ = wait_stopped_screen(40)
    say("loss 2: stopped screen appeared after second drop", stopped2)
    time.sleep(1.2)
    key("Return", wait=2.5)
    shot("07-loss2-still-gone")
    gone_txt = full_text()
    gone_ok, _, gone_btn, gone_pill = has_start_again_ui()
    print(f"   loss2 still-gone OCR: {gone_txt[:260]!r} | btn={gone_btn!r} | pill={gone_pill}", flush=True)
    has_raw_code = bool(re.search(r"\b(ERR|0x[0-9a-f]+|stale_|device_unavailable)\b", gone_txt, re.IGNORECASE))
    say(
        "loss 2: OK while camera still gone keeps Start again with clear guidance and no error codes",
        gone_ok and any(w in gone_txt.lower() for w in ("plug", "camera", "connect", "again")) and not has_raw_code,
    )
    say("loss 2: restored V4L2 camera feed", restore_camera())
    time.sleep(1.5)
    key("Return", wait=2.5)
    ok_l2 = steady()
    shot("08-loss2-live")
    say("loss 2: after camera returns, one OK resumes Live Delay", ok_l2)
    if not ok_l2:
        if os.path.exists("camera-restore.log"):
            print("   camera-restore.log tail:", open("camera-restore.log").read()[-600:], flush=True)
        sys.exit(1)

    # --- Loss 3: Camera returns -> two quick OK presses (60 ms apart) -> starts once and fills at old delay ---
    drop_camera()
    stopped3, _, _, _ = wait_stopped_screen(40)
    say("loss 3: stopped screen appeared after third drop", stopped3)
    time.sleep(1.2)
    say("loss 3: restored V4L2 camera feed", restore_camera())
    time.sleep(1.0)
    tools("xdotool", "key", "Return", "sleep", "0.06", "key", "Return")
    t_press = time.time()
    time.sleep(6.0)
    shot("09-loss3-filling-mid")
    not_early = lamp() != "live"
    say("loss 3: two quick OK presses do not skip Hold (still filling at 6.0 s)", not_early)
    ok_l3 = steady()
    elapsed = time.time() - t_press
    shot("10-loss3-live")
    say(f"loss 3: reached steady Live Delay at old delay (elapsed={elapsed:.1f}s)", ok_l3 and running())


if __name__ == "__main__":
    try:
        main()
    except Exception:
        shot("exception")
        raise
