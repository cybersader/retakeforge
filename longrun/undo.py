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

"""Undo in the installed app, with the button, Escape and Back. Compares pictures, and asks the app nothing."""
def region(): return grab(500, 200, 470, 100, "50:20")
def same(a, b): return sum(abs(p - q) for p, q in zip(a, b)) / max(1, len(a)) < 1.5
def undo(): tools("xdotool", "mousemove", 1372, 846, "click", 1, "mousemove", 1439, 899); time.sleep(1.5)
def press(there, what):
    if not until(there, 20): print("WRONG no", what, flush=True); shot("no-button"); raise SystemExit(1)
    tools("xdotool", "mousemove", 100, 846, "click", 1, "mousemove", 1439, 899); time.sleep(1.2)
time.sleep(2); say("the live picture moves", moving())
press(start_screen, "Start"); say("a moment is held", until(held, 8) and not moving()); shot("held"); undo()
say("Undo takes Start back, and the camera is live again", until(start_screen, 8) and until(moving, 5)); shot("start-undone")
press(start_screen, "Start"); until(held, 8); time.sleep(.5); still = region(); time.sleep(7)
press(held, "Play"); say("it plays", until(lambda: lamp() == "live" and moving(), 15)); time.sleep(1.5); shot("playing")
key("Escape", wait=2); back = until(held, 8); time.sleep(.5); say("Escape takes Play back", back and not moving()); say("the held picture is the same one", same(still, region())); shot("play-undone")
press(held, "Play"); ok = steady(); say("it plays again from there", ok); shot("playing-again")
say("the menu opens", open_menu()); key("Down", "Down", wait=.4); time.sleep(1); key("Return", wait=2); say("Stop leads to the start screen", until(start_screen, 10)); shot("stopped"); undo()
say("Undo takes Stop back, and it plays at once", until(lambda: lamp() == "live" and moving(), 6)); shot("stop-undone")
no_undo(); key("Left", wait=2.5); say("Look-Back is open", lamp() != "live"); shot("look-back"); key("Escape", wait=2.5); say("Back returns to Live", until(lambda: lamp() == "live", 8)); shot("live"); key("Escape", wait=3)
say("Back again takes that back", until(lambda: lamp() != "live", 6)); shot("look-back-again")

# Start, wait, Undo, "Same as before", Stop, Undo, Stop, Undo. The app is new, and it remembers the delay from above.
key("Escape", wait=2); fresh(); time.sleep(4); press(start_screen, "Start"); until(held, 8); time.sleep(6); undo()
say("after a wait, Undo takes Start back", until(start_screen, 8) and until(moving, 5)); shot("waited-undone")
tools("xdotool", "mousemove", 330, 846, "click", 1, "mousemove", 1439, 899); say("Same as before holds a moment", until(lambda: not start_screen(), 6)); time.sleep(1); shot("same-held")
say("it starts by itself", until(lambda: lamp() == "live" and moving(), 40)); time.sleep(3); shot("same-plays")
for turn in (1, 2):
    say(f"the menu opens, {turn}", open_menu()); key("Down", "Down", wait=.4); time.sleep(1); key("Return", wait=2); say(f"Stop leads to the start screen, {turn}", until(start_screen, 10)); undo()
    say(f"Undo takes Stop back, {turn}", until(lambda: lamp() == "live" and moving(), 6)); time.sleep(3); shot(f"stop-undone-{turn}")

# The source starts again while Undo is offered, so the moment is gone. The app says so and holds a new one. See the pictures.
def restart_source():
    subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", 'for p in /proc/[0-9]*; do tr "\\0" " " < $p/cmdline 2>/dev/null | grep -q "source.sh\\|ffmpeg.*rtmp" && kill ${p#/proc/}; done; true'])
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"])
print("The source starts again"); key("Escape", wait=1); fresh(); time.sleep(4); press(start_screen, "Start"); until(held, 8); time.sleep(6)
press(held, "Play"); until(lambda: lamp() == "live", 15); restart_source(); time.sleep(3.5); undo(); shot("source-restarted-undo"); time.sleep(2.5); shot("source-restarted-later")
say("after that, a moment can be held and played", until(held, 25)); time.sleep(6); press(held, "Play"); say("it plays", until(lambda: lamp() == "live" and moving(), 25)); shot("source-restarted-plays")
