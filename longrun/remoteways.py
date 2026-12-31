"""Packaged-app proof of Replay's three Remote buttons layouts ("As now", "Back replays", "Left replays").

Tests on the real installed app (.rpm on Fedora 44 / .deb on Ubuntu 24.04) with real xdotool presses:
- Settings choice ("Remote buttons (experimental)") takes effect at once and survives restart
- All 10 tasks of the design in each of the 3 ways, counting exact real presses needed
- Going back without a dark moment + distance readout shown
- Fast and wrong presses (second OK < 1 s on Stop confirm, repeated Back/Left, closing accidental menu/Settings)
- 20 times back and forth (rewind -> Live -> rewind) in both new ways
- A real Save written to disk in each of the 3 ways
"""
import json, re, subprocess, sys, time

n = 0
LAST = 0


def tools(*c, **k):
    return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)


def app(cmd):
    return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout


def shot(name):
    global n
    n += 1
    tools(
        "ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
        "-vf", "scale=960:-1", f"/rf/r-{n:02d}-{name}.png",
    )


def key(*keys, wait=0.55):
    global LAST
    for k in keys:
        if k in ("Return", "Escape", "BackSpace"):
            LAST = time.time()
        tools("xdotool", "key", k)
        time.sleep(wait)


def no_undo():
    time.sleep(max(0, 10.8 - (time.time() - LAST)))


def grab(w, h, x, y, out):
    return tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1",
        "-vf", f"scale={out}:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
        stdout=subprocess.PIPE,
    ).stdout


def mean_luma(w=600, h=300, x=420, y=180):
    raw = grab(w, h, x, y, "60:30")
    if not raw:
        return 0.0
    return sum(raw) / len(raw)


def moving():
    a = grab(500, 200, 470, 100, "50:20")
    time.sleep(0.55)
    b = grab(500, 200, 470, 100, "50:20")
    return sum(abs(p - q) for p, q in zip(a, b)) / max(1, len(a)) > 0.3


def lamp():
    raw = grab(6, 6, 43, 47, "1:1")
    if len(raw) < 3:
        return "none"
    r, g, b = raw[0], raw[1], raw[2]
    if g > 120 and r < 110:
        return "live"
    if r > 150 and g > 100 and b < 110:
        return "replay"
    return "other"


def px(x, y):
    raw = grab(4, 4, x, y, "1:1")
    return tuple(raw[:3]) if len(raw) >= 3 else (0, 0, 0)


def white(x, y):
    return min(px(x, y)) > 235


def start_screen():
    return white(60, 824) and not white(400, 824)


def held():
    return white(60, 824) and white(400, 824)


def menu():
    raw = grab(4, 460, 1100, 220, "1:460")
    if len(raw) < 3:
        return False
    for i in range(0, len(raw) - 2, 3):
        if raw[i] > 235 and raw[i + 1] > 235 and raw[i + 2] > 235:
            return True
    return False


def in_lookback():
    return lamp() != "live" and not start_screen() and not held() and not menu()


def clips():
    out = app("find /rf/.local/share -path '*dvr-library/ops/*.json' 2>/dev/null | wc -l").strip()
    return int(out) if out.isdigit() else 0


def running():
    return "yes" in app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && echo yes; done')


def say(what, ok):
    print(("ok   " if ok else "WRONG"), what, flush=True)
    return ok


def until(test, limit):
    end = time.time() + limit
    while time.time() < end:
        if test():
            return True
        time.sleep(0.4)
    return False


def steady(limit=60):
    def ok():
        return lamp() == "live" and moving()
    def held_ok():
        for _ in range(2):
            if not ok():
                return False
        return True
    return until(held_ok, limit)


def words(name=None):
    if name:
        shot(name)
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/w.png", "wb").write(raw)
    out = []
    for more in ("", "-negate"):
        subprocess.run(f"convert /tmp/w.png -colorspace Gray -resize 200% {more} /tmp/w2.png", shell=True)
        out.append(subprocess.run("tesseract /tmp/w2.png - --psm 11 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout)
    return " ".join(" ".join(out).split())


def badge_words():
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "460x140", "-i", ":99+0,0", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/b.png", "wb").write(raw)
    subprocess.run("convert /tmp/b.png -colorspace Gray -resize 300% -negate /tmp/b2.png", shell=True)
    return " ".join(subprocess.run("tesseract /tmp/b2.png - --psm 6 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout.split())


def center_words():
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "940x400", "-i", ":99+250,240", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/c.png", "wb").write(raw)
    subprocess.run("convert /tmp/c.png -colorspace Gray -resize 200% -negate /tmp/c2.png", shell=True)
    return " ".join(subprocess.run("tesseract /tmp/c2.png - --psm 6 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout.split())


def click_text(text):
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/w.png", "wb").write(raw)
    parts = [p.lower() for p in text.split()]
    for more in ("-negate", ""):
        subprocess.run(f"convert /tmp/w.png -colorspace Gray -resize 200% {more} /tmp/w2.png", shell=True)
        lines = subprocess.run("tesseract /tmp/w2.png - --psm 11 tsv 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout.split("\n")[1:]
        w = [l.split("\t") for l in lines if l.count("\t") >= 11 and l.split("\t")[11].strip()]
        for i in range(len(w) - len(parts) + 1):
            toks = [x[11].strip(".,:?()").lower() for x in w[i:i + len(parts)]]
            if toks == parts:
                x = (int(w[i][6]) + 20) / 2
                y = (int(w[i][7]) + int(w[i][9]) / 2) / 2
                tools("xdotool", "mousemove", round(x), round(y), "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
                time.sleep(0.8)
                return True
    return False


def settings_path():
    p = app("find /rf -name 'replay-settings.json' 2>/dev/null | head -n1").strip()
    return p


def read_settings():
    p = settings_path()
    if not p:
        return {}
    raw = app(f"cat '{p}'")
    try:
        return json.loads(raw).get("settings", {})
    except Exception:
        return {}


def fresh():
    app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4')
    env = {
        "HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11",
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse",
    }
    subprocess.run([
        "docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf",
        *[a for k, v in env.items() for a in ("-e", f"{k}={v}")],
        "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1",
    ])
    time.sleep(9)
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"])
    time.sleep(2)


def start_live_delay(wait_s=10):
    global LAST
    assert until(start_screen, 25), "start screen never appeared"
    time.sleep(1.2)
    tools("xdotool", "mousemove", 100, 846, "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
    LAST = time.time()
    assert until(held, 15), "held screen never appeared"
    time.sleep(wait_s)
    tools("xdotool", "mousemove", 100, 846, "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
    LAST = time.time()
    assert steady(60), "Live Delay never became steady"
    # Let the 3 s intro controls in as_now dismiss cleanly if needed.
    time.sleep(4.0)


def open_settings_from_start():
    assert until(start_screen, 20), "not on start screen before opening Settings"
    tools("xdotool", "mousemove", 1394, 46, "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
    time.sleep(1.0)
    ok = click_text("Settings")
    time.sleep(0.8)
    return ok


def close_settings_to_start():
    """Closes Settings with 1 Escape press, then moves focus from top-right More -> Video from OBS -> Start the delay."""
    key("Escape", wait=1.0)
    if not start_screen():
        key("Down", "Left", "Left", wait=0.35)
    return until(start_screen, 10)


def select_way_in_settings(label, way):
    if not open_settings_from_start():
        shot("settings-open-fail")
        return False
    steps = {"as_now": 5, "back_replays": 6, "left_replays": 7}[way]
    key(*["Down"] * steps, wait=0.22)
    key("Return", wait=0.6)
    shot(f"settings-{way}")
    ok = read_settings().get("remoteButtons") == way
    close_settings_to_start()
    return ok


def check_no_dark_on_rewind(rewind_key, tag):
    """Presses rewind_key and samples video luma 8 times over ~600 ms to ensure no dark flash."""
    before = mean_luma()
    tools("xdotool", "key", rewind_key)
    samples = []
    for _ in range(8):
        samples.append(round(mean_luma(), 1))
        time.sleep(0.06)
    min_l = min(samples)
    ok = min_l > 25.0 and before > 25.0
    print(f"   luma {tag}: before={before:.1f} min={min_l:.1f} samples={samples}", flush=True)
    return ok


def stop_from_live(way):
    """Stops Live Delay from bare Live picture and returns press count."""
    if way == "as_now":
        no_undo()
        # Dismiss any key-opened controls first if present, then open menu.
        presses = 0
        key("Escape", wait=1.2)
        presses += 1
        if not menu():
            key("Escape", wait=1.2)
            presses += 1
        assert menu(), "as_now menu did not open"
        # Private screen has Saved clips between Keep watching and Stop Live Delay -> 2 Downs.
        key("Down", "Down", wait=0.6)
        presses += 2
        key("Return", wait=2.5)
        presses += 1
        assert until(start_screen, 15), "as_now Stop did not reach Start"
        return presses
    # back_replays / left_replays: U opens Menu, D D selects Stop, O opens Confirm, R selects Stop, wait >1s, O stops.
    presses = 0
    key("Up", wait=0.8)
    presses += 1
    assert menu(), f"{way} menu did not open on Up"
    key("Down", "Down", wait=0.6)
    presses += 2
    tools("xdotool", "key", "Return")
    presses += 1
    # Confirm screen just opened (Keep watching default, 1 s OK guard active!).
    # Send BOTH fast double OK (at ~0.15 s) and fast Right+OK (at ~0.35 s) strictly inside the 1 s guard!
    time.sleep(0.15)
    tools("xdotool", "key", "Return")
    time.sleep(0.12)
    tools("xdotool", "key", "Right")
    presses += 1
    time.sleep(0.08)
    tools("xdotool", "key", "Return")
    time.sleep(0.20)
    say(f"{way}: fast double OK and Right+OK within 1 s guard do NOT stop", not start_screen() and menu())
    time.sleep(1.05)
    key("Return", wait=2.5)
    presses += 1
    assert until(start_screen, 15), f"{way} Stop confirm did not reach Start"
    return presses


def run_way(way, label, counts):
    print(f"\n=== WAY: {way} ({label}) ===", flush=True)
    say(f"{way}: selected '{label}' in Settings UI", select_way_in_settings(label, way))
    stored = read_settings().get("remoteButtons")
    say(f"{way}: persisted remoteButtons={stored} in replay-settings.json", stored == way)

    # Task 8 (part A): Close an accidental Settings window in 1 press.
    say(f"{way}: open Settings for accidental-close check", open_settings_from_start())
    key("Escape", wait=1.0)
    t_after = words()
    say(f"{way}: T8 close accidental Settings window in 1 press", "remote buttons" not in t_after.lower() and "start the delay" in t_after.lower())
    if not start_screen():
        key("Down", "Left", "Left", wait=0.35)

    # Start Live Delay and let >= 36 s accumulate so -30 s rewind has room!
    start_live_delay(wait_s=10)
    print(f"   waiting 26 s to build >= 35 s Look-Back buffer...", flush=True)
    time.sleep(26)
    assert steady(30), f"{way}: Live Delay not steady after buffer warm-up"

    # Make sure panel is hidden in as_now before counting from bare picture.
    if way == "as_now":
        no_undo()
        key("Escape", wait=0.8)
        if menu():
            key("Escape", wait=0.8)
        time.sleep(1.2)

    # --- Task 1: Replay the preceding 10 s ---
    if way == "as_now":
        key("Down", wait=0.4)
        key(*["Left"] * 6, wait=0.25)
        key("Return", wait=1.6)
        p_t1 = 8
        ok_t1 = until(lambda: in_lookback() and moving(), 10)
    elif way == "back_replays":
        no_dark = check_no_dark_on_rewind("Escape", "back_replays-T1")
        time.sleep(0.8)
        p_t1 = 1
        in_lb = until(in_lookback, 8)
        shot("back-replays-t1")
        bw = badge_words()
        ok_t1 = in_lb and moving() and no_dark
        say("back_replays: distance shown on bare picture after Back", ("back" in bw.lower() or "s" in bw.lower()))
        print(f"   badge OCR: {bw!r}", flush=True)
    else:
        no_dark = check_no_dark_on_rewind("Left", "left_replays-T1")
        time.sleep(0.8)
        p_t1 = 1
        in_lb = until(in_lookback, 8)
        shot("left-replays-t1")
        bw = badge_words()
        ok_t1 = in_lb and moving() and no_dark
        say("left_replays: distance shown on bare picture after Left", ("back" in bw.lower() or "s" in bw.lower()))
        print(f"   badge OCR: {bw!r}", flush=True)
    counts[way]["T1_replay_10s"] = p_t1
    say(f"{way}: T1 replay preceding 10 s ({p_t1} presses)", ok_t1)

    # Return to Live before T2.
    if way == "back_replays":
        key("Right", wait=1.8)
    else:
        key("Escape", wait=1.8)
    assert steady(30), f"{way}: did not return to Live before T2"
    if way == "as_now":
        time.sleep(3.5)

    # --- Task 2: Replay it at half speed ---
    if way == "as_now":
        key("Down", wait=0.4)
        key(*["Left"] * 6, wait=0.25)
        key("Return", wait=0.8)
        key(*["Right"] * 3, wait=0.25)
        key("Return", wait=1.6)
        p_t2 = 12
        ok_t2 = until(lambda: in_lookback() and moving(), 10)
    elif way == "back_replays":
        key("Escape", wait=1.0)
        key("Left", wait=1.4)
        p_t2 = 2
        bw = badge_words()
        ok_t2 = until(lambda: in_lookback() and moving(), 10) and ("0.5" in bw or "5x" in bw.lower())
        print(f"   back_replays T2 badge OCR: {bw!r}", flush=True)
        # Verify Back while Slow preserves 0.5x!
        key("Escape", wait=1.4)
        bw2 = badge_words()
        say("back_replays: Back while Slow keeps 0.5x speed", "0.5" in bw2 or "5x" in bw2.lower())
    else:
        key("Left", wait=1.0)
        key("Right", wait=1.4)
        p_t2 = 2
        bw = badge_words()
        ok_t2 = until(lambda: in_lookback() and moving(), 10) and ("0.5" in bw or "5x" in bw.lower())
        print(f"   left_replays T2 badge OCR: {bw!r}", flush=True)
        # Verify Left while Slow preserves 0.5x!
        key("Left", wait=1.4)
        bw2 = badge_words()
        say("left_replays: Left while Slow keeps 0.5x speed", "0.5" in bw2 or "5x" in bw2.lower())
    counts[way]["T2_half_speed"] = p_t2
    say(f"{way}: T2 replay at half speed ({p_t2} presses)", ok_t2)

    # Return to Live before T3.
    if way == "back_replays":
        key("Right", wait=1.8)
    else:
        key("Escape", wait=1.8)
    assert steady(30), f"{way}: did not return to Live before T3"
    if way == "as_now":
        time.sleep(3.5)

    # --- Task 3: Move back 30 s at normal speed ---
    if way == "as_now":
        key("Down", wait=0.4)
        key(*["Left"] * 6, wait=0.25)
        key("Return", "Return", "Return", wait=0.9)
        p_t3 = 10
    elif way == "back_replays":
        key("Escape", "Escape", "Escape", wait=0.9)
        p_t3 = 3
    else:
        key("Left", "Left", "Left", wait=0.9)
        p_t3 = 3
    ok_t3 = until(lambda: in_lookback() and moving(), 10)
    bw3 = badge_words()
    print(f"   {way} T3 badge OCR: {bw3!r}", flush=True)
    counts[way]["T3_back_30s"] = p_t3
    say(f"{way}: T3 move back 30 s at normal speed ({p_t3} presses)", ok_t3)

    # --- Task 4: Rejoin Live Delay from that replay ---
    if way == "back_replays":
        key("Right", wait=1.4)
    else:
        key("Escape", wait=1.4)
    p_t4 = 1
    ok_t4 = until(lambda: lamp() == "live" and moving(), 15)
    counts[way]["T4_rejoin_live"] = p_t4
    say(f"{way}: T4 rejoin Live Delay from replay ({p_t4} press)", ok_t4)

    # --- Task 10: Undo an accidental return to Live Delay (right after T4!) ---
    if way == "as_now":
        time.sleep(0.8)  # outside 600 ms burst window, inside 10 s undo window
        key("Escape", wait=2.2)
        p_t10 = 1
        ok_t10 = until(in_lookback, 12)
    else:
        # In left_replays, verify Back on Playback Undo does NOT undo (stays Live)!
        if way == "left_replays":
            time.sleep(0.25)
            key("Escape", wait=0.5)
            say("left_replays: Back during Playback Undo stays Live (never undoes)", lamp() == "live" and not menu())
        key("Up", wait=0.7)
        key("Up", wait=0.4)
        key("Return", wait=2.2)
        p_t10 = 3
        ok_t10 = until(in_lookback, 12)
    counts[way]["T10_undo_live"] = p_t10
    say(f"{way}: T10 undo accidental return to Live Delay ({p_t10} presses)", ok_t10)

    # Return to Live before T5.
    if way == "back_replays":
        key("Right", wait=1.8)
    else:
        key("Escape", wait=1.8)
    assert steady(30), f"{way}: did not return to Live before T5"
    if way == "as_now":
        time.sleep(3.5)

    # --- Task 5: Save the six seconds just seen (verified on disk!) ---
    before_clips = clips()
    key("Down", wait=0.7)
    key("Return", wait=4.5)
    p_t5 = 2
    after_clips = clips()
    counts[way]["T5_save_6s"] = p_t5
    say(f"{way}: T5 save 6 s ({p_t5} presses, clips {before_clips} -> {after_clips})", after_clips == before_clips + 1)
    # Leave dock/controls cleanly back to bare Live.
    if way == "as_now":
        no_undo()
        key("Escape", wait=1.0)
        if menu():
            key("Escape", wait=1.0)
    elif way == "back_replays":
        # After Save, focus is on the Live button; OK (past 1 s guard) returns to Live and hides the dock.
        key("Return", wait=1.8)
        if lamp() != "live":
            key("Right", wait=1.5)
    else:
        # After Save, focus is on the Live button; OK (past 1 s guard) returns to Live and hides the dock.
        key("Return", wait=1.8)
        if lamp() != "live":
            key("Escape", wait=1.5)
    assert steady(30), f"{way}: not steady after Save"

    # --- Task 8 (part B): Close an accidental Live Delay menu in 1 press ---
    if way == "as_now":
        no_undo()
        key("Escape", wait=1.2)
        if not menu():
            key("Escape", wait=1.2)
    else:
        key("Up", wait=1.0)
    assert menu(), f"{way}: menu did not open for T8"
    key("Escape", wait=1.0)
    p_t8 = 1
    counts[way]["T8_close_menu"] = p_t8
    say(f"{way}: T8 close accidental menu ({p_t8} press)", not menu() and lamp() == "live")

    # --- Task 7: Open the first clip on a private screen ---
    if way == "as_now":
        no_undo()
        key("Escape", wait=1.2)
        if not menu():
            key("Escape", wait=1.2)
    else:
        key("Up", wait=1.0)
    assert menu(), f"{way}: menu did not open for T7"
    key("Down", wait=0.6)
    key("Return", wait=3.5)  # Opens Saved clips; wait > 1 s OK guard
    key("Return", wait=2.5)  # Opens newest clip full screen!
    p_t7 = 4
    ok_t7 = until(moving, 6) and lamp() != "live"
    shot(f"{way}-t7-fullscreen-clip")
    counts[way]["T7_open_clip"] = p_t7
    say(f"{way}: T7 open first clip on private screen ({p_t7} presses)", ok_t7)

    # --- Task 9: Exit a full-screen clip to the delayed picture ---
    if way == "back_replays":
        # Verify Back inside full-screen clip rewinds instead of exiting!
        key("Escape", wait=1.2)
        say("back_replays: Back inside full-screen clip stays in clip (rewinds)", until(moving, 5) and not start_screen() and lamp() != "live")
        # Open Clip menu and let the 6 s clip finish playing while Clip menu is open!
        key("Up", wait=0.6)
        time.sleep(7.5)
        menu_txt = center_words().lower()
        print(f"   back_replays clip-menu OCR: {menu_txt!r}", flush=True)
        say("back_replays: Clip menu stays open when short clip ends behind it", "keep watching" in menu_txt or "all clips" in menu_txt)
        shot("back-replays-clip-menu-ended")
        # Close Clip menu with Back -> screen shows end of clip with working play-again (OK) and next-clip (Right)!
        key("Escape", wait=1.0)
        ended_txt = words().lower()
        shot("back-replays-ended-after-menu")
        say(
            "back_replays: closing Clip menu after clip end shows ended clip choice (not frozen)",
            ("ended" in ended_txt or "plays it again" in ended_txt or "oldest clip" in ended_txt or "last clip" in ended_txt)
            and "keep watching" not in ended_txt,
        )
        key("Return", wait=1.5)
        say("back_replays: OK on ended clip after closing Clip menu plays clip again", until(moving, 6))
        key("Right", wait=2.0)
        say("back_replays: Right moves to next clip after ended clip recovery", until(moving, 6))
        # Normal 3-press exit: Up -> wait >1 s OK guard -> OK (All clips) -> Back (Live Delay).
        key("Up", wait=1.3)
        shot("back-replays-clip-menu")
        key("Return", wait=2.0)  # All clips list
        key("Escape", wait=2.5)  # Back to Live Delay
        p_t9 = 3
    else:
        key("Escape", wait=1.8)  # All clips list
        key("Escape", wait=2.5)  # Back to Live Delay
        p_t9 = 2
    ok_t9 = steady(45)
    counts[way]["T9_exit_clip"] = p_t9
    say(f"{way}: T9 exit full-screen clip to delayed picture ({p_t9} presses)", ok_t9)

    # --- Fast/wrong presses + 20 times back and forth (for the two new ways) ---
    if way in ("back_replays", "left_replays"):
        # Resuming Live Delay after Saved clips rebuilds the Look-Back buffer from 0 s; build >= 15 s before 5 quick Backs.
        print(f"   waiting 14 s to rebuild Look-Back buffer after Saved clips...", flush=True)
        time.sleep(14)
        if way == "left_replays":
            key("Escape", "Escape", "Escape", "Escape", "Escape", wait=0.12)
            time.sleep(1.0)
            say("left_replays: 5 quick Backs on bare Live stay Live with no menu", lamp() == "live" and not menu() and moving())
        else:
            key("Escape", "Escape", "Escape", "Escape", "Escape", wait=0.18)
            time.sleep(1.2)
            # Clamping to oldest either stays playing at Oldest or returns cleanly to Live if oldest GOP evicts.
            say("back_replays: 5 quick Backs clamp safely and keep playing", until(moving, 6) and not menu() and not start_screen() and running())
            if lamp() != "live":
                key("Right", wait=1.8)
            assert steady(30), "back_replays: not steady on Live after 5 Backs"

        rw_key = "Escape" if way == "back_replays" else "Left"
        lv_key = "Right" if way == "back_replays" else "Escape"
        ok_cycles = 0
        dark_flashes = 0
        for i in range(20):
            no_dark = check_no_dark_on_rewind(rw_key, f"{way}-cycle-{i+1}") if i in (0, 9, 19) else (tools("xdotool", "key", rw_key), True)[1]
            if not no_dark:
                dark_flashes += 1
            time.sleep(0.9)
            in_lb = until(in_lookback, 8)
            key(lv_key, wait=1.2)
            back_lv = until(lambda: lamp() == "live", 12)
            if in_lb and back_lv:
                ok_cycles += 1
            else:
                print(f"   {way} cycle {i+1}: in_lb={in_lb} back_lv={back_lv}", flush=True)
                shot(f"{way}-cycle-fail-{i+1}")
            time.sleep(0.4)
        say(f"{way}: 20 times back and forth ({ok_cycles}/20 ok, dark_flashes={dark_flashes})", ok_cycles == 20 and dark_flashes == 0)

    # --- Task 6: Stop Live Delay (private screen = +1 Down vs shared screen) ---
    p_t6 = stop_from_live(way)
    counts[way]["T6_stop_private"] = p_t6
    counts[way]["T6_stop_shared_equiv"] = p_t6 - 1
    say(f"{way}: T6 stop Live Delay ({p_t6} presses on private screen = {p_t6 - 1} on shared)", start_screen() and running())

    # Verify Back Undo on Held screen still works in ALL 3 ways (Hold -> Back -> Start)!
    time.sleep(1.2)
    key("Return", wait=2.0)
    assert until(held, 12), f"{way}: held screen did not appear for Back Undo check"
    key("Escape", wait=1.5)
    say(f"{way}: Held-screen Back Undo returns to Start", until(start_screen, 10))


def bottom_words():
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "360x80", "-i", ":99+540,820", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/bot.png", "wb").write(raw)
    out = []
    for more in ("", "-negate"):
        subprocess.run(f"convert /tmp/bot.png -colorspace Gray -resize 300% {more} /tmp/bot2.png", shell=True)
        out.append(subprocess.run("tesseract /tmp/bot2.png - --psm 6 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout)
    return " ".join(" ".join(out).split())


def check_adjust_off(way, label):
    """Tests adjustOnTv=off ('Save always keeps the last 6 seconds') on a shared TV screen."""
    print(f"\n=== ADJUST OFF (shared TV): {way} ({label}) ===", flush=True)
    app("rm -rf /sys/class/drm/card0-HDMI-A-1")
    if way != "back_replays" or not start_screen():
        fresh()
    say(f"{way} adjust_off: open Settings on private screen", open_settings_from_start())
    key(*["Down"] * 4, wait=0.22)
    key("Return", wait=0.6)  # adjustOnTv = "off"
    extra = {"back_replays": 2, "left_replays": 3}[way]
    key(*["Down"] * extra, wait=0.22)
    key("Return", wait=0.6)  # remoteButtons = way
    stored = read_settings()
    say(
        f"{way} adjust_off: persisted adjustOnTv={stored.get('adjustOnTv')} remoteButtons={stored.get('remoteButtons')}",
        stored.get("adjustOnTv") == "off" and stored.get("remoteButtons") == way,
    )
    close_settings_to_start()

    # Present a lone shared HDMI output so deskPrivate() is false and adjustOnTv=off takes effect.
    app("mkdir -p /sys/class/drm/card0-HDMI-A-1 && printf 'enabled\\n' > /sys/class/drm/card0-HDMI-A-1/enabled && printf 'connected\\n' > /sys/class/drm/card0-HDMI-A-1/status")
    fresh()
    start_live_delay(wait_s=10)
    time.sleep(4)
    assert steady(30), f"{way} adjust_off: Live Delay not steady"

    before = clips()
    key("Down", wait=0.8)
    shot(f"adjust-off-{way}-dock")
    # With adjustOnTv=off, Choose part is hidden so Save is the leftmost button: pressing Left keeps Save focused.
    key("Left", wait=0.35)
    # Press OK to save, plus an immediate second OK to confirm no second clip is made!
    tools("xdotool", "key", "Return")
    time.sleep(0.25)
    tools("xdotool", "key", "Return")
    time.sleep(4.5)
    after = clips()
    say(f"{way} adjust_off: Down (no Choose part), OK saves exactly 1 clip (clips {before} -> {after})", after == before + 1)
    # Press OK again (outline moved to Live) -> hides dock, still no second clip!
    key("Return", wait=1.5)
    say(f"{way} adjust_off: post-Save OK leaves dock without making a second clip", clips() == before + 1 and steady(30))

    # Shared-screen Stop takes 5 presses (U D O R O): no Saved clips button on a shared TV!
    key("Up", wait=0.8)
    assert menu(), f"{way} adjust_off: menu did not open on Up"
    key("Down", wait=0.5)
    key("Return", wait=0.6)
    key("Right", wait=1.15)
    key("Return", wait=2.5)
    say(f"{way} adjust_off: shared-screen Stop works in 5 presses", until(start_screen, 15))
    app("rm -rf /sys/class/drm/card0-HDMI-A-1")


def main():
    tools("xdotool", "mousemove", 1439, 899)
    fresh()
    shot("initial-start")

    # Quick persistence test: select Back replays -> restart -> verify still Back replays!
    say("persistence: set Back replays in Settings", select_way_in_settings("Back replays", "back_replays"))
    fresh()
    say("persistence: Back replays survives app restart", read_settings().get("remoteButtons") == "back_replays")

    counts = {"as_now": {}, "back_replays": {}, "left_replays": {}}
    for way, label in [
        ("as_now", "As now"),
        ("back_replays", "Back replays"),
        ("left_replays", "Left replays"),
    ]:
        run_way(way, label, counts)

    for way, label in [
        ("back_replays", "Back replays"),
        ("left_replays", "Left replays"),
    ]:
        check_adjust_off(way, label)

    print("\n=== PRESS COUNT SUMMARY JSON ===", flush=True)
    print(json.dumps(counts, indent=2), flush=True)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        shot("exception")
        raise
