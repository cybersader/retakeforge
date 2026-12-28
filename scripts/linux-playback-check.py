#!/usr/bin/env python3
"""Display, synthetic video and pixel check for linux-playback-check.sh.

The middle of the test video changes colour steadily and never repeats, so one colour identifies
one moment in the video. Reading that colour back from the screen shows which moment is visible.
The check passes only when the visible moment keeps moving forward and stays about 12 seconds
behind the moment being sent. An open window, a still frame or an undelayed picture all fail.
"""

import math
import os
import socket
import subprocess
import sys
import time

DISPLAY = ":99"
WIDTH, HEIGHT = 1440, 900
VIDEO = "/rf/video.flv"
SCREENSHOT = "/rf/screen.png"
SECONDS = 80
# One full turn of the colour wheel takes longer than the video, so no colour appears twice.
TURN_SECONDS = 100
SAMPLES_PER_SECOND = 2

START_TIMEOUT = 75
VIDEO_TIMEOUT = 50
# Replay shows a still message once it has given up. Before this moment it is still filling its buffer.
GAVE_UP_AFTER, GAVE_UP_SAMPLES = 27.0, 6
# The time between Start and Play is the delay. The upper limit leaves room for a slow shared runner.
WAIT = 12.0
MIN_LAG, MAX_LAG = 9.0, 22.0
MATCH_SECONDS = 6.0
MAX_COLOUR_DISTANCE = 24.0

env = {**os.environ, "DISPLAY": DISPLAY}


def ffmpeg(*args, **kwargs):
    return subprocess.run(["ffmpeg", "-nostdin", "-v", "error", *args], check=True, **kwargs)


PIPEWIRE_SINK = """context.objects = [ { factory = adapter args = {
    factory.name = support.null-audio-sink  node.name = silent-speakers  media.class = Audio/Sink
    audio.position = [ FL FR ]
} } ]
"""
PIPEWIRE_SOCKET = 'pulse.properties = { server.address = [ "unix:/tmp/.X11-unix/pulse" ] }\n'


def start_sound(detached):
    """PipeWire with one silent output, as on a current desktop.

    WebKit takes its playback clock from the sound server, so the kind of server matters.
    """
    for name, text in (("pipewire", PIPEWIRE_SINK), ("pipewire-pulse", PIPEWIRE_SOCKET)):
        folder = f"/rf/.config/pipewire/{name}.conf.d"
        os.makedirs(folder)
        with open(f"{folder}/playback-check.conf", "w", encoding="ascii") as config:
            config.write(text)
    os.makedirs("/rf/run", mode=0o700)
    sound_env = {**os.environ, "XDG_RUNTIME_DIR": "/rf/run",
                 "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus"}
    for program in ("pipewire", "wireplumber", "pipewire-pulse"):
        subprocess.Popen([program], env=sound_env, **detached)
        time.sleep(1)


def prepare():
    # These outlive this command, so they must not hold on to its output pipe.
    quiet = subprocess.DEVNULL
    detached = {"start_new_session": True, "stdin": quiet, "stdout": quiet, "stderr": quiet}
    subprocess.Popen(
        ["Xvfb", DISPLAY, "-screen", "0", f"{WIDTH}x{HEIGHT}x24", "-nolisten", "tcp", "-ac"], **detached
    )
    subprocess.Popen(
        ["dbus-daemon", "--session", "--nofork", "--address=unix:path=/tmp/.X11-unix/bus"], **detached
    )
    start_sound(detached)
    # The format Live Delay accepts from OBS: 30 fps, 1-second keyframes, no B-frames, 48 kHz stereo.
    ffmpeg(
        "-y",
        "-f", "lavfi", "-i", f"testsrc2=s=1920x1080:r=30:d={SECONDS}",
        "-f", "lavfi", "-i", f"color=c=0xC65C80:s=960x540:r=30:d={SECONDS}",
        "-f", "lavfi", "-i", f"sine=f=440:r=48000:d={SECONDS}",
        "-filter_complex",
        f"[1]format=yuv444p,hue=H=2*PI*t/{TURN_SECONDS}[c];"
        "[0][c]overlay=480:270,scale=out_color_matrix=bt709:out_range=tv,format=yuv420p[v]",
        "-map", "[v]", "-map", "2:a",
        "-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high", "-bf", "0",
        "-g", "30", "-keyint_min", "30", "-sc_threshold", "0",
        "-b:v", "6M", "-minrate", "6M", "-maxrate", "6M", "-bufsize", "6M", "-x264-params", "nal-hrd=cbr",
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv",
        "-c:a", "aac", "-ar", "48000", "-ac", "2", "-b:a", "160k",
        "-f", "flv", VIDEO,
    )
    deadline = time.monotonic() + 15
    while not all(os.path.exists(f"/tmp/.X11-unix/{name}") for name in ("X99", "bus", "pulse")):
        if time.monotonic() > deadline:
            sys.exit("The display, session bus or sound server did not start.")
        time.sleep(0.2)


def colour_table():
    """The colour of every half second of the test video, decoded from the file itself."""
    raw = ffmpeg(
        "-i", VIDEO, "-an", "-vf",
        f"crop=200:200,scale=1:1:flags=area:in_color_matrix=bt709,fps={SAMPLES_PER_SECOND}:round=down",
        "-f", "rawvideo", "-pix_fmt", "rgb24", "-", stdout=subprocess.PIPE,
    ).stdout
    return [tuple(raw[i:i + 3]) for i in range(0, len(raw) - 2, 3)]


def grab():
    return ffmpeg(
        "-f", "x11grab", "-video_size", f"{WIDTH}x{HEIGHT}", "-draw_mouse", "0", "-i", DISPLAY,
        "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-", stdout=subprocess.PIPE, env=env,
    ).stdout


def save_screenshot():
    try:
        ffmpeg(
            "-y", "-f", "x11grab", "-video_size", f"{WIDTH}x{HEIGHT}", "-draw_mouse", "0", "-i", DISPLAY,
            "-frames:v", "1", SCREENSHOT, env=env,
        )
    except subprocess.CalledProcessError:
        print("The screenshot could not be saved.")


def middle_colour(frame):
    """Average of a 60 by 60 pixel square in the middle of the screen."""
    totals = [0, 0, 0]
    for y in range(HEIGHT // 2 - 30, HEIGHT // 2 + 30):
        row = frame[(y * WIDTH + WIDTH // 2 - 30) * 3:(y * WIDTH + WIDTH // 2 + 30) * 3]
        for channel in range(3):
            totals[channel] += sum(row[channel::3])
    return tuple(total / 3600 for total in totals)


def visible_moment(colour, table):
    index = min(range(len(table)), key=lambda i: math.dist(colour, table[i]))
    if math.dist(colour, table[index]) > MAX_COLOUR_DISTANCE:
        return None
    return index / SAMPLES_PER_SECOND


def find_start_button(frame):
    """The first button of the start, and then Play in the same place. It is the only solid white area in that row."""
    white = b"\xff" * (100 * 3)
    rows = []
    for y in range(HEIGHT - 140, HEIGHT):
        line = frame[y * WIDTH * 3:(y + 1) * WIDTH * 3]
        at = line.find(white)
        if at != -1:
            rows.append((at // 3 + 50, y))
    return rows[len(rows) // 2] if len(rows) >= 6 else None


def busy_percent(previous):
    """How busy the whole computer was since the last reading, to tell a slow runner from a real fault."""
    with open("/proc/stat", encoding="ascii") as stat:
        fields = [int(value) for value in stat.readline().split()[1:9]]
    now = (sum(fields), fields[3] + fields[4])
    total = now[0] - previous[0]
    return now, 100 * (1 - (now[1] - previous[1]) / total) if total else 0.0


def wait_for(what, probe, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = probe()
        if value:
            return value
        time.sleep(0.5)
    print(f"Gave up after {seconds} seconds waiting for {what}.")
    return None


def receiving():
    try:
        socket.create_connection(("127.0.0.1", 1935), timeout=1).close()
        return True
    except OSError:
        return False


def moves_with_the_clock(matches):
    """True when the newest matches cover enough time and the video advanced at normal speed."""
    if not matches:
        return False
    newest_wall, newest_video, _ = matches[-1]
    for wall, video, _ in matches:
        elapsed = newest_wall - wall
        if elapsed < MATCH_SECONDS:
            return False
        if abs((newest_video - video) - elapsed) <= 2.0:
            return True
    return False


def check():
    table = colour_table()
    if len(table) < SECONDS * SAMPLES_PER_SECOND - 2:
        print(f"The test video is too short: {len(table)} colour samples.")
        return 2

    if not wait_for("the start screen", lambda: find_start_button(grab()), START_TIMEOUT):
        save_screenshot()
        return 1
    if not wait_for("the app to accept video", receiving, 15):
        save_screenshot()
        return 1

    sender = subprocess.Popen(
        ["ffmpeg", "-nostdin", "-v", "error", "-re", "-i", VIDEO, "-c", "copy",
         "-f", "flv", "rtmp://127.0.0.1:1935/live/retake"],
    )
    sent_at = time.monotonic()
    time.sleep(3)

    matches = []
    still = []
    deadline = time.monotonic() + VIDEO_TIMEOUT
    next_click = 0.0
    cpu, _ = busy_percent((0, 0))
    while time.monotonic() < deadline and sender.poll() is None:
        now = time.monotonic()
        frame = grab()
        button = find_start_button(frame)
        if button and now >= next_click:
            print(f"{now - sent_at:5.1f} s  pressing the white button at {button[0]},{button[1]}")
            subprocess.run(
                ["xdotool", "mousemove", str(button[0]), str(button[1]), "click", "1",
                 "mousemove", str(WIDTH - 1), str(HEIGHT - 1)], check=True, env=env
            )
            next_click = now + WAIT  # First Start, and after the wait Play.
        colour = middle_colour(frame)
        moment = visible_moment(colour, table)
        shown = "no test video" if moment is None else f"video from {moment:.1f} s"
        sending = now - sent_at
        if moment is not None and MIN_LAG <= sending - moment <= MAX_LAG:
            matches.append((now, moment, sending - moment))
            shown += f", {sending - moment:.1f} s behind"
        else:
            matches.clear()
        cpu, busy = busy_percent(cpu)
        print(
            f"{sending:5.1f} s  screen {tuple(round(c) for c in colour)}: {shown} (processor {busy:.0f}% busy)",
            flush=True,
        )
        if moves_with_the_clock(matches):
            save_screenshot()
            sender.terminate()
            lags = [lag for _, _, lag in matches]
            print(f"Delayed video moved on screen, {min(lags):.1f} to {max(lags):.1f} seconds behind the source.")
            return 0
        still = [*still, frame] if still and still[-1] == frame else [frame]
        if sending > GAVE_UP_AFTER and moment is None and len(still) >= GAVE_UP_SAMPLES:
            print("The screen stopped changing without showing the video.")
            break
        time.sleep(max(0.0, 1.0 - (time.monotonic() - now)))

    save_screenshot()
    if sender.poll() not in (None, 0):
        print(f"The video sender stopped with status {sender.returncode}: the app closed the stream.")
    sender.terminate()
    print("Delayed video never appeared.")
    return 1


if __name__ == "__main__":
    commands = {"prepare": prepare, "check": check}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        sys.exit("usage: linux-playback-check.py prepare|check")
    try:
        sys.exit(commands[sys.argv[1]]())
    except subprocess.CalledProcessError as error:
        print(f"A test tool failed: {error}")
        sys.exit(2)
