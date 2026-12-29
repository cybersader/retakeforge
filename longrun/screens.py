"""How fast the undelayed picture leaves the screen when the screens change, in the installed app.
Two kinds of change: the display server changes its screen (the app hears of it, looks again and finds the screen
private, so the live picture may return but the held one may not), and a connector that turns up without any message
(only the check before each answer can find it, and nothing may return)."""
import re, statistics, subprocess, sys, time
exec(open("longrun/undo.py").read().split('"""Undo in the installed app')[0])
WATCH = r'''
import ctypes, sys, time
x = ctypes.CDLL("libX11.so.6"); x.XOpenDisplay.restype = ctypes.c_void_p; x.XDefaultRootWindow.argtypes = [ctypes.c_void_p]; x.XDefaultRootWindow.restype = ctypes.c_ulong
x.XGetImage.argtypes = [ctypes.c_void_p, ctypes.c_ulong] + [ctypes.c_int] * 2 + [ctypes.c_uint] * 2 + [ctypes.c_ulong, ctypes.c_int]; x.XGetImage.restype = ctypes.c_void_p
x.XGetPixel.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int]; x.XGetPixel.restype = ctypes.c_ulong; x.XDestroyImage.argtypes = [ctypes.c_void_p]
d = x.XOpenDisplay(b":99"); root = x.XDefaultRootWindow(d); X, Y, end, before = int(sys.argv[1]), int(sys.argv[2]), time.time() + float(sys.argv[3]), None; step = 25 if X > 1000 else 170
while time.time() < end:
    votes = 0
    for n in range(3):
        i = x.XGetImage(d, root, X, Y + n * step, 1, 1, 0xffffffff, 2); p = x.XGetPixel(i, 0, 0); x.XDestroyImage(i)
        r, g, b = p >> 16 & 255, p >> 8 & 255, p & 255; votes += r > 150 and g < 90 and b < 90
    # A line and small squares cross the test picture, so one pixel alone says nothing.
    now = time.time(); red = votes >= 2
    if red != before: print(f"{now:.4f} {'red' if red else 'other'}", flush=True); before = red
    time.sleep(.002)
'''
subprocess.run(["docker", "exec", "-i", "rep-tools", "bash", "-c", "cat > /watch.py; chmod 644 /watch.py; apt-get install -y -qq x11-xserver-utils > /dev/null 2>&1"], input=WATCH.encode())
print("screens of the display server:", tools("xrandr", "--listmonitors", stdout=subprocess.PIPE).stdout.decode().split())
def root(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
CHANGES = {
    "message": (lambda: subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", "bash", "-c", "date +%s.%N; xrandr --fb 1440x899 2> /dev/null; date +%s.%N"], stdout=subprocess.PIPE, text=True).stdout,
                lambda: tools("xrandr", "--fb", "1440x900", stderr=subprocess.DEVNULL)),
    "silent": (lambda: root("mkdir -p /tmp/card1-HDMI-A-1; cd /tmp/card1-HDMI-A-1; echo enabled > enabled; echo connected > status; date +%s.%N; mv /tmp/card1-HDMI-A-1 /sys/class/drm/ 2>/dev/null || cp -r /tmp/card1-HDMI-A-1 /sys/class/drm/; date +%s.%N"),
               lambda: root("rm -r /sys/class/drm/card1-HDMI-A-1")),
}
# Red is on the left of the test picture: in the large live picture, in the held one and in the corner. Under the corner it is magenta.
BIG, CORNER = (60, 250), (1095, 110)
def corner_there():
    """The white border on the left side of the live picture. Nothing in the test video is white."""
    row = grab(10, 1, 1060, 160, "10:1"); return any(min(row[i:i + 3]) > 200 for i in range(0, len(row) - 2, 3))
def red(at): r, g, b = tuple(grab(2, 2, *at, "1:1"))[:3]; return r > 150 and g < 90 and b < 90
def go(state):
    if not until(start_screen, 30) or not until(lambda: red(BIG), 15): return False
    if state == "start": return True
    tools("xdotool", "mousemove", 100, 846, "click", 1, "mousemove", 1439, 899)
    if not until(held, 10) or not until(lambda: red(CORNER), 6): return False
    if state == "held": return True
    time.sleep(6); tools("xdotool", "mousemove", 100, 846, "click", 1, "mousemove", 1439, 899)
    return until(lambda: lamp() == "live", 15) and until(lambda: red(CORNER), 12)
for kind, (change, undo_change) in CHANGES.items():
    for state in ("start", "held", "held-big", "corner"):
        times = []
        for n in range(6):
            fresh() if n == 0 or state != "start" else None
            time.sleep(2)
            if not go("held" if state == "held-big" else state): print("WRONG the picture never came:", kind, state, flush=True); shot(f"{kind}-{state}-missing"); undo_change(); continue
            time.sleep(1.5)
            at = CORNER if state in ("held", "corner") else BIG
            if state == "start" and n == 0: shot(f"{kind}-before")
            watch = subprocess.Popen(["docker", "exec", "-e", "DISPLAY=:99", "rep-tools", "python3", "/watch.py", *map(str, at), "5"], stdout=subprocess.PIPE, text=True)
            time.sleep(1.5); stamps = change().split(); began = float(stamps[0]); seen = [l.split() for l in watch.communicate()[0].splitlines()]
            before = [c for t, c in seen if float(t) <= began]; after = [float(t) for t, c in seen if float(t) > began and c == "other"]
            back = [c for t, c in seen if after and float(t) > after[0] and c == "red"]
            if not before or before[-1] != "red" or not after: print("WRONG", kind, state, "no change on the screen", seen, flush=True); shot(f"{kind}-{state}-stays")
            else: times.append(round(1000 * (after[0] - began))); (print("WRONG it came back", kind, state, flush=True) if back and (kind == "silent" and state != "corner" or state == "held-big") else None)
            if kind == "silent" and corner_there(): print("WRONG the corner is there", state, flush=True)
            if n == 0: shot(f"{kind}-{state}-after")
            undo_change(); time.sleep(1)
        print(f"RESULT {kind} {state}: {sorted(times)} ms from the command to the last red pixel", flush=True)
print("the app heard of", app("find /rf -xdev -name 'replay.log*' -type f | xargs cat | grep -c screens_changed").strip(), "changes, and the page was drawn empty", app("find /rf -xdev -name 'replay.log*' -type f | xargs cat | grep -c live_emptied").strip(), "times")
