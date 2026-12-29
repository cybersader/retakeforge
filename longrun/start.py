"""A whole practice with only the keys of a TV remote, in the installed app. One picture after every step."""
import subprocess, time
n = 0
def tools(*c, **k): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)
def app(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
def shot(name):
    global n; n += 1
    tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
          "-vf", "scale=960:-1", f"/rf/r-{n:02d}-{name}.png")
LAST = 0
def key(*keys, wait=0.7):
    global LAST
    for k in keys:
        if k in ("Return", "Escape", "BackSpace"): LAST = time.time()
        tools("xdotool", "key", k); time.sleep(wait)
def no_undo():
    """Back takes the last press back for ten seconds. After that it opens the menu."""
    time.sleep(max(0, 10.8 - (time.time() - LAST)))
def grab(w, h, x, y, out):
    return tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1",
                 "-vf", f"scale={out}:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "-", stdout=subprocess.PIPE).stdout
def moving(): a = grab(500, 200, 470, 100, "50:20"); time.sleep(.6); b = grab(500, 200, 470, 100, "50:20"); return sum(abs(p-q) for p, q in zip(a, b))/max(1, len(a)) > .3
def lamp():
    r, g, b = tuple(grab(6, 6, 43, 47, "1:1"))[:3]; return "live" if g > 120 and r < 110 else "other"
def clips(): return int(app("find /rf/.local/share -path '*dvr-library/ops/*.json' | wc -l"))
def running(): return "yes" in app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && echo yes; done')
def say(what, ok): print("ok   " if ok else "WRONG", what, flush=True)
def until(test, limit):
    end = time.time() + limit
    while time.time() < end:
        if test(): return True
        time.sleep(1)
    return False
def fresh():
    app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4')
    env = {"HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse"}
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf", *[a for k, v in env.items() for a in ("-e", f"{k}={v}")], "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1"])
    time.sleep(9); subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"]); time.sleep(2)
tools("xdotool", "mousemove", 1439, 899); fresh(); shot("start")

def px(X, Y): return tuple(grab(4, 4, X, Y, "1:1"))[:3]
def white(X, Y): return min(px(X, Y) or (0,)) > 235
def start_screen(): return white(60, 824) and not white(400, 824)
def held(): return white(60, 824) and white(400, 824)
def click_start(wait=12):
    """Holds this moment, and plays from it after `wait` seconds. The buttons stand in the row at the bottom."""
    for what, there in (("Start the delay", start_screen), ("Play from here", held)):
        if not until(there, 20): print(f"WRONG no button {what}", flush=True); shot("no-button"); return
        time.sleep(1.2 if there is start_screen else wait)
        tools("xdotool", "mousemove", 100, 846, "click", 1, "mousemove", 1439, 899)
        globals()["LAST"] = time.time()
def menu(): return any(white(1100, y) for y in (252, 302, 367, 410, 490, 520))
def steady():
    """Live Delay has played for four seconds without a cover over it."""
    def once(): return lamp() == "live" and moving()
    def held():
        for _ in range(4):
            if not once(): return False
        return True
    return until(held, 90)
def open_menu():
    no_undo()
    for _ in range(3):
        key("Escape", wait=1.3)
        if menu(): return True
    return False

"""The new start screen with only the keys of a remote, with a picture after every press."""
def words(name):
    shot(name)
    raw = tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-", stdout=subprocess.PIPE).stdout
    open("/tmp/w.png", "wb").write(raw); out = []
    # Dark text on a white button needs the picture the other way round.
    for more in ("", "-negate"):
        subprocess.run(f"convert /tmp/w.png -colorspace Gray -resize 200% {more} /tmp/w2.png", shell=True)
        out.append(subprocess.run("tesseract /tmp/w2.png - --psm 11 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout)
    return " ".join(" ".join(out).split())
def sees(what, name, *texts):
    t = words(name); ok = all(x.lower() in t.lower() for x in texts); say(what, ok); ok or print("      ", t[:400], flush=True); return ok
def press_text(text):
    out = subprocess.run("tesseract /tmp/w2.png - --psm 11 tsv 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout.split("\n")[1:]
    w = [l.split("\t") for l in out if l.count("\t") >= 11 and l.split("\t")[11].strip()]; parts = text.split()
    for i in range(len(w) - len(parts) + 1):
        if [x[11].strip(".,") for x in w[i:i+len(parts)]] == parts:
            X, Y = (int(w[i][6]) + 20) / 2, (int(w[i][7]) + int(w[i][9]) / 2) / 2; tools("xdotool", "mousemove", round(X), round(Y), "click", 1); time.sleep(1); return True
    return False
def to_start():
    say("the menu on Back opens", open_menu()); key("Down", "Down", wait=.8); key("Return", wait=3); return until(start_screen, 15)
t = words("start-text"); say("the start screen has one button and the name of the source", start_screen() and "Video from OBS" in t and "This screen shows" not in t); print("      ", t[:200])
say("the live picture moves before the start", moving())
same = "Same as before" in t; say("the length of the last time is offered", same)
key(*["Right"] * (2 if same else 1)); key("Return", wait=1.5); sees("OK on the name opens the camera window", "camera-window", "Where the picture comes from")
for i in range(6): key("Down", wait=.4)
sees("the camera window stays open with the arrows", "camera-down", "Where the picture comes from")
key("Escape", wait=1.2); sees("Back closes it", "camera-closed", "Start the delay"); key("Left", "Left", wait=1.2)
shot("before-start"); key("Return", wait=3); sees("OK holds this moment", "held", "Press when you are ready"); say("the button is Play now", held())
say("the held picture stands still", not moving()); time.sleep(6); key("Return", wait=3); say("OK plays from it", steady()); shot("live")
say("Stop leads to the start screen", to_start()); shot("stopped")
tools("xdotool", "mousemove", 1394, 46, "click", 1); time.sleep(1); sees("the menu has its names", "dots", "Settings", "phone as the remote", "Share clips", "Report a problem")
press_text("Settings"); time.sleep(.6); sees("the settings open", "settings", "Show the camera before the start", "Keep the live picture in the corner")
key("Escape", wait=1.2); tools("xdotool", "mousemove", 1439, 899); bad = 0
for i in range(9):
    if not start_screen(): print("not on the start screen", i); shot(f"where-{i}"); break
    time.sleep(1.2); tools("xdotool", "mousemove", 100, 846, "click", 1, "mousemove", 1439, 899); time.sleep(5.5 + i % 3); t = words(f"waiting-{i}")
    if i == 0: say("the button names the delay", "Play from here" in t and "seconds late" in t); print("      ", t[:260])
    key("Right", "Left", wait=.4); shot(f"selected-{i}")
    tools("xdotool", "key", "Return", "sleep", (.12, .3, .7)[i % 3], "key", "Return"); LAST = time.time(); time.sleep(5)
    ok = not start_screen() and until(lambda: lamp() == "live" and moving(), 30); bad += not ok; shot(f"after-two-{i}"); print(f"   OK twice on Play, {(.12, .3, .7)[i % 3]} s apart: {'plays' if ok else 'STOPPED'}", flush=True)
    if ok: to_start()
say("a second OK never stops it", bad == 0)
fresh(); shot("after-restart"); t = words("after-restart"); say("the length survives a restart", "Same as before" in t)
key("Right", wait=1); key("Return", wait=1); say("it starts by itself after that time", steady()); shot("same-as-before")
