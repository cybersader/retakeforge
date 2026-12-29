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

"""-10s, -10s, Pause from Live Delay with the keyboard. Does Look-Back stay?"""
def until2(test, limit):
    end = time.time() + limit
    while time.time() < end:
        if test(): return True
    return False
KEYS = sys.argv[1].split(","); lost = other = 0; ALL = 45
key("Escape", wait=1.5); key("Escape", wait=1.5) if menu() else None
for n in range(ALL):
    if menu(): key("Escape", wait=1)
    if not steady(): other += 1; key("Escape", wait=1.5); continue
    x("key", "j"); time.sleep(3 + n % 3)  # Look-Back, then Live, then at once back again
    x("key", "Escape")
    if not until2(lambda: lamp() == "live", 8): other += 1; continue
    time.sleep((0, .1, .3, .6)[n % 4])
    t0 = time.time(); x(*[a for k in KEYS for a in ("key", k, "sleep", (.05, .12, .3)[n % 3])]); seen = []
    while time.time() - t0 < 6: seen.append((round(time.time() - t0, 1), lamp())); time.sleep(.25); (len(seen) == 4 and n % 10 == 0) and shot(f"quick-{n}")
    if seen[-1][1] == "live" or lamp() == "live":
        lost += 1; shot(f"quick-lost-{n}"); print("   lost", n, seen, flush=True)
    key("Escape", wait=1.8)
print(f"RESULT {KEYS} from Live Delay: Look-Back ended by itself {lost} of {ALL}, not live before {other}", flush=True)
