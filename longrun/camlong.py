"""A whole practice with only the keys of a TV remote, in the installed app. One picture after every step."""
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

def px(X, Y): return tuple(grab(4, 4, X, Y, "1:1"))[:3]
def white(X, Y): return min(px(X, Y) or (0,)) > 235
def start_screen(): return any(white(600, y) for y in range(430, 640, 8))
def click_start():
    """The big white button, wherever the lines above it have moved it."""
    y = next((y for y in range(430, 660, 8) if white(600, y) and white(600, y + 24)), None)
    if y: tools("xdotool", "mousemove", 720, y + 24, "click", 1, "mousemove", 1439, 899)
    else: print("WRONG no start button", flush=True); shot("no-start-button")
def menu(): return white(1100, 302) or white(1100, 520) or white(1100, 410)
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


"""A long practice with a camera that is plugged into the computer, and no OBS at all. Then every clip is decoded."""
import sys
print(app("dnf -y install ffmpeg-free 2>&1 | tail -1; mkdir -p /sys/class && ln -s /sys/devices/virtual/video4linux /sys/class/video4linux; chmod 666 /dev/video10; ls /sys/class/video4linux; ffmpeg -version | head -1"))
KILL = 'for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == %s ]] && kill ${p#/proc/}; done; sleep 4'
app(KILL % "retakeforge"); subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", 'for p in /proc/[0-9]*; do tr "\\0" " " < $p/cmdline 2>/dev/null | grep -q "ffmpeg.*rtmp" && kill ${p#/proc/}; done; true'])
app("rm -rf /rf/.local/share/retakeforge/dvr-library; find /rf/.local/share -name 'replay-settings.json*' -delete")
env = {"HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse"}
subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf", *[a for k, v in env.items() for a in ("-e", f"{k}={v}")], "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1"])
time.sleep(12); tools("xdotool", "mousemove", 1439, 899); shot("camera-start"); key("Return", wait=3); shot("camera-waiting")
ok = steady(); say("the camera plays in Live Delay", ok); shot("camera-live")
if not ok: sys.exit(1)
subprocess.run(["python3", "longrun/presses.py", sys.argv[1]])
say("still playing at the end", steady()); shot("camera-end")
print("settings:", app("cat $(find /rf/.local/share -name replay-settings.json)"))
print(app("""cd /rf/.local/share/retakeforge/dvr-library; n=0; bad=0; while read -r f; do n=$((n+1)); ffmpeg -v error -xerror -i "$f" -f null - </dev/null 2>/tmp/e && [[ ! -s /tmp/e ]] || { bad=$((bad+1)); echo "BAD $f $(head -c 200 /tmp/e)"; }; done < <(find . -name '*.mp4'); echo "clips decoded $n, with errors $bad"; find . -name '*.mp4' | head -400 | while read -r f; do ffprobe -v error -show_entries format=duration -of csv=p=0 "$f" </dev/null; done | sort -n | sed -n '1p;$p'"""))
