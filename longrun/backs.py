"""Press Back in every way a person can, in every state, and see whether the delayed video goes on.

Runs on the host. The lamp in the badge is green in Live Delay and yellow in Look-Back; the picture must also move.
"""
import subprocess, sys, time


def tools(*cmd, **kw):
    return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, cmd)], **kw)


def x(*a):
    tools("xdotool", *a)


def shot(name):
    tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
          "-vf", "scale=960:-1", f"/rf/back-{name}.png")


def grab(w, h, left, top, out):
    return tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-video_size", f"{w}x{h}", "-draw_mouse", "0", "-i",
                 f":99+{left},{top}", "-frames:v", "1", "-vf", f"scale={out}:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24",
                 "-", stdout=subprocess.PIPE).stdout


def lamp():
    r, g, b = grab(6, 6, 43, 47, "1:1")
    return "live" if g > 120 and r < 110 else "replay" if r > 150 and g > 100 and b < 110 else "none"


def moving():
    a = grab(900, 360, 500, 90, "90:36"); time.sleep(0.5); b = grab(900, 360, 500, 90, "90:36")
    return sum(abs(p - q) for p, q in zip(a, b)) / len(a) > 0.3


def wait_live(limit):
    end = time.time() + limit
    while time.time() < end:
        if lamp() == "live" and moving():
            return True
        time.sleep(1)
    return False


def restart():
    subprocess.run(["docker", "exec", "rep-app", "bash", "-c",
                    'f(){ for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && echo ${p#/proc/}; done; }; '
                    'kill -TERM $(f) 2>/dev/null; sleep 4; kill -KILL $(f) 2>/dev/null; true'])
    env = {"HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11",
           "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse"}
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf", *[a for k, v in env.items() for a in ("-e", f"{k}={v}")],
                    "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1"])
    time.sleep(9)
    # The sender ends when the app goes away.
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"])
    time.sleep(1.5); x("key", "Return"); time.sleep(1); x("mousemove", 700, 300)


def back(way):
    x("mousemove", 700, 300, "sleep", 0.4)
    if way == "side button":
        x("click", 8)
    elif way == "side button, five times quickly":
        x("click", "--repeat", 5, "--delay", 60, 8)
    elif way == "Alt+Left":
        x("key", "alt+Left")
    elif way == "Back key":
        x("key", "XF86Back")
    else:
        x("click", 3); time.sleep(1); shot("menu"); x("mousemove", 735, 315, "sleep", 0.3, "click", 1); time.sleep(0.5); x("key", "Escape")


ways = ["side button", "side button, five times quickly", "Alt+Left", "Back key", "right-click menu"]
state, tries = sys.argv[1], int(sys.argv[2])
total = skipped = 0
if state != "filling" and not wait_live(60):
    shot("nostart"); restart(); print("start again needed", wait_live(80), flush=True)
for way in ways:
    failed = 0
    for n in range(tries):
        tag = f"{state}-{ways.index(way)}-{n}".replace(" ", "")
        if state == "filling":
            restart(); time.sleep(5); ready = lamp() == "none"
        else:
            ready = wait_live(40)
            if ready and state == "Look-Back":
                x("mousemove", 1435, 895, "sleep", 0.3, "key", "--delay", 60, "Up"); time.sleep(0.8); x("key", "Left"); time.sleep(2.5)
                ready = lamp() != "live" and moving()
        shot(tag + "-before")
        if not ready:
            skipped += 1; print("   NOT READY", tag, lamp(), flush=True); restart(); wait_live(80); continue
        back(way); time.sleep(2); shot(tag + "-after")
        # The menu may be open now. It closes by itself after 20 seconds.
        if not wait_live(80 if state == "filling" else 40):
            failed += 1; shot(tag + "-ended"); restart(); wait_live(80)
    total += failed
    print(f"{state}, {way}: practice ended {failed} of {tries}", flush=True)
print(f"RESULT {state}: ended {total}, not ready {skipped}, of {len(ways) * tries}")
