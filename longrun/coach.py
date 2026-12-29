"""The faults a coach met, pressed the same way in the old and the new version."""
import sys
import subprocess, time
n = 0
def tools(*c, **k): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)
def app(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
def shot(name):
    global n; n += 1
    tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
          "-vf", "scale=960:-1", f"/rf/r-{n:02d}-{name}.png")
def key(*keys, wait=0.7):
    for k in keys: tools("xdotool", "key", k); time.sleep(wait)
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
tools("xdotool", "mousemove", 1439, 899)

def px(X, Y): return tuple(grab(4, 4, X, Y, "1:1"))[:3]
def white(X, Y): return min(px(X, Y) or (0,)) > 235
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
    for _ in range(3):
        key("Escape", wait=1.3)
        if menu(): return True
    return False

def x(*a): tools("xdotool", *a)
def still_live(): return lamp() == "live" and moving()
def rest(): x("mousemove", 1439, 899); time.sleep(.3)
if not until(still_live, 60): print("NOT LIVE AT THE START")
what = sys.argv[1]
if what == "save":
    for gap, tries in ((.1, 20), (.3, 15), (.5, 10), (1.2, 15)):
        got = []
        for _ in range(tries):
            before = clips(); x("mousemove", 900, 700, "sleep", .5, "mousemove", 1168, 849, "sleep", .3, "click", 1, "sleep", gap, "click", 1); time.sleep(5); got.append(clips() - before); rest(); time.sleep(3.5)
        print(f"two clicks {gap} s apart: one clip {got.count(1)}, two clips {got.count(2)}, none {got.count(0)}, of {tries}", flush=True)
    got = []
    for _ in range(8):
        before = clips(); x("keydown", "s"); time.sleep(1.5); x("keyup", "s"); time.sleep(5); got.append(clips() - before); time.sleep(3)
    print("Save key held for 1.5 s, clips each time:", got, flush=True)
elif what == "arrows":
    def video(): r = grab(8, 8, 60, 640, "1:1"); return len(r) > 2 and r[0] > 180 and r[1] < 60          # The red bar at the left is always in the picture.
    def looking_back(): return video() and lamp() != "live"
    lost = other = 0; t0 = time.time(); n = -1
    while time.time() - t0 < 1500:
        n += 1
        if not until(lambda: video() and lamp() == "live", 60): other += 1; continue
        time.sleep(1.5); key("Up", wait=.6)
        for _ in range(2 + n % 3): x("key", "Left"); time.sleep((.06, .1, .15, .25)[n % 4])
        seen = []
        for wait in (.4, .6, .8, 1): time.sleep(wait); seen.append(looking_back())
        # A cover for a moment is normal while the picture moves to another place. At the end it has to be Look-Back.
        if not (seen[-1] and seen[-2]): lost += 1; shot(f"lost-{n}"); print("   lost", n, seen, flush=True)
        elif n == 0: shot("kept")
        key("Escape", wait=1.2)  # A second one would be Undo.
        if not until(lambda: video() and lamp() == "live", 8): key("Escape")
    print(f"quick arrows lost the part {lost} of {n + 1}, not live before {other}", flush=True)
elif what == "trim":
    for _ in range(2): x("mousemove", 900, 700, "sleep", .5, "mousemove", 1168, 849, "sleep", .3, "click", 1); time.sleep(6); rest(); time.sleep(3)
    def click(X, Y, wait=1.2): x("mousemove", X, Y, "sleep", .15, "click", 1); time.sleep(wait)
    def orange():
        raw = grab(1100, 130, 0, 740, "1100:130"); hits = [(i // 3 % 1100, i // 3 // 1100) for i in range(0, len(raw) - 2, 3) if raw[i] > 225 and 80 < raw[i+1] < 140 and raw[i+2] < 60]
        return (sum(h[0] for h in hits) // len(hits), 740 + sum(h[1] for h in hits) // len(hits)) if len(hits) > 900 else None
    x("mousemove", 700, 300); time.sleep(1); click(1361, 46, 3); click(240, 220, 2.5); click(900, 25, 1.5); time.sleep(6); shot("forge")
    for name, X in (("start-later", 880), ("end-earlier", 1012)):
        click(X, 807, 1.5); shot(name + "-before"); at = orange(); print(name, "Save trim at", at, flush=True)
        if at: click(*at, 2.5)
        shot(name + "-after")
elif what == "during":
    def white(X, Y): r = grab(4, 4, X, Y, "1:1"); return len(r) > 2 and min(r[:3]) > 235
    def clean():
        """Live, without the menu, and with the panel gone."""
        for _ in range(12):
            if white(1100, 302): key("Escape", wait=1)
            elif lamp() == "live": return True
            else: key("Escape", wait=1.5)
        return False
    got = []; back = 0
    for t in range(40):
        if not clean(): print("not clean", t); continue
        time.sleep(4); before = clips(); x("key", "s"); time.sleep(.05); x("key", "Up"); time.sleep(.25); x("key", "Left"); time.sleep((0, .1, .2)[t % 3]); x("key", "s"); time.sleep(1.2)
        if t == 0: shot("just-after")
        back += lamp() != "live"; time.sleep(7); got.append(clips() - before)
        if got[-1] != 2: shot(f"not-two-{t}")
    print(f"Save, another part, Save: Look-Back was open {back} times, clips each time", got, flush=True)
elif what == "faded":
    # The mouse lies still on Save until the panel is gone. Then the person clicks, trembles, or drags away.
    def result(name, act, tries):
        got = []
        for n in range(tries):
            rest(); time.sleep(3.5); before = clips(); x("mousemove", 900, 700, "sleep", .5, "mousemove", 1168, 849); time.sleep(4.2)
            if n == 0: shot(name.replace(" ", "-") + "-before")
            act(); time.sleep(.5)
            if n == 0: shot(name.replace(" ", "-") + "-after")
            time.sleep(5); got.append(clips() - before)
        print(f"{name}: clips each time {got}", flush=True)
    result("click on the faded Save", lambda: x("click", 1), 12)
    result("trembling click", lambda: x("mousemove", 1170, 850, "mousedown", 1, "mousemove", 1169, 848, "sleep", .08, "mouseup", 1), 8)
    result("press and drag away", lambda: x("mousedown", 1, "sleep", .1, "mousemove", 700, 400, "sleep", .1, "mouseup", 1), 8)
    result("right click", lambda: x("click", 3), 4)
    def away(): x("mousemove", 700, 400, "sleep", .3, "click", 1, "sleep", .6, "click", 1)
    result("two clicks on the empty video after that", away, 8)
else:
    def panel(): r = grab(6, 6, 1050, 850, "1:1"); return len(r) > 2 and r[0] > 180 and r[2] < 110 and r[0] - r[2] > 100
    for n in range(4):
        rest(); time.sleep(4); x("mousemove", 700, 600, "sleep", .2, "mousemove", 720, 868); time.sleep(1); up = panel(); shot(f"panel-{n}-1s"); gone = None
        for s in range(2, 16):
            time.sleep(1)
            if not panel(): gone = s; break
        shot(f"panel-{n}-later"); print(f"panel shown {up}, gone after {gone} s under a resting mouse", flush=True)
