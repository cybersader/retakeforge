#!/usr/bin/env python3
"""The steps of a person with a camera, for linux-camera-check.sh.

The test picture carries the time in a row of black and white squares, so a screenshot shows which
moment is visible. Words and buttons are found on the screen by reading it, never by asking the app.
"""

import csv
import io
import os
import subprocess
import sys
import time

sys.path.insert(0, "/")
from check import HEIGHT, WIDTH, env, ffmpeg, find_start_button, grab, wait_for  # noqa: E402  (linux-playback-check.py)

CAMERA = "/dev/video10"
# The live picture is only for a screen that nobody else sees. Without any real screen, Replay cannot know that.
PRIVATE = os.environ.get("SCREEN") == "private"
SHOTS = "/rf/shots"
STATE = "/rf/writers"
BITS, SQUARE, LEFT, TOP = 10, 60, 280, 330
# The time between Start and Play is the delay. The upper limit leaves room for a slow shared runner.
WAIT = 11.0
MIN_LAG, MAX_LAG = 9.0, 22.0


def squares(obs):
    """White, black, a square that tells OBS from the camera, then the half seconds in binary."""
    box = "drawbox=x={}:y={}:w={}:h={}:t=fill:color={}"
    parts = [box.format(LEFT, TOP, SQUARE * (BITS + 3), SQUARE, "black"), box.format(LEFT, TOP, SQUARE, SQUARE, "white")]
    if obs:
        parts.append(box.format(LEFT + 2 * SQUARE, TOP, SQUARE, SQUARE, "white"))
    for bit in range(BITS):
        parts.append(box.format(LEFT + (3 + bit) * SQUARE, TOP, SQUARE, SQUARE, "white")
                     + f":enable='gte(mod(t*2/{2 ** bit},2),1)'")
    return ",".join(parts)


def begin(name, *output, sound=()):
    """Start sending, and remember when, so a later step knows which moment should be visible."""
    os.makedirs(STATE, exist_ok=True)
    picture = ["-re", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30"]
    with open(f"{STATE}/{name}.log", "w", encoding="utf-8") as log:
        writer = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", *picture, *sound, "-vf", squares(name == "obs"), *output],
                                  stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    with open(f"{STATE}/{name}", "w", encoding="ascii") as state:
        state.write(f"{writer.pid} {time.time()}")
    time.sleep(2)
    if writer.poll() is not None:
        with open(f"{STATE}/{name}.log", encoding="utf-8") as log:
            sys.exit(f"The test picture for {name} did not start: {log.read()}")


def camera_on():
    begin("camera", "-pix_fmt", "yuyv422", "-f", "v4l2", CAMERA)


def obs_on():
    begin("obs", "-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-pix_fmt", "yuv420p", "-bf", "0", "-g", "30",
          "-c:a", "aac", "-ar", "48000", "-ac", "2", "-f", "flv", "rtmp://127.0.0.1:1935/live/retake",
          sound=("-f", "lavfi", "-i", "sine=r=48000"))


def end(name):
    with open(f"{STATE}/{name}", encoding="ascii") as state:
        pid = state.read().split()[0]
    subprocess.run(["kill", "-KILL", pid], check=False)
    time.sleep(1)


def shot(name):
    os.makedirs(SHOTS, exist_ok=True)
    count = len(os.listdir(SHOTS)) + 1
    path = f"{SHOTS}/{count:02}-{name}.png"
    ffmpeg("-y", "-f", "x11grab", "-video_size", f"{WIDTH}x{HEIGHT}", "-draw_mouse", "0", "-i", env["DISPLAY"],
           "-frames:v", "1", path, env=env)
    return path


def words(path=None):
    """Every word on the screen, or in a picture of it, with its place. Twice the size, because the reader likes large letters."""
    source = ["-i", path] if path else ["-f", "x11grab", "-video_size", f"{WIDTH}x{HEIGHT}", "-draw_mouse", "0", "-i", env["DISPLAY"]]
    picture = ffmpeg(*source, "-frames:v", "1",
                     "-vf", "scale=iw*2:ih*2,format=gray", "-f", "image2pipe", "-c:v", "png", "-", stdout=subprocess.PIPE, env=env).stdout
    found = []
    # The usual mode reads the page, and the second one finds single buttons.
    for mode in ("3", "11"):
        table = subprocess.run(["tesseract", "-", "-", "--psm", mode, "tsv"], input=picture, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, check=True).stdout.decode("utf-8", "replace")
        for row in csv.DictReader(io.StringIO(table), delimiter="\t", quoting=csv.QUOTE_NONE):
            if (row["text"] or "").strip():
                found.append((row["text"].strip(), int(row["left"]) / 2, int(row["top"]) / 2, int(row["width"]) / 2, int(row["height"]) / 2))
    return found


def place(text, seen):
    """The reader sometimes loses the space between two words, so "LiveDelay 12s" counts as well."""
    wanted = text.split()
    glued = "".join(wanted).lower()
    for at in range(len(seen)):
        for count in range(len(wanted), 0, -1):
            part = seen[at:at + count]
            if len(part) < count:
                continue
            if count == len(wanted):
                found = all(word.lower() in got[0].lower() for word, got in zip(wanted, part))
            else:
                found = glued in "".join(got[0] for got in part).lower()
            if found:
                right = part[-1]
                return (part[0][1] + right[1] + right[3]) / 2, (part[0][2] + right[2] + right[4]) / 2
    return None


def reads(text, seconds=20, below=0):
    spot = wait_for(f"the words {text!r}", lambda: place(text, [word for word in words() if word[2] >= below]), seconds)
    if not spot:
        shot("not-found")
        sys.exit(f"The screen never said {text!r}. It said: {' '.join(word[0] for word in words())}")
    print(f"      the screen says {text!r}", flush=True)
    return spot


def click(text, seconds=20, below=0):
    x, y = reads(text, seconds, below)
    subprocess.run(["xdotool", "mousemove", str(round(x)), str(round(y)), "click", "1"], check=True, env=env)
    time.sleep(1)


def press_at(spot):
    """Reading the screen takes seconds, so quick presses use a place that was read before."""
    subprocess.run(["xdotool", "mousemove", str(round(spot[0])), str(round(spot[1])), "click", "1"], check=True, env=env)
    time.sleep(0.7)


def key(name):
    subprocess.run(["xdotool", "key", name], check=True, env=env)
    time.sleep(0.6)


def visible(frame):
    """(is it OBS, moment in seconds) from the squares, or None."""
    scale = min(WIDTH / 1280, HEIGHT / 720)
    left, top = (WIDTH - 1280 * scale) / 2, (HEIGHT - 720 * scale) / 2

    def bright(at):
        x, y = int(left + (LEFT + (at + 0.5) * SQUARE) * scale), int(top + (TOP + SQUARE / 2) * scale)
        total = 0
        for row in range(y - 8, y + 8):
            total += sum(frame[(row * WIDTH + x - 8) * 3:(row * WIDTH + x + 8) * 3])
        return total / (16 * 16 * 3)

    if bright(0) < 170 or bright(1) > 70:
        return None
    return bright(2) > 120, sum(2 ** bit for bit in range(BITS) if bright(3 + bit) > 120) / 2


def white_button(what):
    """Start and Play are the only white button, always in the same place. Dark words on white are hard to read here."""
    spot = wait_for(f"the button {what!r}", lambda: find_start_button(grab()), 20)
    if not spot:
        shot("no-button")
        sys.exit(f"There was no button {what!r}.")
    subprocess.run(["xdotool", "mousemove", str(spot[0]), str(spot[1]), "click", "1",
                    "mousemove", str(WIDTH - 1), str(HEIGHT - 1)], check=True, env=env)
    time.sleep(1)


def play():
    """Watch from the held moment on."""
    time.sleep(WAIT)
    shot("held")
    white_button("Play from here")


def start():
    time.sleep(1.5)
    white_button("Start the delay")
    play()


def live(name, seconds=30):
    """The camera is on the start screen as it is now, not the moment from before."""
    with open(f"{STATE}/{name}", encoding="ascii") as state:
        began = float(state.read().split()[1])
    lags = []

    def now():
        seen = visible(grab())
        if seen and seen[0] == (name == "obs"):
            lags.append(time.time() - began - seen[1])
        return len(lags) >= 6
    if not wait_for("the live picture", now, seconds) or max(lags[-4:]) > 4:
        shot("no-live-picture")
        sys.exit(f"The live picture from {name} did not appear. Behind by: {lags}")
    print(f"      live picture from {name}, {min(lags[-4:]):.1f} to {max(lags[-4:]):.1f} seconds late", flush=True)


def delayed(name, seconds=75):
    """The picture of this source moves on the screen at normal speed, about as late as the wait was long."""
    with open(f"{STATE}/{name}", encoding="ascii") as state:
        began = float(state.read().split()[1])
    good, deadline = [], time.monotonic() + seconds
    while time.monotonic() < deadline:
        now, seen = time.time(), visible(grab())
        lag = now - began - seen[1] if seen and seen[0] == (name == "obs") else None
        if lag is not None and MIN_LAG <= lag <= MAX_LAG:
            good.append((now, lag))
            if now - good[0][0] >= 6 and max(l for _, l in good) - min(l for _, l in good) <= 2:
                print(f"      delayed picture from {name}, {min(l for _, l in good):.1f} to {max(l for _, l in good):.1f} seconds late", flush=True)
                return
        else:
            good = []
        time.sleep(0.5)
    shot("no-delayed-picture")
    sys.exit(f"The delayed picture from {name} did not appear. Last seen: {visible(grab())}")


def step(text):
    print(f"{time.strftime('%H:%M:%S')}  {text}", flush=True)


def back_to_start(expect_hint=None):
    """Escape opens the menu over the delayed picture. The first one may only hide the controls."""
    time.sleep(11)  # For ten seconds after a press, Escape takes it back instead.
    for _ in range(6):
        key("Escape")
        time.sleep(0.8 if expect_hint else 0.4)  # Give the directions half a second before Down.
        seen = words(shot("menu-first" if expect_hint else "menu-reopened")) if expect_hint is not None else words()
        spot = place("Stop", [w for w in seen if w[0] == "Stop"])
        if spot:
            if expect_hint is not None:
                if not place("Show the hints again", seen):
                    sys.exit("The menu did not offer to show the hints again.")
                shown = bool(place("Back closes", seen) or place("OK chooses", seen))
                if shown != expect_hint:
                    sys.exit(f"Expected menu help: {expect_hint}. Read: {' '.join(w[0] for w in seen)}")
                if shown:
                    step("The menu explains the keys. Down moves the selection and retires the hint")
                    key("Down")
                    expect_hint = None  # A second attempt would already know it.
                else:
                    step("After closing and reopening Replay the menu still works without the learned hint")
            subprocess.run(["xdotool", "mousemove", str(round(spot[0])), str(round(spot[1])), "click", "1"], check=True, env=env)
            if wait_for("the start screen", lambda: place("Same as before", words()), 12):
                return
            # Live Delay closes the menu when the picture is gone for a moment, and reading the screen takes seconds.
            print("      NOTE: the menu was gone before the click, so it is opened again", flush=True)
        time.sleep(1)
    shot("no-menu")
    sys.exit("The menu with Stop did not open.")


def first():
    step("Replay was started from its menu entry while the camera was already plugged in")
    reads("Test camera", 75)
    shot("camera-selected")
    if PRIVATE:
        step("The camera is on the screen before the start")
        live("camera")
        shot("live-before-the-start")
    step("Hold a moment, and play from it")
    start()
    delayed("camera")
    shot("camera-delayed")
    step("Save once")
    key("s")
    # The note is short, and reading the screen is slow. So take pictures first and read them afterwards.
    notes = []
    for _ in range(4):
        notes.append(shot("saved"))
        time.sleep(0.5)
    if not any(place("Saved clip", words(path)) for path in notes):
        sys.exit("The screen never said that the clip was saved.")
    for path in notes[1:]:
        os.remove(path)
    step("The camera is unplugged while Live Delay runs")
    end("camera")
    reads("The camera stopped sending video", 40)
    shot("camera-unplugged")


def gone():
    step("The camera is still gone: Start again asks to plug it in, and Choose another camera opens the start screen")
    click("Start again")
    reads("Plug it in")
    shot("still-gone")
    click("Choose another camera")
    reads("Video from OBS")
    reads("No camera was found")
    shot("no-camera")


def back():
    step("The camera is plugged in again, and nobody touches the computer")
    reads("Test camera", 30)
    shot("camera-back")
    start()
    delayed("camera")
    shot("camera-back-delayed")
    back_to_start(expect_hint=True)
    reads("Same as before")
    click("Test camera")
    reads("Where the picture comes from")
    shot("camera-window")
    source = reads("Test camera", below=HEIGHT * 0.1)
    key("Escape")
    step("Stop a held moment, and choose the video from OBS while Undo is still offered")
    name = reads("Test camera")
    # After Escape the selected button is white, and that is the camera.
    press_at(reads("Start the delay", below=HEIGHT * 0.8))
    time.sleep(5)
    stop = reads("Stop", below=HEIGHT * 0.8)
    press_at(stop)
    stopped = time.monotonic()
    press_at(name)
    press_at(source)
    key("Down")
    key("Return")
    time.sleep(1)
    picture = shot("source-changed-after-stop")
    if time.monotonic() - stopped > 9:
        sys.exit("The change of the source took too long, so this says nothing about Undo.")
    if place("Undo", words(picture)):
        sys.exit("Undo is still offered, although its camera is not the source any more.")
    print("      Undo ended with its camera", flush=True)
    reads("No video is coming from OBS yet")
    shot("obs-chosen")
    click("Done")
    reads("Video from OBS")
    obs_on()
    if PRIVATE:
        live("obs")
    shot("obs-arriving")
    start()
    delayed("obs")
    shot("obs-delayed")
    back_to_start()
    end("obs")


def again():
    step("Replay was closed after OBS was used, and it is opened again. The camera is there, and OBS is silent")
    reads("Video from OBS", 75)
    reads("No video is coming from OBS yet")
    shot("obs-remembered")
    time.sleep(1.5)
    white_button("Start the delay")
    reads("No video is coming from OBS yet")
    shot("obs-remembered-waiting")
    step("Stop before any video arrived leads to the start screen, without an offer to undo it")
    press_at(reads("Stop", below=HEIGHT * 0.8))
    reads("Same as before")
    seen = words(shot("stopped-without-a-moment"))
    if place("Live Delay stopped", seen) or place("Undo", seen):
        sys.exit("Stop without a moment led to the old page, or offers Undo.")
    time.sleep(1)
    white_button("Start the delay")
    obs_on()
    play()
    delayed("obs")
    shot("obs-remembered-delayed")
    back_to_start(expect_hint=False)
    step("And back to the camera, while OBS goes on sending")
    click("Video from OBS")
    click("Video from OBS")
    key("Up")
    key("Return")
    reads("Picture quality")
    click("Done")
    reads("Test camera")
    start()
    delayed("camera")
    shot("camera-after-obs")
    end("obs")


def minute():
    """The picture of `camera` comes from a program and stutters. This one has its own clock, as real cameras do."""
    step("A second camera is plugged in. It is chosen and tested for one minute")
    back_to_start()
    reads("Test camera")
    time.sleep(4)
    click("Test camera")
    reads("Where the picture comes from")
    key("Down")
    # Its name is hard to read in some fonts, but only this camera has 1080p.
    for _ in range(3):
        # The camera before this one closes first, and then the picture quality of the new one is there.
        if wait_for("the camera with 1080p", lambda: place("1080p", words()), 6):
            break
        key("Return")
    reads("1080p", 5)
    shot("second-camera-chosen")
    click("Test the camera")
    time.sleep(3)
    shot("test-running")
    passed = wait_for("the end of the test", lambda: place("The camera works", words()) or place("Copy details", words()), 120)
    path = shot("test-result")
    print(f"      the test says: {' '.join(word[0] for word in words(path))}", flush=True)
    if not passed or not place("The camera works", words(path)):
        if passed:
            click("Copy details")
            print(subprocess.run(["xclip", "-selection", "clipboard", "-o"], stdout=subprocess.PIPE, env=env, timeout=10, check=False).stdout.decode())
        sys.exit("The test of one minute did not pass.")
    click("Done")
    start()
    reads("Live Delay 1", 60)
    shot("second-camera-delayed")


STEPS = {"camera": camera_on, "first": first, "gone": gone, "back": back, "again": again, "minute": minute}
if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1] not in STEPS:
        sys.exit(f"usage: linux-camera-check.py {'|'.join(STEPS)}")
    STEPS[sys.argv[1]]()
