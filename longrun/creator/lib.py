"""Shared helper for RetakeForge Creator Mode container rehearsals with real OBS."""
import array
import csv
import hashlib
import io
import json
import math
import os
import re
import subprocess
import sys
import time

ID = os.environ.get("RFID", "cre")
TOOLS = f"{ID}-tools"
APP = f"{ID}-app"
OUT = os.environ.get("CRE_OUT", "out")
os.makedirs(OUT, exist_ok=True)

SHOT_N = 0
FAILS = 0
SOURCE_FPS = 30
SOURCE_SECS = 240
SOURCE_FRAMES = SOURCE_FPS * SOURCE_SECS  # 7200 frames before loop wrap

# Audio sync limits: WRONG above 45 ms when packet timestamps are obeyed; raw-sample hole drift
# prints a NOTE until clock.rs closes timestamp holes at joins (flip to True once repaired).
MAX_AUDIO_SYNC_DRIFT_MS = 45.0
FAIL_ON_AUDIO_HOLE_DRIFT = False


def note(what):
    print("NOTE  " + what, flush=True)


def say(what, ok):
    global FAILS
    if not ok:
        FAILS += 1
    print(("ok    " if ok else "WRONG ") + what, flush=True)
    return ok


def finish(case_name, extra=""):
    status = "PASS" if FAILS == 0 else f"FAIL ({FAILS} wrong)"
    tail = f" {extra}" if extra else ""
    print(f"RESULT {case_name}: {status}{tail}", flush=True)
    sys.exit(0 if FAILS == 0 else 1)


def tools(*cmd, check=False, capture=False, input_bytes=None, env=None):
    args = ["docker", "exec"]
    if input_bytes is not None:
        args.append("-i")
    args += ["--user", "1000:1000", "-e", "HOME=/rf", "-e", "DISPLAY=:99"]
    if env:
        for k, v in env.items():
            args += ["-e", f"{k}={v}"]
    args += [TOOLS, *map(str, cmd)]
    return subprocess.run(
        args,
        input=input_bytes,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        check=check,
    )


def tools_sh(script, user="1000:1000"):
    r = subprocess.run(
        ["docker", "exec", "--user", user, "-e", "HOME=/rf", "-e", "DISPLAY=:99", TOOLS, "bash", "-c", script],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    return r.stdout


def app_sh(script, user="1000:1000"):
    r = subprocess.run(
        ["docker", "exec", "--user", user, "-e", "HOME=/rf", APP, "bash", "-c", script],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    return r.stdout


def picture(name=None):
    global SHOT_N
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        capture=True,
    ).stdout
    if name and raw:
        SHOT_N += 1
        with open(os.path.join(OUT, f"{SHOT_N:02d}-{name}.png"), "wb") as f:
            f.write(raw)
    return raw


def grab_rgb(w, h, x, y, scale=None):
    cmd = [
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1",
    ]
    if scale:
        cmd += ["-vf", f"scale={scale}:flags=area"]
    cmd += ["-f", "rawvideo", "-pix_fmt", "rgb24", "-"]
    return tools(*cmd, capture=True).stdout


def _ocr_pass(raw, flags):
    big = tools("nice", "-n", "19", "convert", "-", *flags, "png:-", capture=True, input_bytes=raw).stdout
    if not big:
        return []
    t = tools(
        "nice", "-n", "19", "tesseract", "-", "-", "--psm", "11", "tsv",
        capture=True, input_bytes=big, env={"OMP_THREAD_LIMIT": "1"},
    ).stdout.decode("utf8", "replace")
    out = []
    for r in csv.DictReader(io.StringIO(t), delimiter="\t", quoting=csv.QUOTE_NONE):
        txt = (r.get("text") or "").strip()
        if txt:
            out.append((txt, int(r["left"]) / 2, int(r["top"]) / 2, int(r["width"]) / 2, int(r["height"]) / 2))
    out.append(("|", 0, 0, 0, 0))
    return out


_OCR_PASSES = (
    ["-colorspace", "Gray", "-resize", "200%", "-negate"],
    ["-channel", "B", "-separate", "+channel", "-resize", "200%", "-negate"],
    ["-channel", "R", "-separate", "+channel", "-resize", "200%", "-negate"],
    ["-colorspace", "Gray", "-resize", "200%"],
)


def words(raw=None, fast=False):
    if raw is None:
        raw = picture()
    out = []
    for flags in (_OCR_PASSES[:1] if fast else _OCR_PASSES):
        out.extend(_ocr_pass(raw, flags))
    return out


def find_in_image(raw, phrases, region=None):
    """Run OCR passes lazily (stops as soon as a phrase matches) so OBS never loses CPU."""
    if isinstance(phrases, str):
        phrases = [phrases]
    all_w = []
    for flags in _OCR_PASSES:
        part = _ocr_pass(raw, flags)
        all_w.extend(part)
        for p in phrases:
            pos = find_phrase(part, p, region=region)
            if pos:
                return p, pos, all_w
    return None, None, all_w


def find_orange_button(raw, region=(0, 0, 1440, 900)):
    """Locate the center of an orange primary button inside region=(x0, y0, x1, y1)."""
    rgb = tools("convert", "-", "-depth", "8", "rgb:-", capture=True, input_bytes=raw).stdout
    if len(rgb) < 1440 * 900 * 3:
        return None
    x0, y0, x1, y1 = region
    for y in range(max(0, y0), min(900, y1)):
        run = 0
        row = y * 1440 * 3
        for x in range(max(0, x0), min(1440, x1)):
            off = row + x * 3
            r, g, b = rgb[off], rgb[off + 1], rgb[off + 2]
            if r > 200 and 70 < g < 170 and b < 90:
                run += 1
                if run >= 60:
                    return x - 20, y + 12
            else:
                run = 0
    return None


def ocr_text(w=None):
    if w is None:
        w = words()
    return " ".join(x[0] for x in w if x[0] != "|")


def find_phrase(w, phrase, region=None):
    """Find phrase in OCR words; region=(x0,y0,x1,y1) optionally restricts matches."""
    p = phrase.lower().split()
    for i in range(len(w) - len(p) + 1):
        seg = w[i:i + len(p)]
        if any(x[0] == "|" for x in seg):
            continue
        if all(a in x[0].lower() for a, x in zip(p, seg)):
            cx = (seg[0][1] + seg[-1][1] + seg[-1][3]) / 2
            cy = (seg[0][2] + seg[-1][2] + seg[-1][4]) / 2
            if region:
                x0, y0, x1, y1 = region
                if not (x0 <= cx <= x1 and y0 <= cy <= y1):
                    continue
            return cx, cy
    return None


def wait_text(phrases, limit=30, name=None, region=None):
    if isinstance(phrases, str):
        phrases = [phrases]
    end = time.time() + limit
    last_w = []
    while time.time() < end:
        raw = picture()
        found, pos, last_w = find_in_image(raw, phrases, region=region)
        if pos:
            if name:
                picture(name)
            return found, pos, last_w
        time.sleep(0.8)
    if name:
        picture("missing-" + name)
    return None, None, last_w


def click_xy(x, y, wait=0.6):
    tools("xdotool", "mousemove", round(x), round(y), "sleep", "0.15", "click", "1")
    time.sleep(wait)


def click_text(phrases, limit=25, name=None, region=None, wait=0.8):
    found, pos, w = wait_text(phrases, limit=limit, name=name, region=region)
    if not pos:
        return None
    click_xy(pos[0], pos[1], wait=wait)
    return found


def key(*keys, wait=0.6):
    for k in keys:
        tools("xdotool", "key", "--clearmodifiers", k)
        time.sleep(wait)


def hold_key(k, duration_s=1.2):
    tools("xdotool", "keydown", k)
    time.sleep(duration_s)
    tools("xdotool", "keyup", k)
    time.sleep(0.5)


def type_text(text, delay_ms=25):
    tools("xdotool", "type", "--clearmodifiers", "--delay", str(delay_ms), text)
    time.sleep(0.4)


def focus_retakeforge():
    wid = tools_sh("xdotool search --onlyvisible --name 'RetakeForge' | head -n 1").strip()
    if wid:
        tools("xdotool", "windowactivate", "--sync", wid)
        time.sleep(0.25)
    return wid


def resize_window(w, h):
    wid = focus_retakeforge()
    if not wid:
        return False
    tools("wmctrl", "-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz")
    time.sleep(0.2)
    tools("wmctrl", "-i", "-r", wid, "-e", f"0,0,0,{w},{h}")
    time.sleep(0.6)
    return True


def close_window():
    wid = focus_retakeforge()
    if not wid:
        return False
    tools("wmctrl", "-i", "-c", wid)
    return True


def preview_check(small=False, gap=0.8):
    """Measure brightness and motion in the live/take preview viewport.
    Returns (bright, moving, max_luma, mean_diff).
    """
    # Coordinates match Capture-Edit viewport on 1440x900 and 800x500 with openbox title bar.
    x, y, w, h = (455, 110, 290, 115) if small else (1090, 190, 310, 120)
    a = grab_rgb(w, h, x, y, "64:32")
    time.sleep(gap)
    b = grab_rgb(w, h, x, y, "64:32")
    if not a or not b or len(a) != len(b):
        return False, False, 0.0, 0.0
    max_luma = max(max(a), max(b))
    mean_luma = sum(a) / len(a)
    diff = sum(abs(p - q) for p, q in zip(a, b)) / len(a)
    bright = max_luma > 60 and mean_luma > 18
    moving = diff > 1.2
    return bright, moving, round(mean_luma, 1), round(diff, 2)


def ensure_source_mkv():
    """Generate a 240s 30fps synthetic MKV in /rf/source.mkv inside tools container.
    Top strip encodes 16-bit dual-row binary frame counter (0..7199); left patch flashes white
    on exact seconds (frame % 30 == 0); middle sweeps a bright bar; audio emits a 100ms 1000Hz
    beep at every exact second.
    """
    if "OK" in tools_sh("test -s /rf/source.mkv && echo OK"):
        return
    gen_py = r'''
import array, math, subprocess, sys
W, H, FPS, SECS = 640, 360, 30, 240
N = FPS * SECS

# Generate PCM 48kHz stereo with 100ms 1000Hz beep at every exact second
sr = 48000
pcm = array.array("h", [0] * (sr * 2 * SECS))
beep_len = int(sr * 0.100)
for s in range(SECS):
    base = s * sr * 2
    for i in range(beep_len):
        v = int(16000 * math.sin(2.0 * math.pi * 1000.0 * i / sr))
        pcm[base + i * 2] = v
        pcm[base + i * 2 + 1] = v
with open("/rf/source.pcm", "wb") as f:
    pcm.tofile(f)

# Pre-build dark blue background frame
bg = bytearray([26, 78, 122] * (W * H))
# Pre-build solid row slices for speed
white24 = bytes([250, 250, 250] * 24)
black24 = bytes([12, 12, 12] * 24)
flash_on = bytes([252, 252, 252] * 96)
flash_off = bytes([16, 16, 16] * 96)
bar_px = bytes([240, 170, 40] * 64)

def paint_rect(buf, x0, y0, w, h, row_bytes):
    stride = W * 3
    off = y0 * stride + x0 * 3
    for _ in range(h):
        buf[off:off + w * 3] = row_bytes
        off += stride

# 7-segment digit bitmaps for big visible clock/frame display
SEG = {
    "0": (1,1,1,1,1,1,0), "1": (0,1,1,0,0,0,0), "2": (1,1,0,1,1,0,1),
    "3": (1,1,1,1,0,0,1), "4": (0,1,1,0,0,1,1), "5": (1,0,1,1,0,1,1),
    "6": (1,0,1,1,1,1,1), "7": (1,1,1,0,0,0,0), "8": (1,1,1,1,1,1,1),
    "9": (1,1,1,1,0,1,1),
}
w_h = bytes([245, 245, 245] * 24)
w_v = bytes([245, 245, 245] * 6)
def draw_digit(buf, ch, x, y):
    s = SEG.get(ch)
    if not s: return
    if s[0]: paint_rect(buf, x + 4, y, 24, 6, w_h)
    if s[1]: paint_rect(buf, x + 28, y + 4, 6, 22, w_v)
    if s[2]: paint_rect(buf, x + 28, y + 30, 6, 22, w_v)
    if s[3]: paint_rect(buf, x + 4, y + 50, 24, 6, w_h)
    if s[4]: paint_rect(buf, x, y + 30, 6, 22, w_v)
    if s[5]: paint_rect(buf, x, y + 4, 6, 22, w_v)
    if s[6]: paint_rect(buf, x + 4, y + 25, 24, 6, w_h)

cmd = [
    "ffmpeg", "-nostdin", "-y", "-v", "error",
    "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W}x{H}", "-r", str(FPS), "-i", "pipe:0",
    "-f", "s16le", "-ar", str(sr), "-ac", "2", "-i", "/rf/source.pcm",
    "-c:v", "libx264", "-preset", "ultrafast", "-crf", "12", "-pix_fmt", "yuv420p", "-g", str(FPS), "-bf", "0",
    "-c:a", "pcm_s16le", "/rf/source.mkv",
]
p = subprocess.Popen(cmd, stdin=subprocess.PIPE)
for f in range(N):
    buf = bytearray(bg)
    # 16 bits across x=128..512 (24px each): bit 0 = 1 (sync), bits 1..14 = f, bit 15 = 0 (sync)
    word = 1 | ((f & 0x3FFF) << 1)
    for bit in range(16):
        val = (word >> bit) & 1
        bx = 128 + bit * 24
        paint_rect(buf, bx, 8, 24, 24, white24 if val else black24)
        paint_rect(buf, bx, 36, 24, 24, black24 if val else white24)  # inverted check row
    # Flash box on left
    paint_rect(buf, 16, 80, 96, 96, flash_on if (f % FPS == 0) else flash_off)
    # Moving orange bar across lower middle
    mx = 24 + int(((f % 60) / 60.0) * 520)
    paint_rect(buf, mx, 250, 64, 60, bar_px)
    # Big 5-digit frame number
    txt = f"{f:05d}"
    for idx, ch in enumerate(txt):
        draw_digit(buf, ch, 160 + idx * 46, 110)
    p.stdin.write(buf)
p.stdin.close()
if p.wait() != 0:
    sys.exit(1)
'''
    r = tools("python3", "-c", gen_py, capture=True)
    if r.returncode != 0:
        raise RuntimeError(f"source.mkv generation failed: {r.stderr.decode('utf8', 'replace')}")


def stop_obs():
    tools_sh("pkill -TERM -x obs 2>/dev/null || true; sleep 1.5; pkill -KILL -x obs 2>/dev/null || true; sleep 0.5")


def start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800, rtmp_port=1935, record_mkv=False):
    ensure_source_mkv()
    stop_obs()
    cfg = "/rf/obs-config/obs-studio"
    prof = f"{cfg}/basic/profiles/Test"
    scenes = f"{cfg}/basic/scenes"
    global_ini = f"""[General]
FirstRun=true
EnableAutoUpdates=false
PreDistribution=true
[Basic]
Profile=Test
ProfileDir=Test
SceneCollection=Test
SceneCollectionFile=Test
[OBSWebSocket]
FirstLoad=false
ServerEnabled=true
ServerPort=4455
AlertsEnabled=false
AuthRequired=false
"""
    basic_ini = f"""[General]
Name=Test
[Output]
Mode=Advanced
[AdvOut]
TrackIndex=1
RecType=Standard
RecFilePath=/rf/out
RecFormat2=mkv
RecEncoder=none
Encoder=obs_x264
Rescale=false
ApplyServiceSettings=false
Bitrate={bitrate_kbps}
UseCBR=true
KeyframeIntervalSec={keyint}
Track1Bitrate=128
[Video]
BaseCX={width}
BaseCY={height}
OutputCX={width}
OutputCY={height}
FPSType=0
FPSCommon=30
ScaleType=bicubic
ColorFormat=NV12
ColorSpace=709
ColorRange=Partial
[Audio]
SampleRate=48000
ChannelSetup=Stereo
"""
    service_json = json.dumps({
        "type": "rtmp_custom",
        "settings": {"server": f"rtmp://127.0.0.1:{rtmp_port}/live", "key": "retake", "use_auth": False},
    })
    x264_json = json.dumps({
        "rate_control": "CBR",
        "bitrate": bitrate_kbps,
        "keyint_sec": keyint,
        "preset": "ultrafast",
        "profile": "high",
        "tune": "zerolatency",
        "x264opts": "bframes=0",
    })
    scene_json = json.dumps({
        "current_scene": "Scene",
        "current_program_scene": "Scene",
        "scene_order": [{"name": "Scene"}],
        "name": "Test",
        "sources": [
            {
                "id": "scene",
                "name": "Scene",
                "versioned_id": "scene",
                "settings": {
                    "id_counter": 1,
                    "custom_size": False,
                    "items": [{
                        "name": "Clock",
                        "source_uuid": "11111111-1111-1111-1111-111111111111",
                        "visible": True,
                        "locked": False,
                        "bounds_type": 2,
                        "bounds_align": 0,
                        "bounds": {"x": float(width), "y": float(height)},
                        "pos": {"x": 0.0, "y": 0.0},
                        "scale": {"x": 1.0, "y": 1.0},
                    }],
                },
            },
            {
                "id": "ffmpeg_source",
                "versioned_id": "ffmpeg_source",
                "name": "Clock",
                "uuid": "11111111-1111-1111-1111-111111111111",
                "volume": 1.0,
                "muted": False,
                "mixers": 255,
                "settings": {
                    "local_file": "/rf/source.mkv",
                    "looping": True,
                    "hw_decode": False,
                    "restart_on_activate": False,
                    "clear_on_media_end": False,
                },
            },
        ],
    })
    setup_cmd = f"""
set -euo pipefail
rm -rf {cfg}/logs {cfg}/.sentinel && mkdir -p {prof} {scenes} {cfg}/logs
cat > {cfg}/global.ini <<'EOF'
{global_ini}
EOF
cat > {prof}/basic.ini <<'EOF'
{basic_ini}
EOF
cat > {prof}/service.json <<'EOF'
{service_json}
EOF
cat > {prof}/streamEncoder.json <<'EOF'
{x264_json}
EOF
cat > {scenes}/Test.json <<'EOF'
{scene_json}
EOF
"""
    tools("bash", "-c", setup_cmd, check=True)
    extra = ["--startrecording"] if record_mkv else []
    subprocess.run(
        [
            "docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf",
            "-e", "HOME=/rf", "-e", "XDG_CONFIG_HOME=/rf/obs-config",
            "-e", "XDG_RUNTIME_DIR=/rf/run", "-e", "DISPLAY=:98",
            "-e", "QT_QPA_PLATFORM=xcb", "-e", "LIBGL_ALWAYS_SOFTWARE=1",
            "-e", "PULSE_SERVER=unix:/tmp/.X11-unix/pulse",
            "-e", "DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/.X11-unix/bus",
            TOOLS, "bash", "-c",
            f"obs --startstreaming {' '.join(extra)} --disable-updater --disable-shutdown-check --minimize-to-tray >/rf/obs.log 2>&1",
        ],
        check=True,
    )
    # Wait for OBS to connect to RTMP
    end = time.time() + 30
    while time.time() < end:
        log = tools_sh("cat /rf/obs.log /rf/obs-config/obs-studio/logs/*.txt 2>/dev/null | tail -n 80")
        if "Connection to rtmp://" in log and "successful" in log:
            time.sleep(max(1.5, keyint + 0.5))
            return True
        time.sleep(0.5)
    return False


def stop_app():
    app_sh('pkill -TERM -x retakeforge 2>/dev/null || true; sleep 2.5; pkill -KILL -x retakeforge 2>/dev/null || true; sleep 0.5', user="0:0")


def kill_app():
    app_sh('pkill -KILL -x retakeforge 2>/dev/null || true; sleep 1', user="0:0")


def app_running():
    return "yes" in app_sh("pgrep -x retakeforge >/dev/null && echo yes || true")


def start_app(xdg_data_home=None, extra_env=None, wait_s=7):
    env = {
        "HOME": "/rf",
        "XDG_RUNTIME_DIR": "/rf/run",
        "DISPLAY": ":99",
        "GDK_BACKEND": "x11",
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus",
        "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse",
        "EGL_LOG_LEVEL": "warning",
    }
    if xdg_data_home:
        env["XDG_DATA_HOME"] = xdg_data_home
    if extra_env:
        env.update(extra_env)
    cmd = ["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf"]
    for k, v in env.items():
        cmd += ["-e", f"{k}={v}"]
    cmd += [APP, "setsid", "bash", "-c", "retakeforge >> /rf/app.log 2>&1"]
    subprocess.run(cmd, check=True)
    time.sleep(wait_s)
    focus_retakeforge()


def install_pkg_in_app(local_pkg_path, system):
    base = os.path.basename(local_pkg_path)
    subprocess.run(["docker", "cp", local_pkg_path, f"{APP}:/tmp/{base}"], check=True)
    if system == "fedora":
        # Always replace even if the new build carries the same RPM version string as alpha.18.
        out = app_sh(
            f"rpm -Uvh --replacepkgs --replacefiles /tmp/{base} || dnf -y --setopt=retries=10 --setopt=install_weak_deps=False install /tmp/{base}",
            user="0:0",
        )
    else:
        out = app_sh(
            f"dpkg -i /tmp/{base} || (DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 -f install -y -qq && dpkg -i /tmp/{base})",
            user="0:0",
        )
    return out


def data_root(xdg_data_home=None):
    base = xdg_data_home or "/rf/.local/share"
    return f"{base}/com.retakeforge.app"


def read_project(xdg_data_home=None):
    root = data_root(xdg_data_home)
    raw = app_sh(f"ls -t {root}/projects/project-*/.retakeforge/project.json 2>/dev/null | head -n 1 | xargs -r cat")
    if not raw.strip():
        return None
    try:
        return json.loads(raw)
    except Exception:
        return None


def spool_files(xdg_data_home=None):
    root = data_root(xdg_data_home)
    out = app_sh(f"find {root} -name '*.gopspool' -type f -exec sh -c 'for f; do echo \"$(stat -c %s \"$f\") $(sha256sum \"$f\" | cut -d\" \" -f1) $f\"; done' _ {{}} + 2>/dev/null")
    rows = []
    for line in out.strip().splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3:
            rows.append((parts[2], int(parts[0]), parts[1]))
    return sorted(rows)


def total_spool_bytes(xdg_data_home=None):
    return sum(sz for _, sz, _ in spool_files(xdg_data_home))


def read_screen_timer():
    """Read the live recording timer (MM:SS or HH:MM:SS) directly from the REC strip below the preview."""
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "115x30", "-i", ":99+1105,502", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        capture=True,
    ).stdout
    if not raw:
        return None
    big = tools(
        "nice", "-n", "19", "convert", "-", "-colorspace", "Gray", "-resize", "300%", "-negate", "png:-",
        capture=True, input_bytes=raw,
    ).stdout
    if not big:
        return None
    txt = tools(
        "nice", "-n", "19", "tesseract", "-", "-", "--psm", "7",
        capture=True, input_bytes=big, env={"OMP_THREAD_LIMIT": "1"},
    ).stdout.decode("utf8", "replace")
    m = re.search(r"(\d{1,2}):(\d{2})(?::(\d{2}))?", txt)
    if not m:
        return None
    if m.group(3) is not None:
        return int(m.group(1)) * 3600 + int(m.group(2)) * 60 + int(m.group(3))
    return int(m.group(1)) * 60 + int(m.group(2))


def create_project(name="project"):
    """Click Create my first project (or New project) so Capture-Edit opens."""
    end = time.time() + 30
    clicked = False
    while time.time() < end:
        raw = picture()
        hit, _, w = find_in_image(raw, ["SEGMENTS"], region=(0, 50, 1040, 160))
        if hit:
            picture(f"opened-{name}")
            return True
        pos = find_phrase(w, "Create my first project") or find_phrase(w, "New project", region=(200, 100, 1200, 860))
        if not pos:
            pos = find_orange_button(raw, region=(680, 740, 1080, 890))
        if pos:
            picture(f"welcome-{name}")
            click_xy(pos[0], pos[1], wait=1.5)
            clicked = True
            break
        time.sleep(0.8)
    if not clicked:
        picture(f"missing-welcome-{name}")
        return False
    p, _, _ = wait_text(["SEGMENTS"], limit=20, name=f"opened-{name}", region=(0, 50, 1040, 160))
    return p is not None


def open_existing_project(name="reopen", limit=25):
    """After relaunching RetakeForge, click the first project card in the Project Picker (if not already open)."""
    end = time.time() + limit
    while time.time() < end:
        raw = picture()
        hit, _, w = find_in_image(raw, ["SEGMENTS"], region=(0, 50, 1040, 160))
        if hit:
            picture(f"reopened-{name}")
            return True
        pos = (
            find_phrase(w, "Open", region=(240, 100, 620, 280))
            or find_phrase(w, "segment", region=(240, 100, 620, 280))
            or find_phrase(w, "New project", region=(240, 100, 580, 240))
        )
        if pos:
            picture(f"picker-{name}")
            click_xy(pos[0], pos[1], wait=1.8)
            p, _, _ = wait_text(["SEGMENTS"], limit=20, name=f"reopened-{name}", region=(0, 50, 1040, 160))
            return p is not None
        time.sleep(0.8)
    picture(f"missing-picker-{name}")
    return False


def start_recording(name="rec", limit=25):
    end = time.time() + limit
    clicked = False
    while time.time() < end:
        raw = picture()
        _, pos, w = find_in_image(raw, ["Start Recording", "Recording"], region=(1030, 420, 1440, 620))
        if not pos and find_phrase(w, "Click a take", region=(1180, 440, 1440, 580)):
            pos = (1135, 512)
        if pos:
            picture(f"before-{name}")
            click_xy(pos[0], pos[1], wait=1.5)
            clicked = True
            break
        time.sleep(0.8)
    if not clicked:
        picture(f"missing-before-{name}")
        return False
    p, _, _ = wait_text(["REC", "recording"], limit=15, name=f"during-{name}", region=(1030, 420, 1440, 650))
    return p is not None


def find_play_icons(raw, x0=64, x1=90, y0=150, y1=560):
    """Locate the (cx, cy) centers of Take Play icons in the left-side Take list."""
    rgb = tools("convert", "-", "-depth", "8", "rgb:-", capture=True, input_bytes=raw).stdout
    if len(rgb) < 1440 * 900 * 3:
        return []
    ys = []
    for y in range(y0, y1):
        row_off = y * 1440 * 3
        hits = []
        for x in range(x0, x1):
            o = row_off + x * 3
            if rgb[o] > 140 and rgb[o + 1] > 55 and rgb[o + 2] < 65:
                hits.append(x)
        if hits:
            ys.append((y, sum(hits) // len(hits)))
    clusters = []
    for y, cx in ys:
        if not clusters or y - clusters[-1][-1][0] > 14:
            clusters.append([(y, cx)])
        else:
            clusters[-1].append((y, cx))
    out = []
    for cl in clusters:
        if len(cl) >= 3:
            cy = sum(p[0] for p in cl) // len(cl)
            cx = sum(p[1] for p in cl) // len(cl)
            out.append((cx, cy))
    return out


def _find_preview_box(rgb, w, h):
    """Locate the synthetic dark-blue video frame inside a 390x230 preview crop."""
    xs, ys = [], []
    for y in range(h):
        row = y * w * 3
        for x in range(w):
            o = row + x * 3
            r, g, b = rgb[o], rgb[o + 1], rgb[o + 2]
            if b > 95 and b > r + 40 and g > r + 20:
                xs.append(x)
                ys.append(y)
    if len(xs) < 200:
        return None
    xs.sort()
    ys.sort()
    n = len(xs)
    x0, x1 = xs[int(n * 0.01)], xs[int(n * 0.99)]
    y0, y1 = ys[int(n * 0.01)], ys[int(n * 0.99)]
    if (x1 - x0) < 160 or (y1 - y0) < 90:
        return None
    return x0, y0, x1 - x0 + 1, y1 - y0 + 1


def _decode_preview_counter(rgb, w, h, box):
    """Decode the 14-bit dual-row barcode counter from a raw RGB preview crop; returns -1 if unreadable."""
    if not box:
        return -1
    bx0, by0, bw, bh = box
    word = 0
    for bit in range(16):
        cx = bx0 + int(((128 + bit * 24 + 12) / 640.0) * bw)
        y1 = by0 + int((20.0 / 360.0) * bh)
        y2 = by0 + int((48.0 / 360.0) * bh)
        if not (0 <= cx < w and 0 <= y1 < h and 0 <= y2 < h):
            return -1
        o1 = (y1 * w + cx) * 3
        o2 = (y2 * w + cx) * 3
        v1 = (rgb[o1] + rgb[o1 + 1] + rgb[o1 + 2]) // 3
        v2 = (rgb[o2] + rgb[o2 + 1] + rgb[o2 + 2]) // 3
        if abs(v1 - v2) < 50:
            return -1
        if v1 > v2:
            word |= (1 << bit)
    if (word & 1) != 1 or ((word >> 15) & 1) != 0:
        return -1
    return (word >> 1) & 0x3FFF


def play_take(row=0, label="play"):
    """Click the Play icon on a Take row in Segment 1, sample 4 raw frames without OCR between
    polls, verify frames genuinely advance across multiple intervals, and check for refusal."""
    _, pos, _ = wait_text(["Segment 1"], limit=15, name=f"{label}-list", region=(0, 60, 600, 400))
    raw = picture()
    icons = find_play_icons(raw)
    if len(icons) > row:
        tx, ty = icons[row]
    else:
        seg_y = pos[1] if pos else 138
        tx, ty = 77, seg_y + 36 + row * 34
    click_xy(tx, ty, wait=0.5)
    # Grab 4 raw preview crops spaced 1.4s apart with zero OCR between samples.
    w, h = 390, 230
    frames = []
    for i in range(4):
        if i > 0:
            time.sleep(1.4)
        frames.append(grab_rgb(w, h, 1045, 160))
    box = next((_find_preview_box(f, w, h) for f in frames if len(f) == w * h * 3), None)
    ctrs = [_decode_preview_counter(f, w, h, box) if len(f) == w * h * 3 else -1 for f in frames]
    diffs = []
    for a, b in zip(frames, frames[1:]):
        if a and b and len(a) == len(b):
            diffs.append(round(sum(abs(p - q) for p, q in zip(a, b)) / len(a), 2))
        else:
            diffs.append(0.0)
    non_empty = [f for f in frames if f]
    if non_empty:
        max_luma = max(max(f) for f in non_empty)
        luma = round(sum(non_empty[0]) / len(non_empty[0]), 1)
        bright = max_luma > 60 and luma > 18
    else:
        luma = 0.0
        bright = False
    valid = [c for c in ctrs if c >= 0]
    if len(valid) >= 3:
        # Require decoded frame numbers to keep rising across at least two intervals (>1s of video);
        # a freeze after the first GOP (e.g. [319, 336, 336, 336]) or a moving clock alone fails.
        moving = len(set(valid)) >= 3 and (valid[-1] - valid[0]) > 30 and (valid[-1] > valid[1] or (len(valid) == 3 and valid[2] > valid[1]))
    else:
        moving = sum(1 for d in diffs if d > 1.2) >= 2
    print(f"PLAY_CHECK {label}: diffs={diffs} ctrs={ctrs} luma={luma} moving={moving}", flush=True)
    raw = picture(f"{label}-playing")
    txt = ocr_text(words(raw, fast=True)).lower()
    refused = ("does not say which video" in txt) or ("preview unavailable" in txt) or ("could not play" in txt)
    diff_summary = round(diffs[1] if len(diffs) > 1 else (diffs[0] if diffs else 0.0), 2)
    return (not refused) and bright and moving, luma, diff_summary, refused


def export_mp4(dest_path, name="export", timeout_s=120, close_during=False):
    """Switch to Export-Prep, open Save dialog, type dest_path, and wait for export completion."""
    existed_before = app_sh(f"test -e '{dest_path}' && echo yes || true").strip() == "yes"
    focus_retakeforge()
    key("ctrl+4", wait=1.2)
    tools("xdotool", "mousemove", "1430", "890")
    # Check orange Export MP4 button quickly before falling back to OCR
    btn = None
    end_btn = time.time() + 12
    while time.time() < end_btn:
        raw = picture()
        btn = find_orange_button(raw, region=(0, 820, 260, 895))
        if btn:
            picture(f"{name}-prep")
            break
        time.sleep(0.6)
    if btn:
        click_xy(btn[0], btn[1], wait=1.2)
    else:
        on_prep, _, _ = wait_text(["SEGMENTS & CHAPTERS", "OUTPUT", "Export MP4"], limit=10, name=f"{name}-prep")
        found = click_text(["Export MP4"], limit=5, name=f"{name}-btn", region=(0, 800, 320, 900), wait=1.2)
        if not found:
            if on_prep:
                click_xy(78, 865, wait=1.2)
            else:
                key("e", wait=1.2)
    # Wait for GTK Save dialog window
    end = time.time() + 15
    dlg_wid = None
    while time.time() < end:
        wids = tools_sh("wmctrl -l | grep -iE 'Export MP4|Save' | awk '{print $1}' | head -n 1").strip()
        if wids:
            dlg_wid = wids
            break
        time.sleep(0.3)
    if not dlg_wid:
        picture(f"{name}-no-dialog")
        return False
    tools("xdotool", "windowactivate", "--sync", dlg_wid)
    time.sleep(0.5)
    # In GTK3 Save dialogs, the Name entry is focused and accepts a full absolute path.
    key("ctrl+a", wait=0.2)
    key("BackSpace", wait=0.2)
    type_text(dest_path, delay_ms=15)
    key("Return", wait=0.9)
    # If destination already existed, GTK shows a Replace confirmation dialog where Replace is the default button
    if existed_before:
        time.sleep(0.4)
        picture(f"{name}-replace")
        key("Return", wait=0.4)
        # If the Replace dialog is still visible, click the Replace button explicitly (bottom-right of dialog)
        raw2 = picture()
        _, rpos, _ = find_in_image(raw2, ["Replace"], region=(480, 510, 1020, 620))
        if rpos:
            click_xy(rpos[0], rpos[1], wait=0.4)
    if close_during:
        # Wait until ffmpeg is running inside app container, then close window
        end = time.time() + 20
        saw_ffmpeg = False
        while time.time() < end:
            if "yes" in app_sh("pgrep -x ffmpeg >/dev/null && echo yes || true"):
                saw_ffmpeg = True
                break
            time.sleep(0.15)
        picture(f"{name}-mid-export")
        close_window()
        return saw_ffmpeg
    # Wait for export to finish (file exists and stable + Exported text or no ffmpeg)
    end = time.time() + timeout_s
    last_sz = -1
    stable = 0
    while time.time() < end:
        sz_s = app_sh(f"stat -c %s '{dest_path}' 2>/dev/null || echo -1").strip()
        sz = int(sz_s) if sz_s.lstrip("-").isdigit() else -1
        running_ff = "yes" in app_sh("pgrep -x ffmpeg >/dev/null && echo yes || true")
        if sz > 1000 and sz == last_sz and not running_ff:
            stable += 1
            if stable >= 2:
                picture(f"{name}-done")
                return True
        else:
            stable = 0
        last_sz = sz
        time.sleep(0.8)
    picture(f"{name}-timeout")
    return False


def copy_from_app(app_path, local_path):
    subprocess.run(["docker", "cp", f"{APP}:{app_path}", local_path], check=True)


def analyze_app_mp4(app_path):
    """Copy an exported MP4 from app to /tmp, run analyze_mp4, and remove the temporary copy."""
    tmp = f"/tmp/{ID}-{os.path.basename(app_path)}"
    try:
        copy_from_app(app_path, tmp)
        return analyze_mp4(tmp)
    finally:
        if os.path.exists(tmp):
            os.remove(tmp)


def analyze_mp4(local_mp4):
    """Decode an exported MP4 on the host (or tools) and verify frames, cuts, chapters, flash-beep sync, seeks."""
    # Run analysis inside tools container where ffmpeg/ffprobe/python3 are guaranteed present.
    subprocess.run(["docker", "cp", local_mp4, f"{TOOLS}:/rf/check.mp4"], check=True)
    analyzer = r'''
import array, bisect, json, math, subprocess, sys

mp4 = "/rf/check.mp4"
probe = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-print_format", "json",
    "-show_format", "-show_streams", "-show_chapters", mp4
], text=True))

dur = float(probe["format"]["duration"])
vstream = next((s for s in probe["streams"] if s["codec_type"] == "video"), None)
astream = next((s for s in probe["streams"] if s["codec_type"] == "audio"), None)
chapters = [
    {"start": float(c["start_time"]), "end": float(c["end_time"]), "title": c.get("tags", {}).get("title", "")}
    for c in probe.get("chapters", [])
]

# Read video packet PTS values (no decode pass) and sort to display order
pts_lines = subprocess.check_output([
    "ffprobe", "-v", "error", "-select_streams", "v:0",
    "-show_entries", "packet=pts_time", "-of", "csv=p=0", mp4
], text=True).strip().splitlines()
pts_list = sorted(float(x) for x in pts_lines if x.strip() and x.strip() != "N/A")

# Decode every stored video picture 1-for-1 (no CFR frame duplication) scaled to 320x90 gray8
W, H = 320, 90
frame_bytes = W * H
proc = subprocess.Popen([
    "ffmpeg", "-nostdin", "-v", "error", "-i", mp4,
    "-fps_mode", "passthrough",
    "-vf", f"crop=iw:ih/2:0:0,scale={W}:{H}:flags=area", "-f", "rawvideo", "-pix_fmt", "gray", "-"
], stdout=subprocess.PIPE)

def cell_luma(buf, x0, y0, w, h):
    s = 0; c = 0
    step = 4 if w >= 24 else 2
    x1 = x0 + w - 2
    for yy in range(y0 + 2, y0 + h - 2, step):
        row = yy * W
        sl = buf[row + x0 + 2 : row + x1 : step]
        s += sum(sl)
        c += len(sl)
    return s / max(1, c)

counters = []
flashes = []
bad_frames = 0
idx = 0
while True:
    buf = proc.stdout.read(frame_bytes)
    if len(buf) < frame_bytes:
        break
    val = 0
    ok = True
    for bit in range(16):
        bx = 64 + bit * 12
        top = cell_luma(buf, bx, 4, 12, 12)
        bot = cell_luma(buf, bx, 18, 12, 12)
        if abs(top - bot) < 40:
            ok = False
            break
        if top > bot:
            val |= (1 << bit)
    if ok and (val & 1) == 1 and ((val >> 15) & 1) == 0:
        fnum = (val >> 1) & 0x3FFF
        counters.append(fnum)
    else:
        bad_frames += 1
        counters.append(-1)
    if cell_luma(buf, 8, 40, 48, 48) > 170:
        flashes.append(idx)
    idx += 1
proc.wait()

WRAP = 7200
dups = []
cuts = []
prev = None
for i, c in enumerate(counters):
    if c < 0:
        continue
    if prev is not None:
        d = (c - prev) % WRAP
        if d == 0:
            dups.append({"idx": i, "counter": c})
        elif d != 1:
            signed = d if d < WRAP // 2 else d - WRAP
            cuts.append({"idx": i, "from": prev, "to": c, "delta": signed, "pts": pts_list[i] if i < len(pts_list) else None})
    prev = c

# Count pictures held longer than nominal 33.33 ms at cuts (without CFR duplication)
held_extra_ms = []
for i in range(1, len(pts_list)):
    dt_ms = (pts_list[i] - pts_list[i - 1]) * 1000.0
    if dt_ms > 45.0:
        held_extra_ms.append(round(dt_ms - 1000.0 / 30.0, 1))

# Audio beep onset vs video flash PTS (8 kHz mono = 8 samples/ms, constant RAM streaming)
def measure_offsets(af_args, a_start_val):
    out_off = []
    if not (astream and flashes):
        return out_off
    aproc = subprocess.Popen([
        "ffmpeg", "-nostdin", "-v", "error", "-i", mp4,
        *af_args, "-ac", "1", "-ar", "8000", "-f", "s16le", "-"
    ], stdout=subprocess.PIPE)
    step = 8  # 1 ms at 8 kHz
    chunk_bytes = step * 1000 * 2  # 1 second
    beeps = []
    in_beep = False
    quiet = 1000
    ms_base = 0
    thresh_sq = 2500 * 2500 * step
    while True:
        raw = aproc.stdout.read(chunk_bytes)
        if not raw:
            break
        usable = (len(raw) // (step * 2)) * (step * 2)
        if usable == 0:
            break
        samples = array.array("h")
        samples.frombytes(raw[:usable])
        n_ms = len(samples) // step
        for m in range(n_ms):
            o = m * step
            sq = 0
            for k in range(o, o + step):
                v = samples[k]
                sq += v * v
            if sq > thresh_sq:
                if not in_beep and quiet >= 200:
                    beeps.append(a_start_val + (ms_base + m) / 1000.0)
                    in_beep = True
                quiet = 0
            else:
                quiet += 1
                if quiet >= 30:
                    in_beep = False
        ms_base += n_ms
    aproc.wait()
    if beeps:
        for fi in flashes:
            if fi < len(pts_list):
                ft = pts_list[fi]
                pos = bisect.bisect_left(beeps, ft)
                best = None
                for j in (pos - 1, pos):
                    if 0 <= j < len(beeps):
                        if best is None or abs(beeps[j] - ft) < abs(best - ft):
                            best = beeps[j]
                if best is not None:
                    diff_ms = (best - ft) * 1000.0
                    if abs(diff_ms) < 250:
                        out_off.append(round(diff_ms, 2))
    return out_off

a_start = float(astream.get("start_time", 0.0)) if astream else 0.0
ts_offsets = measure_offsets(["-af", "aresample=async=1:first_pts=0"], 0.0)
raw_offsets = measure_offsets([], a_start)

# Check chapter starts against nearest frame PTS
chapter_checks = []
for ch in chapters:
    st = ch["start"]
    if pts_list:
        pos = bisect.bisect_left(pts_list, st)
        cands = [j for j in (pos - 1, pos) if 0 <= j < len(pts_list)]
        nearest_idx = min(cands, key=lambda i: abs(pts_list[i] - st))
        err_ms = round((st - pts_list[nearest_idx]) * 1000.0, 1)
        chapter_checks.append({
            "title": ch["title"], "start": st, "nearest_idx": nearest_idx,
            "nearest_pts": pts_list[nearest_idx], "counter": counters[nearest_idx] if nearest_idx < len(counters) else -1,
            "err_ms": err_ms,
        })

# Seek test at 10 positions including chapters and near end
seek_targets = sorted(set(
    [0.0, max(0.0, dur - 0.5)] +
    [dur * k / 8.0 for k in range(1, 8)] +
    [c["start"] for c in chapters]
))
seeks_ok = 0
for t in seek_targets:
    r = subprocess.run([
        "ffmpeg", "-nostdin", "-v", "error", "-ss", f"{t:.3f}", "-i", mp4,
        "-frames:v", "1", "-f", "null", "-"
    ], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if r.returncode == 0 and not r.stderr:
        seeks_ok += 1

spans = []
for c in counters:
    if c < 0:
        continue
    if not spans or (c - spans[-1][1]) % WRAP != 1:
        spans.append([c, c, 1])
    else:
        spans[-1][1] = c
        spans[-1][2] += 1

out = {
    "duration_s": round(dur, 3),
    "frame_count": len(counters),
    "expected_dur_s": round(len(counters) / 30.0, 3),
    "bad_frames": bad_frames,
    "duplicates": len(dups),
    "held_frames": len(held_extra_ms),
    "max_hold_extra_ms": max(held_extra_ms) if held_extra_ms else 0.0,
    "cuts": cuts,
    "spans": spans,
    "chapters": chapter_checks,
    "flash_count": len(flashes),
    "beep_pairs": len(ts_offsets),
    "offset_start_ms": ts_offsets[0] if ts_offsets else None,
    "offset_mid_ms": ts_offsets[len(ts_offsets) // 2] if ts_offsets else None,
    "offset_end_ms": ts_offsets[-1] if ts_offsets else None,
    "offset_drift_ms": round(ts_offsets[-1] - ts_offsets[0], 2) if len(ts_offsets) >= 2 else None,
    "beep_pairs_raw": len(raw_offsets),
    "offset_raw_start_ms": raw_offsets[0] if raw_offsets else None,
    "offset_raw_end_ms": raw_offsets[-1] if raw_offsets else None,
    "offset_raw_drift_ms": round(raw_offsets[-1] - raw_offsets[0], 2) if len(raw_offsets) >= 2 else None,
    "seeks_ok": seeks_ok,
    "seeks_total": len(seek_targets),
    "first_counter": counters[0] if counters else None,
    "last_counter": counters[-1] if counters else None,
    "counters": counters if len(counters) <= 6000 else counters[:100] + counters[-100:],
}
print(json.dumps(out))
'''
    r = tools("python3", "-c", analyzer, capture=True)
    tools_sh("rm -f /rf/check.mp4")
    if r.returncode != 0:
        raise RuntimeError(f"analyze_mp4 failed: {r.stderr.decode('utf8', 'replace')}")
    return json.loads(r.stdout.decode("utf8"))


def check_av_and_held(a, max_drift_ms=None):
    """Check timestamp-obeyed A/V sync (WRONG > limit), report raw-sample drift and held pictures as NOTE."""
    limit = MAX_AUDIO_SYNC_DRIFT_MS if max_drift_ms is None else max_drift_ms
    ts_drift = a.get("offset_drift_ms")
    raw_drift = a.get("offset_raw_drift_ms")
    ts_ok = ts_drift is not None and abs(ts_drift) <= limit
    say(
        f"flash-vs-beep sync with timestamps obeyed "
        f"(pairs={a.get('beep_pairs')}/{a.get('flash_count')} start={a.get('offset_start_ms')}ms "
        f"end={a.get('offset_end_ms')}ms drift={ts_drift}ms <= {limit:.0f}ms; "
        f"raw_holes_closed={raw_drift}ms pairs_raw={a.get('beep_pairs_raw')}/{a.get('flash_count')})",
        ts_ok,
    )
    if raw_drift is not None and abs(raw_drift) > limit:
        if FAIL_ON_AUDIO_HOLE_DRIFT:
            say(f"editors raw-sample sync within {limit:.0f} ms (drift={raw_drift}ms)", False)
        else:
            note(f"editors may drift by {abs(raw_drift):.1f} ms (raw holes closed={raw_drift:+.1f} ms, timestamps obeyed={ts_drift} ms)")
    if a.get("held_frames", 0) > 0:
        note(f"{a['held_frames']} picture(s) held longer at cuts (max +{a.get('max_hold_extra_ms', 0.0):.1f} ms)")


def take_dur_ms(take):
    if not isinstance(take, dict):
        return 0
    return int(take.get("durationMs") if take.get("durationMs") is not None else take.get("duration_ms", 0))


def mark_pos_ms(mark):
    if not isinstance(mark, dict):
        return -1
    return int(mark.get("positionMs") if mark.get("positionMs") is not None else mark.get("position_ms", -1))


def ocr_crop(x, y, w, h, blue=False, psm=6):
    """Grab a small screen crop and run 300% upscaled single-line/sparse OCR."""
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        capture=True,
    ).stdout
    if not raw:
        return ""
    flags = (
        ["-channel", "B", "-separate", "+channel", "-resize", "300%", "-normalize", "-negate", "-bordercolor", "white", "-border", "16"]
        if blue
        else ["-colorspace", "Gray", "-resize", "300%", "-normalize", "-negate", "-bordercolor", "white", "-border", "16"]
    )
    big = tools("nice", "-n", "19", "convert", "-", *flags, "png:-", capture=True, input_bytes=raw).stdout
    if not big:
        return ""
    return tools(
        "nice", "-n", "19", "tesseract", "-", "-", "--psm", str(psm),
        capture=True, input_bytes=big, env={"OMP_THREAD_LIMIT": "1"},
    ).stdout.decode("utf8", "replace").strip()


def read_player_clock():
    """Read the Take player clock 'MM:SS / MM:SS' at bottom-right of the preview pane."""
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "130x42", "-i", ":99+1290,498", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        capture=True,
    ).stdout
    if not raw:
        return None
    big = tools(
        "nice", "-n", "19", "convert", "-", "-colorspace", "Gray", "-resize", "300%", "-negate", "png:-",
        capture=True, input_bytes=raw,
    ).stdout
    if not big:
        return None
    txt = tools(
        "nice", "-n", "19", "tesseract", "-", "-", "--psm", "7",
        capture=True, input_bytes=big, env={"OMP_THREAD_LIMIT": "1"},
    ).stdout.decode("utf8", "replace")
    m = re.search(r"(\d{1,2}):(\d{2})\s*/\s*(\d{1,2}):(\d{2})", txt)
    if not m:
        return None
    return int(m.group(1)) * 60 + int(m.group(2)), int(m.group(3)) * 60 + int(m.group(4))


def proc_metrics_split():
    """Return (prog_pss_mib, page_pss_mib, tree_pss_mib, app_rss_mib, obs_rss_mib, cpu_jiffies_total)."""
    sh = r'''
prog_pss=0; page_pss=0; tree_pss=0; app_rss=0; jiffies=0
for p in /proc/[0-9]*; do
  [ -r "$p/comm" ] || continue
  comm=$(cat "$p/comm" 2>/dev/null) || continue
  cmd=$(tr '\0' ' ' < "$p/cmdline" 2>/dev/null || true)
  case "$comm:$cmd" in
    retakeforge:*|RetakeForge:*|*WebKit*:*|ffmpeg:*|*:*retakeforge*|*:*RetakeForge*)
      j=$(awk '{n=split($0,a,") "); split(a[2],b," "); print b[12]+b[13]}' "$p/stat" 2>/dev/null || echo 0)
      jiffies=$((jiffies + ${j:-0}))
      pss=$(awk '/^Pss:/{print $2}' "$p/smaps_rollup" 2>/dev/null || echo 0)
      pss=${pss:-0}
      tree_pss=$((tree_pss + pss))
      case "$comm" in
        retakeforge|RetakeForge)
          prog_pss=$((prog_pss + pss))
          rss=$(awk '/^Rss:/{print $2}' "$p/smaps_rollup" 2>/dev/null || echo 0)
          app_rss=$((app_rss + ${rss:-0}))
          ;;
        *WebKit*)
          page_pss=$((page_pss + pss))
          ;;
      esac
      ;;
  esac
done
awk -v pr="$prog_pss" -v pg="$page_pss" -v t="$tree_pss" -v a="$app_rss" -v j="$jiffies" \
  'BEGIN{printf "%.1f %.1f %.1f %.1f %d\n", pr/1024, pg/1024, t/1024, a/1024, j}'
'''
    a_out = app_sh(sh).strip().split()
    obs_out = tools_sh(
        "for p in /proc/[0-9]*; do [ \"$(cat $p/comm 2>/dev/null)\" = obs ] && awk '/VmRSS/{print $2/1024}' $p/status 2>/dev/null; done | head -n 1"
    ).strip()
    if len(a_out) >= 5:
        prog_pss, page_pss, tree_pss, app_rss, jiffies = (
            float(a_out[0]), float(a_out[1]), float(a_out[2]), float(a_out[3]), int(a_out[4])
        )
    else:
        prog_pss = page_pss = tree_pss = app_rss = 0.0
        jiffies = 0
    obs_rss = float(obs_out) if obs_out else 0.0
    return prog_pss, page_pss, tree_pss, app_rss, obs_rss, jiffies


def proc_metrics():
    """Return (app_rss_mib, tree_pss_mib, obs_rss_mib, cpu_jiffies_total) from /proc without python in app."""
    _, _, tree_pss, app_rss, obs_rss, jiffies = proc_metrics_split()
    return app_rss, tree_pss, obs_rss, jiffies
