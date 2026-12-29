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

"""The first two presses of Save after a start with an empty library, 1.2 s apart."""
import json, re
def takes(): return sorted(app("cat $(find /rf/.local/share -path '*dvr-library/takes/*.json') 2>/dev/null").replace("}{", "}\n{").split("\n"))
def ranges(): return sorted((int(re.search(r'"requested_start_ms": *"?(\d+)', t)[1]), int(re.search(r'"requested_end_ms": *"?(\d+)', t)[1])) for t in takes() if "requested_start_ms" in t)
odd = 0; ALL = 12
for n in range(ALL):
    app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 3; d=$(find /rf/.local/share -maxdepth 4 -type d -name dvr-library | head -1); [[ $d == /rf/.local/share/* ]] && rm -r "$d"')
    subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", "for p in /proc/[0-9]*; do a=$(tr '\\0' ' ' < $p/cmdline 2>/dev/null); [[ $a == *rtmp://* || $a == *source.sh* ]] && [[ ${p#/proc/} != $$ ]] && kill -9 ${p#/proc/}; done; true"])
    fresh(); key("Return", wait=12); key("Return", wait=1)
    if not until(still_live, 60): print("not live", n, flush=True); shot(f"first-not-live-{n}"); continue
    time.sleep((0, 1, 2, 4)[n % 4]); before = clips()
    x("mousemove", 900, 700, "sleep", .9, "mousemove", 1168, 849, "sleep", .3, "click", 1, "sleep", 1.2, "click", 1)
    for k in range(4): shot(f"first-{n}-{k}"); time.sleep(.5)
    time.sleep(4); got = clips() - before; print(n, "clips", got, ranges(), flush=True); odd += got != 2; rest()
print(f"RESULT first two presses after a start: not two clips {odd} of {ALL}", flush=True)
